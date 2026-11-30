//! The file operations the sync core needs, on top of the existing path
//! derivation and transfer owners. Publication rules stay in `file/`:
//! a verified `.part`, no-overwrite publication unless the caller proves the
//! current bytes, and a durable parent directory before success is returned.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use tokio_util::sync::CancellationToken;

use super::error::DownloadError;
use super::file::{
    DownloadLimits, DownloadOpts, ExistingFileFingerprint, FinalPublication,
    download_file_with_mode,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Recorded {
    pub(crate) size: u64,
    pub(crate) sha256: [u8; 32],
}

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

pub(crate) struct Fetch<'a> {
    pub(crate) client: &'a Client,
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
/// Returns the published bytes' SHA-256 and the bytes transferred. Before replacing
/// an existing copy, `before_replace` receives the verified bytes' SHA-256
/// so the caller can record them first.
pub(crate) async fn fetch(
    request: Fetch<'_>,
    before_replace: impl AsyncFnOnce(&str) -> anyhow::Result<()>,
) -> Result<Fetched, FetchError> {
    let publication = match request.replace {
        Some(recorded) => FinalPublication::ReplaceLocal {
            fingerprint: ExistingFileFingerprint {
                size: recorded.size,
                sha256: recorded.sha256,
            },
            modified: None,
        },
        None => FinalPublication::NoReplace,
    };
    let result = download_file_with_mode(
        request.client,
        request.url,
        request.path,
        request.checksum,
        request.retry,
        request.temp_suffix,
        DownloadOpts {
            root: Some(request.root),
            skip_rename: true,
            expected_size: Some(request.size),
            publication,
        },
        DownloadLimits {
            shutdown_token: Some(request.cancel),
            bandwidth_limiter: request.bandwidth,
            ..DownloadLimits::default()
        },
        crate::personality::Mode::Off,
    )
    .await;
    let mut downloaded = match result {
        Ok(downloaded) => downloaded,
        Err(DownloadError::Interrupted { .. }) => return Err(FetchError::Interrupted),
        Err(error) if error.is_refused_url() => return Err(FetchError::Expired),
        Err(error) => return Err(FetchError::Failed(error.into())),
    };
    let fingerprint = downloaded.fingerprint().await.map_err(FetchError::Failed)?;
    downloaded
        .set_times(file_times(request.modified))
        .await
        .map_err(FetchError::Failed)?;
    let sha256 = hex(&fingerprint.sha256);
    if request.replace.is_some() {
        // CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
        // Checked again just before the replacement: the copy may have
        // become read-only since its batch was prepared.
        if read_only(request.path).await.map_err(FetchError::Failed)? == Some(true) {
            downloaded.discard().await;
            return Err(FetchError::ReadOnly);
        }
        before_replace(&sha256).await.map_err(FetchError::Failed)?;
    }
    // Installed and identical-existing bytes both leave exactly the verified
    // content at the path; the recorded hash is the same either way.
    let _installed_or_identical = downloaded
        .publish(request.path, publication)
        .await
        .map_err(FetchError::Failed)?;
    crate::fs_util::fsync_parent_dir_async(request.path)
        .await
        .map_err(|error| FetchError::Failed(error.into()))?;
    Ok(Fetched {
        sha256,
        bytes: downloaded.bytes_written,
    })
}

/// A copy `fetch` saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    /// The saved bytes' SHA-256, lowercase hex.
    pub(crate) sha256: String,
    /// Bytes this attempt transferred; a resumed download counts only the rest.
    pub(crate) bytes: u64,
}

/// Finish or undo a replacement at `path` that a crash interrupted, so its
/// bytes can be compared. Does nothing when no replacement was in progress.
pub(crate) async fn recover_replacement(path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || super::file::recover_file_replacement(&path)).await??;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = path;
    Ok(())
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
/// after a removal.
pub(crate) async fn remove_recorded_temp(
    path: &Path,
    size: u64,
    sha256: &str,
    identity: Option<crate::fs_util::FileIdentity>,
) -> anyhow::Result<RecordedTemp> {
    let Some(sha256) = parse_sha256(sha256) else {
        return Ok(RecordedTemp::Kept("its recorded SHA-256 is malformed"));
    };
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        super::file::remove_recorded_temp_blocking(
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
pub(crate) async fn remove_displaced_copies(
    path: &Path,
    temp_suffix: &str,
    recorded: &str,
) -> anyhow::Result<usize> {
    let Some(recorded) = parse_sha256(recorded) else {
        return Ok(0);
    };
    let (path, temp_suffix) = (path.to_path_buf(), temp_suffix.to_owned());
    tokio::task::spawn_blocking(move || {
        super::file::remove_displaced_copies_blocking(&path, &temp_suffix, recorded)
    })
    .await?
}

/// SHA-256 and size of a regular file kei is about to adopt or replace.
pub(crate) async fn hash_file(path: &Path) -> anyhow::Result<Option<(u64, String)>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => anyhow::bail!("{} is not a regular file", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let fingerprint = super::file::fingerprint_regular_file(path).await?;
    Ok(Some((fingerprint.size, hex(&fingerprint.sha256))))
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
    #[cfg(unix)]
    let read_only = {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o200 == 0
    };
    #[cfg(not(unix))]
    let read_only = meta.permissions().readonly();
    Ok(Some(read_only))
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

pub(crate) fn hex(bytes: &[u8; 32]) -> String {
    use std::fmt::Write;
    bytes
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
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
        assert_eq!(parse_sha256(&hex(&bytes)), Some(bytes));
        assert_eq!(parse_sha256("zz"), None);
    }
}
