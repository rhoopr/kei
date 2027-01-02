//! The file operations the sync core needs, on top of the existing path
//! derivation and transfer owners. Publication rules stay in `file/`:
//! a verified `.part`, no-overwrite publication unless the caller proves the
//! current bytes, and a durable parent directory before success is returned.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio_util::sync::CancellationToken;

use super::error::DownloadError;
use super::file::{
    DownloadClient, DownloadLimits, DownloadOpts, DownloadedFile, ExistingFileFingerprint,
    FinalPublication, IcloudChecksum, PublicationOutcome, download_file,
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

/// The files the path rules place for an asset, or why there are none. An
/// asset without files names its reason, so planning cannot take one iCloud
/// described badly for one the user left out (#1491).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Expected {
    /// At least one file.
    Files(Vec<ExpectedFile>),
    /// The settings leave the asset out by media type or date.
    LeftOut,
    /// iCloud sent no version of the asset that kei can download.
    NoVersion,
}

/// The files `config` places for `asset`.
pub(crate) fn expected_files(asset: &PhotoAsset, config: &PathDerivationConfig) -> Expected {
    if is_asset_filtered(asset, config).is_some() {
        return Expected::LeftOut;
    }
    let files: Vec<ExpectedFile> = derive_expected_paths(asset, config)
        .into_iter()
        .map(|derived| ExpectedFile {
            rendition: derived.version_size.as_str(),
            slot: derived.primary_slot(),
            path: derived.path,
            size: derived.size,
            checksum: derived.checksum.into(),
            url: derived.url.into(),
        })
        .collect();
    if files.is_empty() {
        Expected::NoVersion
    } else {
        Expected::Files(files)
    }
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

/// Download one copy to its staging file and check it against iCloud's
/// checksum. Returns the file, its fingerprint and every byte received.
// CONTRACT: DOWNLOAD_CHECKED_AGAINST_ICLOUD_CHECKSUM
// A download that does not match is discarded and downloaded again from the
// start. It is kept without a match only when iCloud's checksum has an
// unknown format, or when two downloads in a row gave the same bytes: then
// the formula, not the download, is the likely cause, and a checksum kei
// cannot confirm must never keep a photo out of the backup.
async fn download_checked<C: DownloadClient>(
    request: &Fetch<'_, C>,
) -> Result<(DownloadedFile, ExistingFileFingerprint, u64), FetchError> {
    let expected = IcloudChecksum::parse(request.checksum);
    let mut received = 0;
    let mut refused = None;
    let mut attempt = 0;
    loop {
        let downloaded = download_staged(request).await?;
        received += downloaded.bytes_fetched;
        let (fingerprint, actual) = downloaded.fingerprint().await.map_err(FetchError::Failed)?;
        // The transfer counted the bytes it wrote. The file itself is longer
        // when an earlier release of kei with its own data folder, which
        // appends, wrote to the same partial file.
        if fingerprint.size != request.size {
            downloaded.discard().await;
            let error = DownloadError::ContentLengthMismatch {
                path: request.path.display().to_string().into(),
                expected: request.size,
                received: fingerprint.size,
            };
            crate::support::observe(
                "support_task_error_v1",
                crate::support::download_error_fields("download", &error),
            );
            return Err(FetchError::Failed(error.into()));
        }
        if expected.is_none_or(|expected| expected == actual) {
            return Ok((downloaded, fingerprint, received));
        }
        if refused == Some(fingerprint.sha256) {
            tracing::warn!(target: "kei::download::file",
                path = %request.path.display(),
                "iCloud sent the same file twice, but it does not match iCloud's checksum. kei saves it anyway; open it to check that it is not damaged"
            );
            return Ok((downloaded, fingerprint, received));
        }
        refused = Some(fingerprint.sha256);
        let error = DownloadError::ChecksumMismatch {
            path: request.path.display().to_string().into(),
        };
        crate::support::observe(
            "support_task_error_v1",
            crate::support::download_error_fields("download", &error),
        );
        // A damaged file left at the staging path would be resumed, and its
        // bytes would then pass for a second download.
        if !downloaded.discard().await {
            return Err(FetchError::Failed(anyhow::anyhow!(
                "The download of {} does not match iCloud's checksum, and kei could not remove \
                 its temporary file",
                request.path.display()
            )));
        }
        // One more download is made even without retries: only a second one
        // can tell a damaged download from a checksum kei misreads.
        if attempt >= request.retry.max_retries.max(1) {
            return Err(FetchError::Failed(error.into()));
        }
        let delay = request.retry.delay_for_retry(attempt);
        tracing::warn!(target: "kei::download::file",
            path = %request.path.display(),
            retry_delay_secs = delay.as_secs(),
            "The download does not match iCloud's checksum, so it may be damaged; downloading it again from the start"
        );
        tokio::select! {
            biased;
            () = request.cancel.cancelled() => return Err(FetchError::Interrupted),
            () = tokio::time::sleep(delay) => {}
        }
        attempt += 1;
    }
}

/// Download one copy to its staging file, with the transfer's own retries.
async fn download_staged<C: DownloadClient>(
    request: &Fetch<'_, C>,
) -> Result<DownloadedFile, FetchError> {
    download_file(
        request.client,
        request.url,
        request.path,
        request.checksum,
        request.retry,
        request.temp_suffix,
        DownloadOpts {
            root: request.root,
            expected_size: request.size,
        },
        DownloadLimits {
            shutdown_token: Some(request.cancel),
            bandwidth_limiter: request.bandwidth,
        },
    )
    .await
    .map_err(|error| match error {
        DownloadError::Interrupted { .. } => FetchError::Interrupted,
        error if error.is_refused_url() => FetchError::Expired,
        error => FetchError::Failed(error.into()),
    })
}

/// Download one copy, verify it, publish it and sync its parent directory.
/// Returns the published bytes' SHA-256 and the bytes received. Before replacing
/// an existing copy, `before_replace` receives the verified bytes' SHA-256
/// so the caller can record them first.
pub(crate) async fn fetch<C: DownloadClient>(
    request: Fetch<'_, C>,
    before_replace: impl AsyncFnOnce(&str) -> anyhow::Result<()>,
) -> Result<Fetched, FetchError> {
    let (mut downloaded, fingerprint, received) = Box::pin(download_checked(&request)).await?;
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
        if read_only(request.path).await.map_err(FetchError::Failed)? == Some(true) {
            downloaded.discard().await;
            return Err(FetchError::ReadOnly);
        }
        before_replace(&sha256).await.map_err(FetchError::Failed)?;
    }
    // Installed and identical-existing bytes both leave exactly the verified
    // content at the path; the recorded hash is the same either way.
    let outcome = downloaded
        .publish(request.path, publication)
        .await
        .map_err(FetchError::Failed)?;
    if matches!(outcome, PublicationOutcome::Installed) {
        // Publication closed the write handle, which on NFS resets the file's
        // time to the current time (#1348). Set the capture time again on the
        // published file. An identical file that was already at the path keeps
        // its own time.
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
        bytes: received,
    })
}

/// A copy `fetch` saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fetched {
    /// The saved bytes' SHA-256, lowercase hex.
    pub(crate) sha256: String,
    /// Bytes received from the server for this copy; a resumed download
    /// counts only the rest, and one discarded for its checksum counts too.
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

/// Remove the regular file at `path`, a metadata rewrite's temporary file,
/// only while `may_remove` accepts the SHA-256 (lowercase hex) of its bytes.
/// Its folder is synced after a removal. `root` is the download folder
/// `path` is below.
pub(crate) async fn remove_temp_if(
    root: &Path,
    path: &Path,
    may_remove: impl FnOnce(&str) -> bool + Send + 'static,
) -> anyhow::Result<RecordedTemp> {
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        super::file::remove_checked(
            &root,
            &path,
            |actual| may_remove(&data_encoding::HEXLOWER.encode(&actual.sha256)),
            None,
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

/// Size, SHA-256, and iCloud checksum of a regular file in one read.
pub(crate) async fn hash_file_with_icloud_checksum(
    path: &Path,
) -> anyhow::Result<Option<(u64, String, super::file::IcloudChecksum)>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => anyhow::bail!(
            "{} is not a file (it may be a folder or a link)",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(
        super::file::compute_sha256_and_icloud_checksum(path).await?,
    ))
}

/// Single-read SHA-256, iCloud checksum and file identity of a regular file
/// below the download folder.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ConfinedFileHash {
    pub(crate) size: u64,
    pub(crate) sha256: String,
    pub(crate) icloud_checksum: super::file::IcloudChecksum,
    pub(crate) identity: Option<crate::fs_util::FileIdentity>,
}

/// Hash a regular file at `path` below `root` without following any link along
/// the path or at the leaf, returning its size, SHA-256, iCloud checksum and
/// filesystem identity in one read. Returns `Ok(None)` when missing.
pub(crate) async fn hash_confined_with_icloud_checksum(
    root: &Path,
    path: &Path,
) -> anyhow::Result<Option<ConfinedFileHash>> {
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        Ok(
            super::file::fingerprint_confined_with_icloud_blocking(&root, &path)?.map(
                |(fingerprint, icloud_checksum, identity)| ConfinedFileHash {
                    size: fingerprint.size,
                    sha256: data_encoding::HEXLOWER.encode(&fingerprint.sha256),
                    icloud_checksum,
                    identity,
                },
            ),
        )
    })
    .await?
}

/// Single-read SHA-256 and iCloud checksum of a regular file kei is about to
/// adopt at `path` below `root`. Returns `Ok(None)` only when the file is not
/// found; links, folders, and broken parent paths fail instead of looking
/// missing.
pub(crate) async fn hash_file_for_adoption(
    root: &Path,
    path: &Path,
) -> anyhow::Result<Option<ConfinedFileHash>> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => anyhow::bail!(
            "{} is not a file (it may be a folder or a link)",
            path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    hash_confined_with_icloud_checksum(root, path).await
}

/// Confirm that `path` below `root` is still a regular file without links,
/// with `expected_size` and (when available) the same [`FileIdentity`] seen
/// when it was hashed.
pub(crate) async fn confirm_confined_identity(
    root: &Path,
    path: &Path,
    expected: Option<crate::fs_util::FileIdentity>,
    expected_size: u64,
) -> anyhow::Result<bool> {
    let (root, path) = (root.to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || {
        let Ok(entry) = crate::fs_util::ConfinedPath::open(&root, &path) else {
            return Ok(false);
        };
        let file = match expected {
            Some(identity) => entry.validate_identity(identity),
            None => entry.open_regular(),
        };
        match file {
            Ok(file) => Ok(file
                .metadata()
                .is_ok_and(|meta| meta.len() == expected_size)),
            Err(_) => Ok(false),
        }
    })
    .await?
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

fn is_read_only(meta: &std::fs::Metadata) -> bool {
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
