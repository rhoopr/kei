//! The opt-in metadata pass: after downloads, bring saved copies' metadata
//! up to date with the catalog.
//!
//! Only copies kei saved and that still hold the bytes kei recorded are
//! written. The media of a copy kei did not write, or of a read-only copy,
//! is left as it is; its sidecar is still written, as it is when an
//! embedded rewrite fails or is refused. An embedded rewrite
//! changes the file, so its new SHA-256 is recorded as kei's own bytes, with
//! a receipt written first so a restart can tell kei's write from a local
//! edit. The temporary file it is prepared in is recorded on the copy's row
//! before it is created, so the next visit removes the file a stopped run
//! left, while the copy still holds bytes kei knows. Nothing here reads or
//! moves a zone's sync position, and a failure leaves only that copy to
//! retry.

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::download::core_io;
use crate::download::metadata_pass::{self as writers, Outcome, Settings};
use crate::icloud::photos::feed::stored_asset;
use crate::personality::narration;
use crate::photo_metadata::EmbeddedMetadataFields;

use super::state::{Hold, MetadataRow, State};

const ROWS_PER_QUERY: usize = 200;
/// Kv key holding the settings fingerprint the stored hashes were made with.
const METADATA_CONFIG_KEY: &str = "metadata_config";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MetadataStats {
    /// Copies whose media or sidecar kei wrote.
    pub(crate) written: u64,
    /// Copies already up to date.
    pub(crate) unchanged: u64,
    /// Copies changed locally; left as they are.
    pub(crate) modified: u64,
    /// Copies whose write failed, retried next cycle. They fail the cycle.
    pub(crate) failed: u64,
    /// Embedded writes refused for the file's layout; they need the user.
    pub(crate) refused: u64,
    /// Copies whose metadata waits: an embedded write for a temporary file
    /// to be settled, or either write for a file an interrupted replacement
    /// left beside the copy or sidecar to be removed.
    pub(crate) deferred: u64,
    /// Copies whose embedded metadata kei left out because kei did not
    /// write the file or it is read-only. They need the user.
    pub(crate) held: u64,
}

/// Visit copies whose metadata may be stale when the settings changed since
/// the last pass; `refresh` also forgets what was written, so every copy is
/// planned again. Returns the key copies' hashes are made from.
pub(crate) async fn prepare(
    state: &State,
    settings: &Settings,
    refresh: bool,
) -> anyhow::Result<String> {
    let fingerprint = settings.fingerprint();
    // A switch-encoded value for these settings stays: hashes use it (#1192).
    let stored = state.get_kv(METADATA_CONFIG_KEY).await?;
    if let Some(stored) =
        stored.filter(|stored| !refresh && writers::current_fingerprint(stored) == fingerprint)
    {
        return Ok(stored);
    }
    state.mark_all_metadata_dirty(refresh).await?;
    state.set_kv(METADATA_CONFIG_KEY, &fingerprint).await?;
    Ok(fingerprint)
}

/// Run the pass over one zone's copies, up to `config.concurrency` at a time.
/// Each copy's work touches only its own file and row. `stats` keeps what
/// was done before an error stopped the pass.
pub(crate) async fn run_zone(
    state: &State,
    zone: &str,
    config: &super::CoreConfig,
    (settings, key): (&Settings, &str),
    cancel: &CancellationToken,
    stats: &mut MetadataStats,
) -> anyhow::Result<()> {
    let mut after = 0;
    let mut progress = super::progress::Progress::start();
    loop {
        if cancel.is_cancelled() {
            break;
        }
        let rows = state.metadata_work(zone, after, ROWS_PER_QUERY).await?;
        let Some(last) = rows.last() else {
            break;
        };
        after = last.id;
        let mut visits = futures_util::stream::iter(rows)
            .take_while(|_| std::future::ready(!cancel.is_cancelled()))
            .map(|row| visit(state, &config.directory, (settings, key), row))
            .buffer_unordered(config.concurrency.max(1));
        while let Some(outcome) = visits.next().await {
            match outcome? {
                Visit::Written => stats.written += 1,
                Visit::Unchanged => stats.unchanged += 1,
                Visit::Modified => stats.modified += 1,
                Visit::Failed => stats.failed += 1,
                Visit::Refused => stats.refused += 1,
                Visit::Deferred => stats.deferred += 1,
                Visit::Held => stats.held += 1,
                Visit::Skipped => {}
            }
            if progress.due() {
                tracing::info!(
                    zone,
                    written = stats.written,
                    unchanged = stats.unchanged,
                    locally_modified = stats.modified,
                    failed = stats.failed,
                    refused = stats.refused,
                    "Updating metadata"
                );
                narration::line_to_stderr(
                    config.personality,
                    &format!(
                        "Wrote metadata for {} so far",
                        narration::files(stats.written)
                    ),
                );
            }
        }
    }
    if stats.held > 0 {
        let sidecars = if settings.sidecar.is_empty() {
            ""
        } else {
            "; their sidecars were still written"
        };
        tracing::warn!(
            zone,
            copies = stats.held,
            "Some copies did not get their embedded metadata because kei did not write them or \
             they are read-only{sidecars}. `kei status` counts them."
        );
    }
    Ok(())
}

/// What visiting one copy did.
enum Visit {
    Written,
    Unchanged,
    /// Changed locally; left as it is.
    Modified,
    Failed,
    Refused,
    /// The embedded write waits for an unsettled temporary file.
    Deferred,
    /// The media was left as it is for a [`Hold`]; see [`super::drain::hold_for`].
    Held,
    /// Nothing to do yet, such as a missing file or master record.
    Skipped,
}

async fn visit(
    state: &State,
    directory: &std::path::Path,
    (settings, key): (&Settings, &str),
    mut row: MetadataRow,
) -> anyhow::Result<Visit> {
    let path = directory.join(&row.path);
    // Settle an embedded rewrite a crash interrupted before reading bytes.
    core_io::recover_replacement(directory, &path, row.sha256.as_deref()).await?;
    let Some((size, sha256)) = core_io::hash_file(&path).await? else {
        // A missing copy is for `kei reconcile`; check it again later.
        return Ok(Visit::Skipped);
    };
    // A receipt that cannot be settled now (the file cannot be read or
    // removed) stays, and no new rewrite is prepared while it does: one
    // receipt is kept per copy, so a new one would forget a file kei can
    // still remove. The rest of the visit goes on, so the sidecar
    // is written; the embedded write waits for a later cycle.
    // The embedded rewrite waits while a file an interrupted replacement
    // left beside the copy blocks replacing it; the sidecar is still
    // written. Recovery above already warned about it.
    let mut temp_unsettled =
        writers::embeds_into(settings, &path) && core_io::replacement_blocked(&path).await?;
    if let Some(receipt) = row.meta_temp.take()
        && let Err(error) = settle_temp(
            state,
            directory,
            &path,
            (row.id, &row.path, row.sha256.as_deref()),
            &receipt,
        )
        .await
    {
        tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Could not clean up a temporary metadata file beside this file; kei checks it again next cycle and updates this file's embedded metadata once it is cleaned up");
        temp_unsettled = true;
    }
    if row.pending_sha.as_deref() == Some(sha256.as_str()) {
        // kei published these bytes and stopped before recording them.
        state.accept_pending(row.id).await?;
        row.sha256 = row.pending_sha.take();
        row.meta_fields = state_fields(state, row.id).await?;
    }
    if row.sha256.as_deref() != Some(sha256.as_str()) {
        state.mark_modified(row.id).await?;
        return Ok(Visit::Modified);
    }
    let Some(master) = &row.master_body else {
        return Ok(Visit::Skipped);
    };
    let asset = match stored_asset(master, &row.asset_body) {
        Ok(asset) => asset,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Could not read the iCloud details kei saved for a photo; kei tries to write its metadata again next cycle");
            return Ok(Visit::Failed);
        }
    };
    let owned: EmbeddedMetadataFields = match row.meta_fields.as_deref() {
        Some(json) => serde_json::from_str(json).unwrap_or_default(),
        None => EmbeddedMetadataFields::default(),
    };
    let payload = writers::payload((settings, key), &asset, &row.rendition, &row.albums, owned)?;
    if row.meta_hash.as_deref() == Some(payload.hash.as_str()) {
        state.metadata_written(row.id, &payload.hash, None).await?;
        return Ok(Visit::Unchanged);
    }
    let refused = refusal_marker(&payload.hash);
    if row.meta_hash.as_deref() == Some(refused.as_str()) {
        // The writer refused these bytes with these values; the same answer
        // would come back. Still due and counted, but not redone until the
        // file, the values, the settings or kei change.
        tracing::debug!(path = %row.path, "Embedded metadata write was refused for this file; not retrying until it or its metadata changes");
        return Ok(Visit::Refused);
    }

    let embeds = writers::embeds_into(settings, &path);
    // CONTRACT: ADOPTED_COPY_REPLACE_REQUIRES_EXPLICIT_IMPORT
    // CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
    // An embedded rewrite replaces the media, so it needs the same
    // permission as a new version. Sidecars are not affected.
    let hold = if embeds {
        super::drain::hold_for(row.may_replace, &path).await?
    } else {
        None
    };
    let held = held_marker(&payload.hash);
    if let Some(hold) = hold
        && row.meta_hash.as_deref() == Some(held.as_str())
    {
        // Left as it is for these values before, and its sidecar written.
        state.hold_metadata(row.id, hold, &held).await?;
        return Ok(Visit::Skipped);
    }

    let mut written = None;
    let mut embed_refused = false;
    let mut embed_failed = false;
    let mut embed_held: Option<Hold> = None;
    let mut embed_deferred = false;
    if embeds {
        let expected = (
            size,
            core_io::parse_sha256(&sha256)
                .ok_or_else(|| anyhow::anyhow!("Recorded SHA-256 is malformed"))?,
        );
        let outcome = match hold {
            // Only ask whether kei would change the media; prepare nothing.
            Some(_) => match writers::embed_needed(
                settings,
                &path,
                expected,
                row.source_sha.as_deref(),
                &payload,
            )
            .await
            {
                Outcome::Written(()) => {
                    embed_held = hold;
                    Outcome::Unchanged
                }
                Outcome::Unchanged => Outcome::Unchanged,
                Outcome::Changed => Outcome::Changed,
                Outcome::Failed => Outcome::Failed,
                Outcome::Refused => Outcome::Refused,
                Outcome::Deferred => Outcome::Deferred,
            },
            None => match writers::plan_embed(
                settings,
                &path,
                expected,
                row.source_sha.as_deref(),
                &payload,
            )
            .await
            {
                Outcome::Written(_) if temp_unsettled => {
                    embed_deferred = true;
                    Outcome::Unchanged
                }
                Outcome::Written(planned) => {
                    prepare_recorded(
                        state, settings, directory, &path, row.id, &row.path, planned,
                    )
                    .await?
                }
                Outcome::Unchanged => Outcome::Unchanged,
                Outcome::Changed => Outcome::Changed,
                Outcome::Failed => Outcome::Failed,
                Outcome::Refused => Outcome::Refused,
                Outcome::Deferred => Outcome::Deferred,
            },
        };
        match outcome {
            Outcome::Written((prepared, receipt)) => {
                let output = prepared.output_sha256();
                let fields = prepared.fields_json()?;
                let receipt = receipt.written(output.clone());
                state
                    .set_pending_embed(row.id, &output, fields.clone(), receipt.to_json()?)
                    .await?;
                crate::kill_point::reached("metadata-receipt-written");
                let published = writers::publish_embed(&path, prepared).await;
                if matches!(published, Outcome::Written(_)) {
                    // Publication took the file; only something else can be
                    // there now.
                    if let Err(error) = settle_receipt(
                        state,
                        directory,
                        &path,
                        (row.id, &row.path, row.sha256.as_deref()),
                        &receipt,
                    )
                    .await
                    {
                        tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Could not clean up a temporary metadata file beside this file; kei checks it again later");
                    }
                } else {
                    // A file publication kept is checked on the next visit,
                    // after any interrupted replacement is settled.
                    forget_temp_if_gone(state, &path, row.id, &row.path, &receipt).await;
                }
                match published {
                    Outcome::Written(installed) => written = Some((installed, fields)),
                    Outcome::Changed => {
                        state.mark_modified(row.id).await?;
                        return Ok(Visit::Modified);
                    }
                    Outcome::Failed | Outcome::Unchanged | Outcome::Refused | Outcome::Deferred => {
                        return Ok(Visit::Failed);
                    }
                }
            }
            Outcome::Unchanged => {}
            Outcome::Changed => {
                state.mark_modified(row.id).await?;
                return Ok(Visit::Modified);
            }
            // The sidecar does not depend on the media rewrite; still write it.
            Outcome::Failed => embed_failed = true,
            Outcome::Refused => embed_refused = true,
            Outcome::Deferred => embed_deferred = true,
        }
    }
    let mut sidecar = false;
    let mut sidecar_deferred = false;
    if settings_writes_sidecar(settings) {
        match writers::write_sidecar(settings, directory, &path, &payload).await {
            Outcome::Written(()) => sidecar = true,
            Outcome::Unchanged => {}
            Outcome::Deferred => sidecar_deferred = true,
            Outcome::Changed | Outcome::Failed | Outcome::Refused => {
                // Keep any embedded write that already landed.
                if let Some((installed, fields)) = written {
                    state.set_pending(row.id, &installed, Some(fields)).await?;
                    state.accept_pending(row.id).await?;
                }
                return Ok(Visit::Failed);
            }
        }
    }
    if embed_failed {
        // Still due; the embedded write is retried next cycle.
        return Ok(Visit::Failed);
    }
    if sidecar_deferred {
        // Still due: the sidecar is written once the file an interrupted
        // replacement left beside it is gone. Keep any embedded write that
        // already landed.
        if let Some((installed, fields)) = written {
            state.set_pending(row.id, &installed, Some(fields)).await?;
            state.accept_pending(row.id).await?;
        }
        return Ok(Visit::Deferred);
    }
    if embed_refused {
        state.metadata_refused(row.id, &refused).await?;
        return Ok(Visit::Refused);
    }
    if embed_deferred {
        // Still due; the embedded write is retried next cycle.
        return Ok(Visit::Deferred);
    }
    if let Some(hold) = embed_held {
        state.hold_metadata(row.id, hold, &held).await?;
        return Ok(Visit::Held);
    }
    let embedded = written.is_some();
    state
        .metadata_written(row.id, &payload.hash, written)
        .await?;
    Ok(if embedded || sidecar {
        Visit::Written
    } else {
        Visit::Unchanged
    })
}

/// Prepare `planned` in a temporary file beside the copy at `path`,
/// recording the file on the copy's row before it is created.
// CONTRACT: TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP
// The temporary file's name is recorded before the file is created, and the
// bytes kei wrote into it before publication, so a later visit can tell
// every state a stopped run leaves. Nothing is recorded for a plan that
// writes nothing.
async fn prepare_recorded(
    state: &State,
    settings: &Settings,
    root: &std::path::Path,
    path: &std::path::Path,
    id: i64,
    copy_rel: &str,
    planned: writers::PlannedEmbed,
) -> anyhow::Result<Outcome<(writers::PreparedEmbed, TempReceipt)>> {
    // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
    // The temporary file is never created through a linked folder.
    let temp = match writers::reserve_embed_temp(settings, root, path).await {
        Ok(temp) => temp,
        Err(error) => {
            tracing::warn!(path = %copy_rel, error = %format!("{error:#}"), "Could not write metadata into this file; kei tries again on the next sync");
            return Ok(Outcome::Failed);
        }
    };
    let receipt = TempReceipt::new(copy_rel, temp.path())?;
    state.set_meta_temp(id, Some(receipt.to_json()?)).await?;
    Ok(match writers::prepare_embed(path, planned, temp).await {
        Outcome::Written(prepared) => {
            crate::kill_point::reached("metadata-temp-written");
            Outcome::Written((prepared, receipt))
        }
        other => {
            // The writer removes its own file when it fails.
            forget_temp_if_gone(state, path, id, copy_rel, &receipt).await;
            match other {
                Outcome::Unchanged => Outcome::Unchanged,
                Outcome::Changed => Outcome::Changed,
                Outcome::Refused => Outcome::Refused,
                Outcome::Deferred => Outcome::Deferred,
                Outcome::Written(_) | Outcome::Failed => Outcome::Failed,
            }
        }
    })
}

/// What `meta_hash` holds after the writer refused `payload_hash` for a
/// file's layout. Naming the kei version retries the write after an upgrade.
fn refusal_marker(payload_hash: &str) -> String {
    format!("{}{payload_hash}", refusal_prefix())
}

fn refusal_prefix() -> String {
    format!("refused:{}:", env!("CARGO_PKG_VERSION"))
}

/// Metadata writes still due on saved copies in `zones`, the selected
/// libraries, from durable state. Only a refusal from this kei version
/// counts as refused; an older one is retried by the next pass, so it is
/// owed.
pub(crate) async fn backlog(
    state: &State,
    zones: Vec<String>,
) -> anyhow::Result<super::state::MetadataBacklog> {
    state.metadata_backlog(&refusal_prefix(), zones).await
}

/// What `meta_hash` holds after kei left a copy's media as it is for a
/// [`Hold`] instead of embedding `payload_hash`.
fn held_marker(payload_hash: &str) -> String {
    format!("held:{payload_hash}")
}

fn settings_writes_sidecar(settings: &Settings) -> bool {
    settings.writes_sidecar()
}

async fn state_fields(state: &State, id: i64) -> anyhow::Result<Option<String>> {
    state.meta_fields(id).await
}

/// What a copy's row records about the temporary file an embedded rewrite
/// is prepared in beside it (`files.meta_temp`). It is written before the
/// file is created and completed before publication.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TempReceipt {
    /// Relative to the download folder, with `/` separators.
    path: String,
    /// What kei wrote there, once the rewrite was prepared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<TempWritten>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TempWritten {
    /// Lowercase hex.
    sha256: String,
}

impl TempReceipt {
    /// A receipt for `temp`, beside the copy at `copy` (relative).
    fn new(copy: &str, temp: &std::path::Path) -> anyhow::Result<Self> {
        let name = temp
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| anyhow::anyhow!("Temporary metadata file name is not UTF-8"))?;
        let path = match copy.rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/{name}"),
            None => name.to_owned(),
        };
        Ok(Self {
            path,
            written: None,
        })
    }

    fn written(&self, sha256: String) -> Self {
        Self {
            path: self.path.clone(),
            written: Some(TempWritten { sha256 }),
        }
    }

    /// Whether the file this receipt names may be removed. `recorded` is what
    /// the copy's row recorded before the rewrite; `copy` and `temp` are what
    /// the two files hold now. All are SHA-256 in lowercase hex.
    // CONTRACT: TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP
    // Before the swap the copy holds its recorded bytes and the file kei's
    // new version; after it, the other way round. The file goes only while
    // both hold one of those two, so a good copy always stays. Without the
    // written bytes kei had not finished the file and never swapped it in:
    // the copy must hold its recorded bytes, and the file holds only what
    // kei wrote of its rewrite.
    fn may_remove(&self, recorded: Option<&str>, copy: &str, temp: &str) -> bool {
        match &self.written {
            Some(written) => {
                let known = |sha256| sha256 == written.sha256 || Some(sha256) == recorded;
                known(copy) && known(temp)
            }
            None => Some(copy) == recorded,
        }
    }

    fn to_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// The recorded file beside `copy` (`copy_rel` relative), or `None`
    /// when the receipt names anything but a metadata rewrite's temporary
    /// file beside it.
    fn locate(&self, copy: &std::path::Path, copy_rel: &str) -> Option<std::path::PathBuf> {
        let (folder, name) = match self.path.rsplit_once('/') {
            Some((folder, name)) => (Some(folder), name),
            None => (None, self.path.as_str()),
        };
        let beside = folder == copy_rel.rsplit_once('/').map(|(folder, _)| folder);
        let temporary =
            crate::download::metadata::is_embed_temp_name(name) && !name.contains(['/', '\\']);
        (beside && temporary).then(|| copy.with_file_name(name))
    }
}

/// A copy's row id, its path relative to the download folder, and the
/// SHA-256 (lowercase hex) its row records, from before any rewrite kei has
/// not recorded yet.
pub(super) type CopyRow<'a> = (i64, &'a str, Option<&'a str>);

/// Settle the temporary-file receipt `receipt` on the copy at `copy` (`row`,
/// below the download folder `root`), after any interrupted replacement of
/// the copy was settled. The file is removed when [`TempReceipt::may_remove`]
/// allows it; otherwise it is left, logged and listed. Either way the
/// receipt is forgotten. A missing copy or an error keeps the receipt for a
/// later visit.
pub(super) async fn settle_temp(
    state: &State,
    root: &std::path::Path,
    copy: &std::path::Path,
    row: CopyRow<'_>,
    receipt: &str,
) -> anyhow::Result<()> {
    let (id, copy_rel, _) = row;
    match serde_json::from_str::<TempReceipt>(receipt) {
        Ok(receipt) => settle_receipt(state, root, copy, row, &receipt).await,
        Err(error) => {
            tracing::warn!(path = %copy_rel, %error, "Could not read kei's record of a temporary metadata file beside this file; nothing was removed");
            state.set_meta_temp(id, None).await?;
            Ok(())
        }
    }
}

/// Forget `receipt` once nothing is at its path; otherwise, or when that
/// cannot be told, keep it for the next visit, which settles it after any
/// interrupted replacement.
async fn forget_temp_if_gone(
    state: &State,
    copy: &std::path::Path,
    id: i64,
    copy_rel: &str,
    receipt: &TempReceipt,
) {
    if let Some(temp) = receipt.locate(copy, copy_rel)
        && let Err(error) = forget_if_gone(state, id, &temp).await
    {
        tracing::warn!(path = %copy_rel, error = %format!("{error:#}"), "Could not check a temporary metadata file beside this file; kei checks it again later");
    }
}

/// Forget the receipt on copy `id` when nothing is at `temp`, the path it
/// names. Returns whether it was forgotten.
async fn forget_if_gone(state: &State, id: i64, temp: &std::path::Path) -> anyhow::Result<bool> {
    match tokio::fs::symlink_metadata(temp).await {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // The writer's own cleanup may have removed it; make that
            // durable before the receipt goes.
            crate::fs_util::fsync_parent_dir_async(temp).await?;
            state.set_meta_temp(id, None).await?;
            Ok(true)
        }
        Err(error) => Err(error.into()),
    }
}

async fn settle_receipt(
    state: &State,
    root: &std::path::Path,
    copy: &std::path::Path,
    (id, copy_rel, recorded): CopyRow<'_>,
    receipt: &TempReceipt,
) -> anyhow::Result<()> {
    let Some(temp) = receipt.locate(copy, copy_rel) else {
        tracing::warn!(path = %receipt.path, "kei's record of a temporary metadata file points somewhere unexpected; nothing was removed");
        state.set_meta_temp(id, None).await?;
        return Ok(());
    };
    // Nothing beside a missing copy is removed; the receipt waits until the
    // copy is back.
    if regular_file_size(copy).await?.is_none() {
        return Ok(());
    }
    if forget_if_gone(state, id, &temp).await? {
        return Ok(());
    }
    let Some((_, copy_sha)) = core_io::hash_file(copy).await? else {
        return Ok(());
    };
    let (rule, recorded) = (receipt.clone(), recorded.map(str::to_owned));
    let settled = core_io::remove_temp_if(root, &temp, move |temp_sha| {
        rule.may_remove(recorded.as_deref(), &copy_sha, temp_sha)
    })
    .await?;
    if let core_io::RecordedTemp::Kept(_) = settled {
        if let Some(size) = regular_file_size(&temp).await? {
            tracing::warn!(path = %receipt.path, "Left a temporary metadata file in place, because it or the photo beside it changed after kei was stopped. It may hold an earlier version of the photo. Check it, then delete it while kei is not running. `kei status --leftovers` lists it");
            // The leftover list records the file in the transaction that
            // forgets the receipt, so `status` keeps reporting it (#1296).
            state
                .record_left_temp(id, receipt.path.clone(), size)
                .await?;
            return Ok(());
        }
        tracing::warn!(path = %receipt.path, "Left an entry in place: it has the name of kei's temporary metadata file, but it is not a file kei wrote");
    } else {
        tracing::debug!(path = %receipt.path, "Removed the temporary file of an interrupted metadata write");
    }
    state.set_meta_temp(id, None).await?;
    Ok(())
}

/// The size of the regular file at `path`, or `None` when nothing or
/// something other than a file is there.
async fn regular_file_size(path: &std::path::Path) -> anyhow::Result<Option<u64>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => Ok(meta.is_file().then_some(meta.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::TempReceipt;

    /// #1048: a receipt reads back as written, before and after its bytes
    /// are recorded, and names only a temporary file beside its copy.
    #[test]
    fn temp_receipt_json_roundtrip() {
        receipt_roundtrip("kei-metadata-7-3.kei-tmp");
    }

    /// #1403: a receipt v0.30 recorded, with the dot name it used, is still
    /// recognized, so the file it left is settled.
    #[test]
    fn temp_receipt_with_the_old_dot_name_roundtrip() {
        receipt_roundtrip(".kei-metadata-7-3.kei-tmp");
    }

    fn receipt_roundtrip(name: &str) {
        let copy = std::path::PathBuf::from("photos/2023/IMG_0001.JPG");
        let temp = copy.with_file_name(name);

        let reserved = TempReceipt::new("2023/IMG_0001.JPG", &temp).unwrap();
        assert_eq!(reserved.path, format!("2023/{name}"));
        let json = reserved.to_json().unwrap();
        assert_eq!(json, format!(r#"{{"path":"2023/{name}"}}"#));
        assert_eq!(
            serde_json::from_str::<TempReceipt>(&json).unwrap(),
            reserved
        );

        let written = reserved.written("ab".repeat(32));
        let json = written.to_json().unwrap();
        // Earlier builds also recorded the size and the file number, as a
        // Unix or a Windows build wrote it.
        let earlier = |number: &str| {
            json.replace(
                r#""sha256""#,
                &format!(r#""size":8,"identity":{number},"sha256""#),
            )
        };
        for json in [
            json.clone(),
            earlier(r#"{"device":1,"inode":2}"#),
            earlier(r#"{"Legacy":{"volume":1,"index":2}}"#),
        ] {
            let parsed: TempReceipt = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, written, "{json}");
            assert_eq!(
                parsed.locate(&copy, "2023/IMG_0001.JPG"),
                Some(temp.clone())
            );
        }

        // Anything but a metadata temporary file beside the copy is refused.
        for path in [
            format!("2022/{name}"),
            "2023/IMG_0002.JPG".into(),
            name.into(),
        ] {
            let other = TempReceipt {
                path: path.clone(),
                written: None,
            };
            assert_eq!(other.locate(&copy, "2023/IMG_0001.JPG"), None, "{path}");
        }
    }

    /// Every state a stopped run can leave, and what the user can do before
    /// the next one: the file goes only while the photo beside it holds
    /// bytes kei knows and the file holds nothing kei does not know.
    #[test]
    fn contract_temp_file_delete_requires_durable_ownership_keeps_the_last_good_version() {
        const OLD: &str = "previous version";
        const NEW: &str = "kei's rewrite";
        const OTHER: &str = "bytes kei does not know";
        let writing =
            TempReceipt::new("IMG_0001.JPG", "kei-metadata-7-3.kei-tmp".as_ref()).unwrap();
        let written = writing.written(NEW.to_owned());
        for (receipt, copy, temp, removed) in [
            // Stopped while writing: any part of a rewrite.
            (&writing, OLD, OTHER, true),
            (&writing, OLD, NEW, true),
            (&writing, NEW, OTHER, false),
            (&writing, OTHER, OTHER, false),
            // Complete, not swapped in.
            (&written, OLD, NEW, true),
            // Swapped in: the previous version is at the temporary name.
            (&written, NEW, OLD, true),
            // Installed by a hard link, stopped before the first name went.
            (&written, NEW, NEW, true),
            // The user put the previous version back.
            (&written, OLD, OLD, true),
            // The photo was edited since.
            (&written, OTHER, OLD, false),
            (&written, OTHER, NEW, false),
            // The temporary file was edited, or an edit was swapped out.
            (&written, NEW, OTHER, false),
            (&written, OLD, OTHER, false),
        ] {
            assert_eq!(
                receipt.may_remove(Some(OLD), copy, temp),
                removed,
                "{receipt:?} photo: {copy}, file: {temp}"
            );
        }
        // A row without recorded bytes proves nothing about the photo.
        assert!(!writing.may_remove(None, OLD, OLD));
        assert!(!written.may_remove(None, OLD, NEW));
    }
}
