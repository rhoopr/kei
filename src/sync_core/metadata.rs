//! The opt-in metadata pass: after downloads, bring saved copies' metadata
//! up to date with the catalog.
//!
//! Only copies kei saved and that still hold the bytes kei recorded are
//! written. The media of a copy kei did not write, or of a read-only copy,
//! is left as it is; its sidecar is still written. An embedded rewrite
//! changes the file, so its new SHA-256 is recorded as kei's own bytes, with
//! a receipt written first so a restart can tell kei's write from a local
//! edit. Nothing here reads or moves a
//! zone's sync position, and a failure leaves only that copy to retry.

use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::download::core_io;
use crate::download::metadata_pass::{self as writers, Outcome, Settings};
use crate::icloud::photos::feed::stored_asset;
use crate::state::types::EmbeddedMetadataFields;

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
    /// Copies to retry next cycle.
    pub(crate) failed: u64,
    /// Copies whose embedded metadata kei left out because kei did not
    /// write the file or it is read-only. They need the user.
    pub(crate) held: u64,
}

/// Visit copies whose metadata may be stale when the settings changed since
/// the last pass; `refresh` also forgets what was written, so every copy is
/// planned again.
pub(crate) async fn prepare(
    state: &State,
    settings: &Settings,
    refresh: bool,
) -> anyhow::Result<()> {
    let fingerprint = settings.fingerprint();
    if refresh || state.get_kv(METADATA_CONFIG_KEY).await?.as_deref() != Some(&fingerprint) {
        state.mark_all_metadata_dirty(refresh).await?;
        state.set_kv(METADATA_CONFIG_KEY, &fingerprint).await?;
    }
    Ok(())
}

/// Run the pass over one zone's copies, up to `concurrency` at a time.
/// Each copy's work touches only its own file and row.
pub(crate) async fn run_zone(
    state: &State,
    zone: &str,
    directory: &std::path::Path,
    settings: &Settings,
    concurrency: usize,
    cancel: &CancellationToken,
) -> anyhow::Result<MetadataStats> {
    let mut stats = MetadataStats::default();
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
            .map(|row| visit(state, directory, settings, row))
            .buffer_unordered(concurrency.max(1));
        while let Some(outcome) = visits.next().await {
            match outcome? {
                Visit::Written => stats.written += 1,
                Visit::Unchanged => stats.unchanged += 1,
                Visit::Modified => stats.modified += 1,
                Visit::Failed => stats.failed += 1,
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
                    "Updating metadata"
                );
            }
        }
    }
    if stats.held > 0 {
        tracing::warn!(
            zone,
            copies = stats.held,
            "Some copies did not get their embedded metadata because kei did not write them or \
             they are read-only; their sidecars were still written. `kei status` counts them."
        );
    }
    Ok(stats)
}

/// What visiting one copy did.
enum Visit {
    Written,
    Unchanged,
    /// Changed locally; left as it is.
    Modified,
    Failed,
    /// The media was left as it is for a [`Hold`]; see [`super::drain::hold_for`].
    Held,
    /// Nothing to do yet, such as a missing file or master record.
    Skipped,
}

async fn visit(
    state: &State,
    directory: &std::path::Path,
    settings: &Settings,
    mut row: MetadataRow,
) -> anyhow::Result<Visit> {
    let path = directory.join(&row.path);
    // Settle an embedded rewrite a crash interrupted before reading bytes.
    core_io::recover_replacement(&path).await?;
    let Some((size, sha256)) = core_io::hash_file(&path).await? else {
        // A missing copy is for `kei reconcile`; check it again later.
        return Ok(Visit::Skipped);
    };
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
            tracing::warn!(error = %format!("{error:#}"), "Could not read a stored photo record");
            return Ok(Visit::Failed);
        }
    };
    let owned: EmbeddedMetadataFields = match row.meta_fields.as_deref() {
        Some(json) => serde_json::from_str(json).unwrap_or_default(),
        None => EmbeddedMetadataFields::default(),
    };
    let payload = writers::payload(settings, &asset, &row.rendition, &row.albums, owned)?;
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
        return Ok(Visit::Failed);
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
    let mut embed_held: Option<Hold> = None;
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
            },
            None => {
                writers::prepare_embed(
                    settings,
                    &path,
                    expected,
                    row.source_sha.as_deref(),
                    &payload,
                )
                .await
            }
        };
        match outcome {
            Outcome::Written(prepared) => {
                let output = prepared.output_sha256();
                let fields = prepared.fields_json()?;
                state
                    .set_pending(row.id, &output, Some(fields.clone()))
                    .await?;
                crate::kill_point::reached("metadata-receipt-written");
                match writers::publish_embed(&path, prepared).await {
                    Outcome::Written(installed) => written = Some((installed, fields)),
                    Outcome::Changed => {
                        state.mark_modified(row.id).await?;
                        return Ok(Visit::Modified);
                    }
                    Outcome::Unchanged | Outcome::Failed | Outcome::Refused => {
                        return Ok(Visit::Failed);
                    }
                }
            }
            Outcome::Unchanged => {}
            Outcome::Changed => {
                state.mark_modified(row.id).await?;
                return Ok(Visit::Modified);
            }
            Outcome::Failed => {
                return Ok(Visit::Failed);
            }
            // The sidecar does not depend on the media rewrite; still write it.
            Outcome::Refused => embed_refused = true,
        }
    }
    let mut sidecar = false;
    if settings_writes_sidecar(settings) {
        match writers::write_sidecar(settings, &path, row.source_sha.as_deref(), &payload).await {
            Outcome::Written(()) => sidecar = true,
            Outcome::Unchanged => {}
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
    if embed_refused {
        state.metadata_refused(row.id, &refused).await?;
        return Ok(Visit::Failed);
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
