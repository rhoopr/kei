//! File transfer, validation, and safe publication.
//!
//! Transfer owns HTTP retries and temporary-file writes. Validation owns media
//! and response checks; fingerprinting supplies same-read byte evidence.
//! Publication handles no-overwrite collisions. Replacement owns stable-input
//! checks and restoration. Reconciliation removes temporary files and displaced
//! copies only when durable state records them. Platform primitives stay below
//! these policies. Child dependencies are one-way.

mod fingerprint;
mod platform;
mod publication;
mod reconciliation;
mod replacement;
#[cfg(target_os = "linux")]
mod replacement_recovery;
mod staging;
mod transfer;
mod validation;

#[cfg(test)]
mod test_support;

pub(super) use fingerprint::ExistingFileFingerprint;
pub(crate) use fingerprint::compute_sha256;
pub(super) use fingerprint::fingerprint_open_file_snapshot_blocking;
pub(super) use fingerprint::fingerprint_regular_file;
#[cfg(feature = "xmp")]
pub(super) use fingerprint::fingerprint_regular_file_snapshot_blocking;
#[cfg(all(test, feature = "xmp"))]
pub(crate) use fingerprint::full_reads;
pub(crate) use reconciliation::RecordedTemp;
pub(super) use reconciliation::{remove_displaced_copies_blocking, remove_recorded_temp_blocking};

#[cfg(test)]
pub(crate) use publication::refuse_publication_for_tests;
pub(crate) use publication::{FolderPublication, folder_publication};
#[cfg_attr(
    not(feature = "xmp"),
    allow(
        unused_imports,
        reason = "Preserve the file facade type without XMP callers"
    )
)]
pub(super) use replacement::ConditionalPublishTargetChanged;
pub(super) use replacement::FinalPublication;
pub(super) use replacement::classify_conditional_publish_error;
#[cfg(feature = "xmp")]
pub(super) use replacement::publish_file_if_unchanged;
pub(super) use replacement::publish_file_if_unchanged_at_mtime_blocking;
pub(super) use replacement::publish_file_if_unchanged_blocking;
pub(super) use transfer::DownloadClient;
pub(super) use transfer::DownloadLimits;
pub(super) use transfer::DownloadOpts;
pub(super) use transfer::download_file;
#[cfg(test)]
pub(super) use transfer::temp_download_path;
pub(crate) use validation::is_heif_content;

#[cfg(all(target_os = "linux", feature = "xmp"))]
pub(super) fn cleanup_prepared_sidecar(
    path: &std::path::Path,
    expected: ExistingFileFingerprint,
    identity: crate::fs_util::FileIdentity,
) -> anyhow::Result<()> {
    replacement_recovery::cleanup_prepared(path, expected, identity)
}

#[cfg(target_os = "linux")]
pub(super) fn recover_file_replacement(path: &std::path::Path) -> anyhow::Result<()> {
    use anyhow::Context;
    replacement_recovery::recover_target(path).with_context(|| {
        let folder = replacement_recovery::directory_path(path).map_or_else(
            |_| "beside it".to_owned(),
            |folder| folder.display().to_string(),
        );
        format!(
            "Could not finish an interrupted replacement of {}; kei keeps its recovery folder {folder}, which may hold the original",
            path.display()
        )
    })
}
