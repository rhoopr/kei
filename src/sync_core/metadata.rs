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
//! before it is created, so a run that stops before publishing leaves a
//! file the next visit can prove is kei's and remove. Nothing here reads or
//! moves a zone's sync position, and a failure leaves only that copy to
//! retry.

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::download::core_io;
use crate::download::metadata_pass::{self as writers, Outcome, Settings};
use crate::icloud::photos::feed::stored_asset;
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

/// Run the pass over one zone's copies, up to `concurrency` at a time.
/// Each copy's work touches only its own file and row. `stats` keeps what
/// was done before an error stopped the pass.
pub(crate) async fn run_zone(
    state: &State,
    zone: &str,
    directory: &std::path::Path,
    (settings, key): (&Settings, &str),
    concurrency: usize,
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
            .map(|row| visit(state, directory, (settings, key), row))
            .buffer_unordered(concurrency.max(1));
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
    // still prove is its own. The rest of the visit goes on, so the sidecar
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
                let receipt = receipt.written(
                    prepared.output_size(),
                    output.clone(),
                    prepared.temp_identity(),
                );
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
                        true,
                    )
                    .await
                    {
                        tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Could not clean up a temporary metadata file beside this file; kei checks it again later");
                    }
                } else {
                    // A file publication kept is checked on the next visit,
                    // after any interrupted replacement is settled.
                    forget_temp_if_gone(state, directory, &path, row.id, &row.path, &receipt).await;
                }
                match published {
                    Outcome::Written(installed) => written = Some((installed, fields)),
                    Outcome::Changed => {
                        state.mark_modified(row.id).await?;
                        return Ok(Visit::Modified);
                    }
                    // CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
                    // A copy that turned read-only during the write was put
                    // back as it was. Hold it now rather than fail it.
                    Outcome::Failed => {
                        if core_io::read_only(&path).await? != Some(true) {
                            return Ok(Visit::Failed);
                        }
                        embed_held = Some(Hold::ReadOnly);
                    }
                    Outcome::Unchanged | Outcome::Refused | Outcome::Deferred => {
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
        match writers::write_sidecar(
            settings,
            directory,
            &path,
            row.source_sha.as_deref(),
            &payload,
        )
        .await
        {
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
// The temporary file is recorded before it is created, and what kei wrote
// into it before publication, so a later visit removes only the file kei
// can prove it wrote. Nothing is recorded for a plan that writes nothing.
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
    // The temporary file is created through the copy's folder, opened from
    // the download folder without following links.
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
        Outcome::Written(prepared) => Outcome::Written((prepared, receipt)),
        other => {
            // The writer removes its own file when it fails.
            forget_temp_if_gone(state, root, path, id, copy_rel, &receipt).await;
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
    size: u64,
    /// Lowercase hex.
    sha256: String,
    /// The file's inode, or its file id on Windows, where the filesystem
    /// gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<crate::fs_util::FileIdentity>,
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

    fn written(
        &self,
        size: u64,
        sha256: String,
        identity: Option<crate::fs_util::FileIdentity>,
    ) -> Self {
        Self {
            path: self.path.clone(),
            written: Some(TempWritten {
                size,
                sha256,
                identity,
            }),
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
/// the copy was settled. The file is removed only while it
/// is the one kei recorded; anything else there is left and logged, and the
/// receipt is forgotten. An error keeps the receipt for a later visit.
pub(super) async fn settle_temp(
    state: &State,
    root: &std::path::Path,
    copy: &std::path::Path,
    row: CopyRow<'_>,
    receipt: &str,
) -> anyhow::Result<Settled> {
    let (id, copy_rel, _) = row;
    match serde_json::from_str::<TempReceipt>(receipt) {
        Ok(receipt) => settle_receipt(state, root, copy, row, &receipt, true).await,
        Err(error) => {
            tracing::warn!(path = %copy_rel, %error, "Could not read kei's record of a temporary metadata file beside this file; nothing was removed");
            state.set_meta_temp(id, None).await?;
            Ok(Settled::Done)
        }
    }
}

/// The temporary file `receipt` names, relative to the download folder,
/// for a log line.
pub(super) fn receipt_path(receipt: &str) -> Option<String> {
    serde_json::from_str::<TempReceipt>(receipt)
        .ok()
        .map(|receipt| receipt.path)
}

/// What settling a temporary-file receipt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Settled {
    /// The receipt is forgotten: its file is gone, or was left and logged.
    Done,
    /// The receipt is kept for a later visit: the copy is missing, or a
    /// file kept after a failed publication waits for its replacement to be
    /// settled.
    Waiting,
}

/// Forget `receipt` once nothing is at its path; otherwise, or when that
/// cannot be told, keep it for the next visit, which settles it after any
/// interrupted replacement.
async fn forget_temp_if_gone(
    state: &State,
    root: &std::path::Path,
    copy: &std::path::Path,
    id: i64,
    copy_rel: &str,
    receipt: &TempReceipt,
) {
    if let Err(error) =
        settle_receipt(state, root, copy, (id, copy_rel, None), receipt, false).await
    {
        tracing::warn!(path = %copy_rel, error = %format!("{error:#}"), "Could not check a temporary metadata file beside this file; kei checks it again later");
    }
}

async fn settle_receipt(
    state: &State,
    root: &std::path::Path,
    copy: &std::path::Path,
    (id, copy_rel, recorded): CopyRow<'_>,
    receipt: &TempReceipt,
    remove: bool,
) -> anyhow::Result<Settled> {
    let Some(temp) = receipt.locate(copy, copy_rel) else {
        tracing::warn!(path = %receipt.path, "kei's record of a temporary metadata file points somewhere unexpected; nothing was removed");
        state.set_meta_temp(id, None).await?;
        return Ok(Settled::Done);
    };
    // The size of a file kei keeps at the recorded path, which goes on the
    // leftover list as the receipt is forgotten (#1296).
    let mut kept = None;
    match &receipt.written {
        Some(written) if remove => {
            // Nothing beside a missing copy is removed; the receipt waits
            // until the copy is back.
            let copy_len = match tokio::fs::symlink_metadata(copy).await {
                Ok(meta) if meta.is_file() => meta.len(),
                _ => return Ok(Settled::Waiting),
            };
            let mut settled = core_io::remove_recorded_temp(
                root,
                &temp,
                written.size,
                &written.sha256,
                written.identity,
            )
            .await?;
            // CONTRACT: TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP
            // A swap that finished before kei stopped leaves the copy's
            // previous bytes at the temporary path. They go only while the
            // copy holds the bytes kei wrote and the file still holds the
            // bytes the copy's row recorded before the rewrite.
            if matches!(settled, core_io::RecordedTemp::Kept(_))
                && let Some(recorded) = recorded
                && copy_len == written.size
                && core_io::hash_file(copy)
                    .await?
                    .is_some_and(|(_, sha256)| sha256 == written.sha256)
            {
                settled = core_io::remove_displaced_copy(root, &temp, recorded).await?;
            }
            match settled {
                core_io::RecordedTemp::Removed => {
                    tracing::debug!(path = %receipt.path, "Removed the temporary file of an interrupted metadata write");
                }
                core_io::RecordedTemp::Missing => {
                    // The removal may have been the writer's own cleanup.
                    crate::fs_util::fsync_parent_dir_async(&temp).await?;
                }
                core_io::RecordedTemp::Kept(reason) => {
                    kept = kept_file_size(&temp).await?;
                    if kept.is_some() {
                        tracing::warn!(path = %receipt.path, reason, "Left a file in place: it has the name of kei's temporary metadata file, but it is not the file kei wrote. `kei status --leftovers` lists it");
                    } else {
                        tracing::warn!(path = %receipt.path, reason, "Left a file in place: it has the name of kei's temporary metadata file, but it is not the file kei wrote");
                    }
                }
            }
        }
        _ => match tokio::fs::symlink_metadata(&temp).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // The writer's own cleanup may have removed it; make that
                // durable before the receipt goes.
                crate::fs_util::fsync_parent_dir_async(&temp).await?;
            }
            Ok(_) if !remove => return Ok(Settled::Waiting),
            Ok(meta) if meta.is_file() => {
                kept = Some(meta.len());
                tracing::warn!(path = %receipt.path, "Left a temporary metadata file that kei stopped while writing, because kei cannot confirm its bytes. It is safe to delete while kei is not running. `kei status --leftovers` lists it");
            }
            Ok(_) => {
                tracing::warn!(path = %receipt.path, "Left a temporary metadata file that kei stopped while writing, because kei cannot confirm its bytes. It is safe to delete while kei is not running");
            }
            Err(error) => return Err(error.into()),
        },
    }
    match kept {
        // The file stays; the leftover list records it in the transaction
        // that forgets the receipt, so `status` keeps reporting it.
        Some(size) => {
            state
                .record_left_temp(id, receipt.path.clone(), size, true)
                .await?;
        }
        None => state.set_meta_temp(id, None).await?,
    }
    Ok(Settled::Done)
}

/// The size of the regular file at `path`, or `None` when nothing or
/// something other than a file is there.
async fn kept_file_size(path: &std::path::Path) -> anyhow::Result<Option<u64>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) => Ok(meta.is_file().then_some(meta.len())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Put the temporary file `receipt` records beside the copy `id` (`copy_rel`
/// relative to the download folder `root`) on the leftover list, without
/// forgetting the receipt, when a regular file is there. For a receipt that
/// is dropped without being settled, such as by `kei reset state` (#1296).
/// Returns whether the file was recorded.
pub(super) async fn record_unsettled_temp(
    state: &State,
    root: &std::path::Path,
    id: i64,
    copy_rel: &str,
    receipt: &str,
) -> anyhow::Result<bool> {
    let Ok(receipt) = serde_json::from_str::<TempReceipt>(receipt) else {
        return Ok(false);
    };
    let Some(temp) = receipt.locate(&root.join(copy_rel), copy_rel) else {
        return Ok(false);
    };
    let Some(size) = kept_file_size(&temp).await? else {
        return Ok(false);
    };
    state
        .record_left_temp(id, receipt.path, size, false)
        .await?;
    Ok(true)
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
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("IMG_0001.JPG");
        let temp = dir.path().join(name);
        std::fs::write(&temp, b"prepared").unwrap();
        let identity = crate::fs_util::file_identity(&std::fs::File::open(&temp).unwrap()).unwrap();

        let reserved = TempReceipt::new("2023/IMG_0001.JPG", &temp).unwrap();
        assert_eq!(reserved.path, format!("2023/{name}"));
        let json = reserved.to_json().unwrap();
        assert_eq!(json, format!(r#"{{"path":"2023/{name}"}}"#));
        assert_eq!(
            serde_json::from_str::<TempReceipt>(&json).unwrap(),
            reserved
        );

        for identity in [Some(identity), None] {
            let written = reserved.written(8, "ab".repeat(32), identity);
            let parsed: TempReceipt = serde_json::from_str(&written.to_json().unwrap()).unwrap();
            assert_eq!(parsed, written);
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
}
