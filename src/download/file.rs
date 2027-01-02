//! File transfer, validation, and safe publication.
//!
//! Transfer owns HTTP retries and temporary-file writes. Validation owns media
//! and response checks; fingerprinting supplies same-read byte evidence.
//! Publication handles no-overwrite collisions. Replacement owns stable-input
//! checks and restoration. Reconciliation removes temporary files and displaced
//! copies only when durable state records them. Platform primitives stay below
//! these policies. Child dependencies are one-way.

mod fingerprint;
mod icloud_checksum;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod move_aside;
mod platform;
mod publication;
mod reconciliation;
mod replacement;
mod staging;
mod transfer;
mod validation;

#[cfg(test)]
mod test_support;

pub(super) use fingerprint::ExistingFileFingerprint;
pub(crate) use fingerprint::compute_sha256_and_icloud_checksum;
pub(super) use fingerprint::fingerprint_confined_with_icloud_blocking;
#[cfg(any(feature = "xmp", test))]
pub(super) use fingerprint::fingerprint_open_file_snapshot_blocking;
pub(super) use fingerprint::fingerprint_regular_file;
#[cfg(feature = "xmp")]
pub(super) use fingerprint::fingerprint_regular_file_snapshot_blocking;
#[cfg(test)]
pub(crate) use fingerprint::full_reads;
pub(crate) use icloud_checksum::IcloudChecksum;
#[cfg(test)]
pub(crate) use icloud_checksum::icloud_checksum_for_tests;
pub(crate) use reconciliation::RecordedTemp;
pub(super) use reconciliation::{remove_checked, remove_displaced_copies_blocking};

pub(super) use publication::PublicationOutcome;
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
pub(super) use replacement::publish_entry_if_unchanged_blocking;
#[cfg(feature = "xmp")]
pub(super) use replacement::publish_file_if_unchanged;
#[cfg(test)]
pub(super) use replacement::publish_file_if_unchanged_blocking;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) use replacement::{refuse_swaps_for_tests, swap_path_for_tests};
pub(super) use transfer::DownloadClient;
pub(super) use transfer::DownloadLimits;
pub(super) use transfer::DownloadOpts;
pub(super) use transfer::DownloadedFile;
pub(super) use transfer::download_file;
#[cfg(test)]
pub(super) use transfer::temp_download_path;
pub(crate) use validation::is_heif_content;

/// Whether a file an interrupted replacement left beside `path` stops kei
/// from replacing it: see `move_aside::blocking_entry`. Ask after
/// [`settle_replacement_blocking`], which removes or puts back every such
/// file it can identify.
pub(super) fn replacement_blocked_blocking(path: &std::path::Path) -> anyhow::Result<bool> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        Ok(move_aside::blocking_entry(path)?.is_some())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Finish a replacement of `path` that kei stopped during, before `path`
/// is read: see `move_aside::settle`. `root` is the download folder.
/// Only Linux and macOS have a replacement that a stop can leave half
/// done.
pub(super) fn settle_replacement_blocking(
    root: &std::path::Path,
    path: &std::path::Path,
    recorded: Option<[u8; 32]>,
) -> anyhow::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use anyhow::Context;
        move_aside::settle(root, path, recorded).with_context(|| {
            format!(
                "Could not check for an interrupted replacement of {}",
                path.display()
            )
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (root, path, recorded);
        Ok(())
    }
}
