//! The file operations the sync core needs, on top of the existing path
//! derivation and transfer owners. Publication rules stay in `file/`:
//! a verified `.part`, no-overwrite publication unless the caller proves the
//! current bytes, and a durable parent directory before success is returned.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio_util::sync::CancellationToken;

use super::error::DownloadError;
use super::file::{
    DownloadClient, DownloadLimits, DownloadOpts, ExistingFileFingerprint, FinalPublication,
    PublicationOutcome, download_file,
};
use super::filter::{PathDerivationConfig, derive_expected_paths, is_asset_filtered};
use crate::icloud::photos::PhotoAsset;
use crate::retry::RetryConfig;

/// One file the path rules place for an asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpectedFile {
    pub(crate) rendition: &'static str,
    /// With primary naming, the role this file plays for its photo:
    /// `still` or `motion` for the current rendition at the plain name, and
    /// `still_original` or `motion_original` for the original kept beside
    /// it. Empty for every other file. The rendition filling a slot changes
    /// when the photo is edited or reverted; the slot's path does not.
    pub(crate) slot: &'static str,
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
    pub(crate) checksum: String,
    /// Empty or a stored placeholder unless the asset came from a fresh lookup.
    pub(crate) url: String,
}

/// The files `config` places for `asset`, or nothing if its filters exclude it.
pub(crate) fn expected_files(
    asset: &PhotoAsset,
    config: &PathDerivationConfig,
) -> Vec<ExpectedFile> {
    if is_asset_filtered(asset, config).is_some() {
        return Vec::new();
    }
    derive_expected_paths(asset, config)
        .into_iter()
        .map(|derived| ExpectedFile {
            rendition: derived.version_size.as_str(),
            slot: derived.primary_slot(),
            path: derived.path,
            size: derived.size,
            checksum: derived.checksum.into(),
            url: derived.url.into(),
        })
        .collect()
}

/// The bytes kei last recorded for a file it may replace.
pub(crate) type Recorded = ExistingFileFingerprint;

#[derive(Debug, thiserror::Error)]
pub(crate) enum FetchError {
    /// The download URL is no longer accepted; a fresh lookup may fix it.
    #[error("download URL expired")]
    Expired,
    #[error("interrupted")]
    Interrupted,
    /// The copy to replace became read-only while it downloaded; it is kept.
    #[error("the copy is read-only")]
    ReadOnly,
    #[error(transparent)]
    Failed(anyhow::Error),
}

pub(crate) struct Fetch<'a, C> {
    pub(crate) client: &'a C,
    pub(crate) url: &'a str,
    /// The download folder `path` is below. No folder between them may be
    /// a link.
    pub(crate) root: &'a Path,
    pub(crate) path: &'a Path,
    pub(crate) checksum: &'a str,
    pub(crate) size: u64,
    pub(crate) temp_suffix: &'a str,
    pub(crate) retry: &'a RetryConfig,
    /// Replace only these exact bytes; `None` publishes without overwriting.
    pub(crate) replace: Option<Recorded>,
    /// Capture time for the file's modification time.
    pub(crate) modified: i64,
    pub(crate) cancel: &'a CancellationToken,
    pub(crate) bandwidth: Option<&'a super::BandwidthLimiter>,
}

/// Download one copy, verify it, publish it and sync its parent directory.
/// Returns the published bytes' SHA-256 and the bytes received. Before replacing
/// an existing copy, `before_replace` receives the verified bytes' SHA-256
/// so the caller can record them first.
pub(crate) async fn fetch<C: DownloadClient>(
    request: Fetch<'_, C>,
    before_replace: impl AsyncFnOnce(&str) -> anyhow::Result<()>,
) -> Result<Fetched, FetchError> {
    let result = download_file(
        request.client,
        request.url,
        request.path,
        request.checksum,
        request.retry,
        request.temp_suffix,
        DownloadOpts {
            root: Some(request.root),
            expected_size: Some(request.size),
        },
        DownloadLimits {
            shutdown_token: Some(request.cancel),
            bandwidth_limiter: request.bandwidth,
        },
    )
    .await;
    let mut downloaded = match result {
        Ok(downloaded) => downloaded,
        Err(DownloadError::Interrupted { .. }) => return Err(FetchError::Interrupted),
        Err(error) if error.is_refused_url() => return Err(FetchError::Expired),
        Err(error) => return Err(FetchError::Failed(error.into())),
    };
    let fingerprint = downloaded.fingerprint().await.map_err(FetchError::Failed)?;
    // The transfer counted the bytes it wrote. The file itself is longer when
    // an earlier release of kei with its own data folder, which appends,
    // wrote to the same partial file.
    if fingerprint.size != request.size {
        downloaded.discard().await;
        return Err(FetchError::Failed(
            DownloadError::ContentLengthMismatch {
                path: request.path.display().to_string().into(),
                expected: request.size,
                received: fingerprint.size,
            }
            .into(),
        ));
    }
    downloaded
        .set_times(file_times(request.modified))
        .await
        .map_err(FetchError::Failed)?;
    let sha256 = data_encoding::HEXLOWER.encode(&fingerprint.sha256);
    // CONTRACT: FILE_PUBLISH_NO_OVERWRITE
    // Replacement is asked for only with the bytes the caller recorded;
    // every other download publishes without replacing.
    let publication = match request.replace {
        Some(recorded) => FinalPublication::ReplaceLocal {
            fingerprint: recorded,
            replacement: fingerprint,
        },
        None => FinalPublication::NoReplace,
    };
    if request.replace.is_some() {
        // CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
        // Checked again before anything is recorded for the replacement:
        // the copy may have become read-only since its batch was prepared.
        // Publication checks once more at the swap.
        if read_only(request.path).await.map_err(FetchError::Failed)? == Some(true) {
            downloaded.discard().await;
            return Err(FetchError::ReadOnly);
        }
        before_replace(&sha256).await.map_err(FetchError::Failed)?;
    }
    // Installed and identical-existing bytes both leave exactly the verified
    // content at the path; the recorded hash is the same either way.
    let outcome = match downloaded.publish(request.path, publication).await {
        Ok(outcome) => outcome,
        // The copy turned read-only at the swap and was put back.
        Err(error) if super::file::classify_conditional_publish_error(&error).read_only => {
            downloaded.discard().await;
            return Err(FetchError::ReadOnly);
        }
        Err(error) => return Err(FetchError::Failed(error)),
    };
    if matches!(outcome, PublicationOutcome::Installed) {
        // Publication closed the write handle, which on NFS resets the file's
        // time to the current time (#1348). Set the capture time again on the
        // published file, still checked to be the one kei wrote. An identical
        // file that was already at the path keeps its own time.
        if let Err(error) = downloaded.set_times(file_times(request.modified)).await {
            tracing::warn!(target: "kei::download::file",
                path = %request.path.display(),
                error = %format_args!("{error:#}"),
                "Saved the file, but could not set its file date to the time it was taken. The file is complete; only its date may show the download time"
            );
        }
    }
    crate::fs_util::fsync_parent_dir_async(request.path)
        .await
        .map_err(|error| FetchError::Failed(error.into()))?;
    Ok(Fetched {
        sha256,
        bytes: downloaded.bytes_fetched,
    })
}

/// A copy `fetch` saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    /// The saved bytes' SHA-256, lowercase hex.
    pub(crate) sha256: String,
    /// Bytes received from the server for this copy; a resumed download
    /// counts only the rest.
    pub(crate) bytes: u64,
}

/// Finish a replacement of `path` (below the download folder `root`) that a
/// stop interrupted, so its bytes can be compared: put back the old version
/// when nothing took its place, or remove it once it holds `recorded`
/// (lowercase hex SHA-256), the bytes the copy's row recorded. Anything else
/// is kept and logged. Does nothing when no replacement was in progress.
pub(crate) async fn recover_replacement(
    root: &Path,
    path: &Path,
    recorded: Option<&str>,
) -> anyhow::Result<()> {
    let recorded = recorded.and_then(parse_sha256);
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        super::file::settle_replacement_blocking(&root, &path, recorded)
    })
    .await?
}

/// Whether kei may not replace `path` because an interrupted replacement
/// left a file beside it that [`recover_replacement`] could not identify.
/// Callers skip the download or rewrite they would otherwise prepare, since
/// the replacement would be refused.
pub(crate) async fn replacement_blocked(path: &Path) -> anyhow::Result<bool> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || super::file::replacement_blocked_blocking(&path)).await?
}

/// Test seam: the staging path a download of `checksum` (iCloud's base64
/// checksum) to `path` uses.
#[cfg(test)]
pub(crate) fn staging_path_for_tests(path: &Path, checksum: &str, suffix: &str) -> PathBuf {
    super::file::temp_download_path(path, checksum, suffix).unwrap()
}

pub(crate) use super::file::RecordedTemp;

/// Remove the temporary file at `path` only while it is the file kei
/// recorded: `identity`, where the filesystem gave one, and `size` and
/// `sha256` (lowercase hex) of the bytes kei wrote. Its folder is synced
/// after a removal. `root` is the download folder `path` is below.
pub(crate) async fn remove_recorded_temp(
    root: &Path,
    path: &Path,
    size: u64,
    sha256: &str,
    identity: Option<crate::fs_util::FileIdentity>,
) -> anyhow::Result<RecordedTemp> {
    let Some(sha256) = parse_sha256(sha256) else {
        return Ok(RecordedTemp::Kept("its recorded SHA-256 is malformed"));
    };
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        super::file::remove_recorded_temp_blocking(
            &root,
            &path,
            ExistingFileFingerprint { size, sha256 },
            identity,
        )
    })
    .await?
}

/// Remove the copies a finished replacement of `path` displaced to its
/// staging paths and that kei did not get to remove before it stopped:
/// only those holding `recorded` (lowercase hex SHA-256), the bytes the
/// copy's row recorded before the replacement. Returns how many went.
/// `root` is the download folder `path` is below.
pub(crate) async fn remove_displaced_copies(
    root: &Path,
    path: &Path,
    temp_suffix: &str,
    recorded: &str,
) -> anyhow::Result<usize> {
    let Some(recorded) = parse_sha256(recorded) else {
        return Ok(0);
    };
    let (root, path, temp_suffix) = (
        root.to_path_buf(),
        path.to_path_buf(),
        temp_suffix.to_owned(),
    );
    tokio::task::spawn_blocking(move || {
        super::file::remove_displaced_copies_blocking(&root, &path, &temp_suffix, recorded)
    })
    .await?
}

/// Remove the file at `path`, where a finished replacement displaced the
/// copy's old version, only while it holds `recorded` (lowercase hex
/// SHA-256), the bytes the copy's row recorded before the replacement.
/// `root` is the download folder `path` is below.
pub(crate) async fn remove_displaced_copy(
    root: &Path,
    path: &Path,
    recorded: &str,
) -> anyhow::Result<RecordedTemp> {
    let Some(recorded) = parse_sha256(recorded) else {
        return Ok(RecordedTemp::Kept("its recorded SHA-256 is malformed"));
    };
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        super::file::remove_displaced_copy_blocking(&root, &path, recorded)
    })
    .await?
}

/// SHA-256 and size of a regular file kei is about to adopt or replace.
pub(crate) async fn hash_file(path: &Path) -> anyhow::Result<Option<(u64, String)>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => anyhow::bail!(
            "{} is not a file (it may be a folder or a link)",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let fingerprint = super::file::fingerprint_regular_file(path).await?;
    Ok(Some((
        fingerprint.size,
        data_encoding::HEXLOWER.encode(&fingerprint.sha256),
    )))
}

/// Whether the file at `path` is read-only: on Unix its owner write bit is
/// clear, on Windows its read-only attribute is set. `None` when there is no
/// file. A symlink is judged by its target.
pub(crate) async fn read_only(path: &Path) -> anyhow::Result<Option<bool>> {
    let meta = match tokio::fs::metadata(path).await {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    Ok(Some(is_read_only(&meta)))
}

/// Whether `meta` describes a read-only file, as [`read_only`] judges it.
pub(crate) fn is_read_only(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o200 == 0
    }
    #[cfg(not(unix))]
    {
        meta.permissions().readonly()
    }
}

pub(crate) fn parse_sha256(value: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    if value.len() != 64 {
        return None;
    }
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(value.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn file_times(timestamp: i64) -> std::fs::FileTimes {
    let time = if timestamp >= 0 {
        UNIX_EPOCH + Duration::from_secs(timestamp.unsigned_abs())
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(timestamp.unsigned_abs()))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    };
    std::fs::FileTimes::new()
        .set_modified(time)
        .set_accessed(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hex_round_trips() {
        let bytes = [0xabu8; 32];
        assert_eq!(
            parse_sha256(&data_encoding::HEXLOWER.encode(&bytes)),
            Some(bytes)
        );
        assert_eq!(parse_sha256("zz"), None);
    }
}
