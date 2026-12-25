//! HTTP requests, retry, resume, and temporary-file writes.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Context;
use base64::Engine;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use reqwest::Client;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::download::error::DownloadError;
use crate::download::limiter::BandwidthLimiter;
use crate::fs_util::{ConfinedPath, ConfinedRoot, file_identity};
use crate::retry::RetryConfig;

use super::fingerprint::{ExistingFileFingerprint, fingerprint_open_file_snapshot_blocking};
use super::publication::publish_part_to_final;
use super::replacement::{Entries, FinalPublication};
use super::validation::{
    rejecting_content_type_reason, validate_download_lengths, validate_downloaded_file,
    validate_resume_content_range, validate_resume_size,
};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// HTTP response from a download request.
pub(crate) struct DownloadResponse {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
    pub content_type: Option<String>,
    /// How long the server asked kei to wait before trying again, from a
    /// `Retry-After` header, capped at [`crate::retry::RETRY_AFTER_LIMIT`].
    pub retry_after: Option<std::time::Duration>,
    pub stream: Pin<Box<dyn Stream<Item = Result<Bytes, BoxError>> + Send>>,
}

/// Trait abstracting HTTP GET for the download pipeline.
///
/// Implemented by `reqwest::Client` for production use and by test stubs
/// for exercising the full download-to-disk flow without a network.
#[async_trait::async_trait]
pub(crate) trait DownloadClient: Send + Sync {
    async fn fetch(
        &self,
        url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError>;
}

#[async_trait::async_trait]
impl DownloadClient for Client {
    async fn fetch(
        &self,
        url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        let mut request = Self::get(self, url);
        if let Some(offset) = resume_from {
            request = request.header("Range", format!("bytes={offset}-"));
        }
        // reqwest's error text includes the URL, whose path is a token for
        // this file; the text reaches logs, the state file and the report.
        let response = request.send().await.map_err(reqwest::Error::without_url)?;
        let status = response.status().as_u16();
        let content_length = response.content_length();
        let content_range = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .map(std::string::ToString::to_string);
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(std::string::ToString::to_string);
        let retry_after = crate::retry::parse_retry_after_header(
            response.headers(),
            crate::retry::RETRY_AFTER_LIMIT,
        );
        let stream = response
            .bytes_stream()
            .map(|r| r.map_err(|e| Box::new(e.without_url()) as BoxError));
        Ok(DownloadResponse {
            status,
            content_length,
            content_range,
            content_type,
            retry_after,
            stream: Box::pin(stream),
        })
    }
}

/// Derive a bounded staging filename from the lossless absolute destination
/// and provider content generation. MMCS checksums identify generations; they
/// are not local content hashes. Legacy checksum-only paths are not adopted.
pub(in crate::download) fn temp_download_path(
    download_path: &Path,
    checksum: &str,
    temp_suffix: &str,
) -> anyhow::Result<PathBuf> {
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(checksum)
        .context("iCloud sent an unreadable checksum for this file")?;
    if decoded.is_empty() {
        anyhow::bail!("iCloud sent an empty checksum for this file");
    }
    super::staging::staging_path(download_path, &decoded, temp_suffix)
}

/// Download options that control post-download behavior and verification.
#[derive(Debug, Clone, Copy)]
pub(in crate::download) struct DownloadOpts<'a> {
    /// The download folder the file is saved below. Every folder between it
    /// and the file must be a real folder, not a link, when the `.part`
    /// file is opened and again before it is published; the download folder
    /// itself may be a link. `None` checks only the file's own folder.
    pub root: Option<&'a Path>,
    /// API-reported file size. When set, verifies total bytes written match,
    /// catching truncation even when the CDN omits `Content-Length`.
    pub expected_size: Option<u64>,
}

/// Throttles that ride along with a download call without bloating the
/// direct argument list.
///
/// `bandwidth_limiter`, when set, caps throughput on the response body read.
#[derive(Debug, Default, Clone, Copy)]
pub(in crate::download) struct DownloadLimits<'a> {
    pub bandwidth_limiter: Option<&'a BandwidthLimiter>,
    pub shutdown_token: Option<&'a CancellationToken>,
}

/// How long to wait after `error` before attempt `attempt + 1` is retried.
///
/// A busy server that says how long to wait gets at least that wait. A
/// shorter one does not cut kei's own pause: every download would spend its
/// attempts within seconds and its copy would be marked failed.
pub(super) fn retry_delay(
    error: &DownloadError,
    config: &RetryConfig,
    attempt: u32,
) -> std::time::Duration {
    config
        .delay_for_retry(attempt)
        .max(error.retry_after().unwrap_or_default())
}

/// Download a file from URL into its verified `.part` staging file.
///
/// Resumes partial downloads via HTTP Range requests when a .part file
/// already exists. Falls back to a full download if the server ignores the
/// Range header. Retries with exponential backoff on transient failures.
/// The returned file stays at its staging path; the caller fingerprints and
/// publishes it.
pub(in crate::download) async fn download_file<C: DownloadClient>(
    client: &C,
    url: &str,
    download_path: &Path,
    checksum: &str,
    retry_config: &RetryConfig,
    temp_suffix: &str,
    opts: DownloadOpts<'_>,
    limits: DownloadLimits<'_>,
) -> Result<DownloadedFile, DownloadError> {
    let part_path =
        temp_download_path(download_path, checksum, temp_suffix).map_err(DownloadError::Other)?;

    // Keep cancellation at retry pauses, outside filesystem writes whose
    // completion must be observed before retaining or publishing the part.
    let total_attempts = retry_config.max_retries.saturating_add(1);
    let mut attempt = 0;
    let mut synced = 0;
    loop {
        let result = Box::pin(attempt_download(
            client,
            url,
            download_path,
            &part_path,
            opts.root,
            opts.expected_size,
            limits,
            &mut synced,
        ))
        .await;
        let error = match result {
            Ok(download) => return Ok(download),
            Err(error) => error,
        };
        crate::support::observe(
            "support_task_error_v1",
            crate::support::download_error_fields("download", &error),
        );
        if error.is_rate_limited() {
            crate::busy::refused();
        }
        if !error.is_retryable() {
            return Err(error);
        }
        if attempt + 1 >= total_attempts {
            return Err(error);
        }
        let delay = retry_delay(&error, retry_config, attempt);
        tracing::warn!(
            attempt = attempt + 1,
            total_attempts,
            retry_delay_secs = delay.as_secs(),
            error = %error,
            "Download failed; retrying"
        );
        if let Some(token) = limits.shutdown_token {
            tokio::select! {
                biased;
                () = token.cancelled() => {
                    // This only reports retained bytes; never follows a changed
                    // symlink or uses this pathname as publication evidence.
                    let bytes_written = fs::symlink_metadata(&part_path).await
                        .ok().filter(std::fs::Metadata::is_file)
                        .map_or(0, |meta| meta.len());
                    return Err(DownloadError::Interrupted {
                        path: download_path.display().to_string().into(), bytes_written,
                    });
                }
                () = tokio::time::sleep(delay) => {}
            }
        } else {
            tokio::time::sleep(delay).await;
        }
        attempt += 1;
    }
}

/// .part files older than this are considered stale (crashed runs) and
/// restarted. Tightened from the original 24h: a longer resume window
/// without server-side ETag/Last-Modified validation means bytes from a
/// pre-rotation version of the asset could end up appended to bytes from
/// a post-rotation version undetectably when the two happen to have the
/// same total size. 1h keeps resume useful for typical interrupt/retry
/// patterns (which complete within minutes) without the long exposure.
const STALE_PART_FILE_SECS: u64 = 3600;

/// How much a download may write before kei syncs its .part file. Unit tests
/// use a tiny value so their files stay small; `tests/kill_recovery.rs` runs
/// the real one.
const SYNC_EVERY: u64 = if cfg!(test) { 2 } else { 8 * 1024 * 1024 };

/// How much of the end of a .part file kei downloads again. After a power
/// cut or an unplugged drive a file can keep its length while the bytes that
/// had not reached the disk read as zeros, and iCloud gives no checksum to
/// find them. Everything before this was synced: at most [`SYNC_EVERY`] plus
/// one chunk was not.
const UNSYNCED_TAIL: u64 = 2 * SYNC_EVERY;

/// Single download attempt with resume support.
///
/// If a .part file already exists, sends a Range request to resume from the
/// last byte known to be on disk: [`UNSYNCED_TAIL`] before its end, or
/// `synced`, the length an earlier attempt of this download synced. Falls
/// back to a fresh download if the server doesn't support Range or returns
/// an unexpected status.
async fn attempt_download<C: DownloadClient>(
    client: &C,
    url: &str,
    download_path: &Path,
    part_path: &Path,
    root: Option<&Path>,
    expected_size: Option<u64>,
    limits: DownloadLimits<'_>,
    synced: &mut u64,
) -> Result<DownloadedFile, DownloadError> {
    let DownloadLimits {
        bandwidth_limiter,
        shutdown_token,
    } = limits;
    let path_str = download_path.display().to_string();

    let part_owned = part_path.to_path_buf();
    let root = root.map(Path::to_path_buf);
    let (confined, resume_file) = tokio::task::spawn_blocking(move || {
        // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
        // Rooted at the download folder, every folder below it is opened
        // without following links, here and again before publication.
        let confined = match &root {
            Some(root) => {
                ConfinedPath::open(root, &part_owned, ConfinedRoot::Trusted).map_err(|error| {
                    crate::fs_util::linked_folder_context(
                        error,
                        root,
                        &part_owned,
                        "create folders or save copies",
                    )
                })?
            }
            None => {
                let parent = part_owned.parent().unwrap_or_else(|| Path::new("."));
                ConfinedPath::open(parent, &part_owned, ConfinedRoot::Exact)?
            }
        };
        let file = confined.open_optional_writable()?;
        let identity = file.as_ref().map(file_identity).transpose()?;
        Ok::<_, std::io::Error>((confined, file.zip(identity)))
    })
    .await
    .map_err(|e| DownloadError::Other(e.into()))??;
    let resume_identity = resume_file.as_ref().map(|(_, identity)| *identity);
    let resume_file = resume_file.map(|(file, _)| tokio::fs::File::from_std(file));
    let mut retained_bytes = 0;
    let resume_offset = if let Some(file) = &resume_file {
        let meta = file.metadata().await?;
        // A file longer than the photo holds something kei did not write.
        if expected_size.is_none_or(|size| meta.len() <= size) {
            retained_bytes = meta
                .len()
                .saturating_sub(UNSYNCED_TAIL)
                .max((*synced).min(meta.len()));
        }
        let stale = match meta.modified() {
            Ok(mtime) => {
                mtime.elapsed().unwrap_or(std::time::Duration::ZERO)
                    > std::time::Duration::from_secs(STALE_PART_FILE_SECS)
            }
            Err(e) => {
                tracing::warn!(target: "kei::download::file",
                    path = %part_path.display(), error = %e,
                    "Could not tell how old the partial download is; downloading it again from the start");
                true
            }
        };
        if stale {
            tracing::warn!(target: "kei::download::file",
                path = %part_path.display(), size = meta.len(),
                "The partial download is more than an hour old; downloading it again from the start");
            0
        } else {
            retained_bytes
        }
    } else {
        0
    };

    let resume_from = if resume_offset > 0 {
        tracing::info!(target: "kei::download::file",
            path = %path_str,
            resume_offset,
            "Resuming a partial download"
        );
        Some(resume_offset)
    } else {
        None
    };

    let check_shutdown = || {
        if shutdown_token.is_some_and(CancellationToken::is_cancelled) {
            Err(DownloadError::Interrupted {
                path: path_str.clone().into(),
                bytes_written: retained_bytes,
            })
        } else {
            Ok(())
        }
    };
    check_shutdown()?;
    let fetch = |offset| {
        let path_str = &path_str;
        async move {
            let request = client.fetch(url, offset);
            let response = if let Some(token) = shutdown_token {
                tokio::select! {
                    biased;
                    () = token.cancelled() => {
                        return Err(DownloadError::Interrupted {
                            path: path_str.clone().into(),
                            bytes_written: retained_bytes,
                        });
                    }
                    response = request => response,
                }
            } else {
                request.await
            };
            response.map_err(|source| DownloadError::Http {
                source,
                path: path_str.clone().into(),
                status: 0,
                content_length: None,
                bytes_written: 0,
            })
        }
    };
    let mut response = fetch(resume_from).await?;
    check_shutdown()?;
    // A complete retained part can produce bytes=N- and 416 after interruption.
    // Retry once without Range, keeping the retained file until a successful
    // response is accepted. A second 416 remains an ordinary terminal error.
    let retry_without_range = response.status == 416 && resume_from.is_some();
    let resume_offset = if retry_without_range {
        response = fetch(None).await?;
        check_shutdown()?;
        0
    } else {
        resume_offset
    };

    let status = response.status;
    let is_success = (200..300).contains(&status);

    // 206 = resumed successfully, 200 = server ignored Range (start over)
    // `effective_offset` tracks the actual byte offset used for the content-length
    // check. When the server ignores Range and returns 200, we restart from zero
    // so effective_offset must be 0 (not the stale resume_offset).
    let (mut bytes_written, truncate, effective_offset) = match status {
        206 if resume_offset > 0 => (resume_offset, false, resume_offset),
        _ if is_success => {
            if resume_offset > 0 {
                tracing::info!(target: "kei::download::file",
                    status,
                    path = %path_str,
                    "iCloud could not resume the partial download; downloading it again from the start"
                );
            }
            (0u64, true, 0u64)
        }
        _ => {
            return Err(DownloadError::HttpStatus {
                status,
                path: path_str.into(),
                retry_after: response.retry_after,
            });
        }
    };

    // Reject error documents before writing. A rejected fresh response after
    // 416 supplies no replacement bytes, so keep the retained part for retry.
    // Other responses retain the existing cleanup policy for stale parts.
    if let Some(ct) = &response.content_type
        && let Some(reason) = rejecting_content_type_reason(ct)
    {
        if !retry_without_range {
            remove_part(&confined, resume_identity).await;
        }
        return Err(DownloadError::InvalidContent {
            path: path_str.into(),
            reason: format!("server returned {reason} content-type: {ct}").into(),
        });
    }

    let content_length = response.content_length;
    let content_range = response.content_range;

    if status == 206 && resume_offset > 0 {
        validate_resume_content_range(content_range.as_deref(), resume_offset, &path_str)?;
    }

    if status == 206
        && resume_offset > 0
        && let Err(error) =
            validate_resume_size(resume_offset, content_length, expected_size, &path_str)
    {
        remove_part(&confined, resume_identity).await;
        return Err(error);
    }

    // The offset and writes use the same no-follow regular-file handle.
    // Never reopen a resumed pathname after the request has been sent.
    let (confined, file) = if truncate {
        check_shutdown()?;
        drop(resume_file);
        remove_part(&confined, resume_identity).await;
        // Preserve fresh-download permissions and exclusive creation, in the
        // folder opened above: any existing leaf, including a symlink, is
        // refused and never opened.
        tokio::task::spawn_blocking(move || {
            let file = confined.create_new_regular()?;
            Ok::<_, std::io::Error>((confined, file))
        })
        .await
        .map_err(|e| DownloadError::Other(e.into()))?
        .map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => DownloadError::Other(anyhow::anyhow!(
                    "Could not create the temporary download file {}: another file appeared at that name",
                    part_path.display()
                )),
                _ => DownloadError::Other(anyhow::anyhow!(
                    "Could not create the temporary download file {}: {e}",
                    part_path.display()
                )),
            })?
    } else {
        let file = resume_file.ok_or_else(|| {
            DownloadError::Other(anyhow::anyhow!(
                "Resumed download lost its retained temporary file"
            ))
        })?;
        (confined, file.into_std().await)
    };
    let (confined, file) = tokio::task::spawn_blocking(move || {
        let mut file = file;
        confined.validate_identity(file_identity(&file)?)?;
        // The end of a resumed file is written over, never cut off. Another
        // kei, such as one with its own data folder, can be writing the same
        // bytes at its own place in this file, and a cut would leave a gap
        // before that place.
        std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(effective_offset))?;
        Ok::<_, std::io::Error>((confined, file))
    })
    .await
    .map_err(|e| DownloadError::Other(e.into()))??;
    *synced = effective_offset;
    let retained = Arc::new(RetainedDownload {
        path: confined,
        file,
    });
    let mut file = fs::File::from_std(retained.file.try_clone()?);

    let mut stream = response.stream;
    let stream_result: Result<(), DownloadError> = async {
        loop {
            let next_chunk = if let Some(token) = shutdown_token {
                tokio::select! {
                    () = token.cancelled() => {
                        return Err(DownloadError::Interrupted {
                            path: path_str.clone().into(),
                            bytes_written,
                        });
                    }
                    chunk = stream.next() => chunk,
                }
            } else {
                stream.next().await
            };

            let Some(chunk) = next_chunk else {
                break;
            };

            let chunk = chunk.map_err(|e| DownloadError::Http {
                source: e,
                path: path_str.clone().into(),
                status,
                content_length,
                bytes_written,
            })?;
            if let Some(limiter) = bandwidth_limiter {
                if let Some(token) = shutdown_token {
                    if !limiter.consume_or_cancel(chunk.len(), token).await {
                        return Err(DownloadError::Interrupted {
                            path: path_str.clone().into(),
                            bytes_written,
                        });
                    }
                } else {
                    limiter.consume(chunk.len()).await;
                }
            }
            file.write_all(&chunk).await?;
            bytes_written += chunk.len() as u64;
            crate::kill_point::reached("download-body-partly-written");
            // The next run trusts at most the photo's size less the tail, so
            // past that only the last sync matters.
            if bytes_written - *synced >= SYNC_EVERY
                && expected_size.is_none_or(|size| size > synced.saturating_add(UNSYNCED_TAIL))
            {
                file.sync_data().await?;
                *synced = bytes_written;
            }
        }
        Ok(())
    }
    .await;
    // Tokio buffers writes before its blocking filesystem work completes.
    // Settle that work on errors and interruption too, before retry can read
    // the retained length or the caller can retire temporary-file ownership.
    // A disk failure takes precedence over a retryable transport error.
    let settled: std::io::Result<()> = async {
        file.flush().await?;
        if stream_result
            .as_ref()
            .err()
            .is_none_or(DownloadError::is_retryable)
        {
            file.sync_data().await?;
            // The next attempt resumes from here.
            *synced = bytes_written;
        }
        Ok(())
    }
    .await;
    let stream_result = settled.map_err(DownloadError::from).and(stream_result);
    drop(file);
    let written_identity = file_identity(&retained.file).ok();
    if let Err(e) = stream_result {
        if !e.is_retryable() && !e.is_interrupted() {
            remove_part(&retained.path, written_identity).await;
        }
        return Err(e);
    }

    if shutdown_token.is_some_and(CancellationToken::is_cancelled) {
        return Err(DownloadError::Interrupted {
            path: path_str.into(),
            bytes_written,
        });
    }

    if let Err(error) = validate_download_lengths(
        bytes_written,
        effective_offset,
        content_length,
        expected_size,
        &path_str,
    ) {
        remove_part(&retained.path, written_identity).await;
        return Err(error);
    }

    // Inspect the retained inode, not a pathname that can change during HTTP IO.
    let check = Arc::clone(&retained);
    let download_owned = download_path.to_path_buf();
    let validation = tokio::task::spawn_blocking(move || {
        let mut file = check.path.validate_identity(file_identity(&check.file)?)?;
        validate_downloaded_file(&mut file, &download_owned)
    })
    .await
    .map_err(|e| DownloadError::Other(e.into()))?;
    if let Err(e) = validation {
        // A changed leaf is not ours to remove.
        if matches!(e, DownloadError::InvalidContent { .. }) {
            remove_part(&retained.path, written_identity).await;
        }
        return Err(e);
    }

    Ok(DownloadedFile {
        bytes_fetched: bytes_written - effective_offset,
        retained,
    })
}

/// Remove the `.part` file at `entry` while it is still the file `identity`
/// names, the one this attempt opened, through its open folder. Anything
/// else at the name is left alone. A failure is logged, not returned.
async fn remove_part(entry: &ConfinedPath, identity: Option<crate::fs_util::FileIdentity>) {
    let Some(identity) = identity else {
        return;
    };
    let path = entry.path().to_path_buf();
    let removed = match entry.try_clone() {
        Ok(entry) => crate::fs_util::run_blocking(move || entry.remove_regular(identity))
            .await
            .and_then(|removed| removed),
        Err(error) => Err(error),
    };
    if let Err(error) = removed
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(target: "kei::download::file",
            path = %path.display(),
            %error,
            "Could not remove a file kei no longer needs; it is safe to delete while kei is not running"
        );
    }
}

/// Retains the transferred inode across validation, metadata, and publication.
#[derive(Debug)]
struct RetainedDownload {
    path: ConfinedPath,
    file: std::fs::File,
}

#[derive(Debug)]
#[must_use = "retain the downloaded file until metadata and publication complete"]
pub(in crate::download) struct DownloadedFile {
    /// Bytes this attempt received from the server. A resumed download
    /// leaves out the bytes an earlier attempt kept in the staging file.
    pub(in crate::download) bytes_fetched: u64,
    retained: Arc<RetainedDownload>,
}

impl DownloadedFile {
    /// Remove a download that will not be published, while its path still
    /// names the file kei wrote. Any other file there is left alone.
    pub(in crate::download) async fn discard(self) {
        let retained = self.retained;
        remove_part(&retained.path, file_identity(&retained.file).ok()).await;
    }

    pub(in crate::download) async fn fingerprint(&self) -> anyhow::Result<ExistingFileFingerprint> {
        let retained = Arc::clone(&self.retained);
        tokio::task::spawn_blocking(move || {
            let mut file = retained
                .path
                .validate_identity(file_identity(&retained.file)?)?;
            let fingerprint =
                fingerprint_open_file_snapshot_blocking(&mut file, retained.path.path())?
                    .fingerprint;
            retained
                .path
                .validate_identity(file_identity(&retained.file)?)?;
            Ok(fingerprint)
        })
        .await?
    }

    pub(in crate::download) async fn set_times(
        &self,
        times: std::fs::FileTimes,
    ) -> anyhow::Result<()> {
        let retained = Arc::clone(&self.retained);
        tokio::task::spawn_blocking(move || {
            retained
                .path
                .validate_for_metadata(file_identity(&retained.file)?)?
                .set_times(times)?;
            Ok(())
        })
        .await?
    }

    pub(in crate::download) async fn publish(
        &mut self,
        final_path: &Path,
        publication: FinalPublication,
    ) -> anyhow::Result<super::publication::PublicationOutcome> {
        // ReplaceFileW opens its replacement without sharing data access.
        // Keep an attribute-only identity handle before releasing the reader or
        // writer, so Windows repair publication never has an unpinned interval.
        #[cfg(windows)]
        let expected_replacement =
            if let FinalPublication::ReplaceLocal { replacement, .. } = publication {
                let retained = Arc::clone(&self.retained);
                self.retained = tokio::task::spawn_blocking(move || {
                    let file = retained.path.pin_identity(file_identity(&retained.file)?)?;
                    let path = retained.path.sibling(retained.path.path())?;
                    Ok::<_, anyhow::Error>(Arc::new(RetainedDownload { path, file }))
                })
                .await??;
                Some(replacement)
            } else {
                None
            };
        #[cfg(not(windows))]
        let expected_replacement: Option<ExistingFileFingerprint> = None;

        let retained = Arc::clone(&self.retained);
        let destination = final_path.to_path_buf();
        let (final_confined, entries) = tokio::task::spawn_blocking(move || {
            retained
                .path
                .validate_identity(file_identity(&retained.file)?)?;
            let final_confined = retained.path.sibling(&destination)?;
            let entries = Entries {
                part: retained.path.try_clone()?,
                target: final_confined.try_clone()?,
            };
            Ok::<_, std::io::Error>((final_confined, entries))
        })
        .await??;
        let outcome = publish_part_to_final(entries, publication).await?;
        let retained = Arc::clone(&self.retained);
        self.retained = tokio::task::spawn_blocking(move || {
            let mut file = final_confined.open_regular()?;
            if file_identity(&file)? != file_identity(&retained.file)? {
                // An existing identical destination is a valid deduplicated publication.
                use std::io::Seek;
                let expected = if let Some(expected) = expected_replacement {
                    expected
                } else {
                    let mut original = retained.file.try_clone()?;
                    original.rewind()?;
                    fingerprint_open_file_snapshot_blocking(&mut original, retained.path.path())?
                        .fingerprint
                };
                let actual =
                    fingerprint_open_file_snapshot_blocking(&mut file, final_confined.path())?
                        .fingerprint;
                anyhow::ensure!(
                    actual == expected,
                    "The file changed right after kei saved it"
                );
            }
            final_confined.validate_identity(file_identity(&file)?)?;
            Ok::<_, anyhow::Error>(Arc::new(RetainedDownload {
                path: final_confined,
                file,
            }))
        })
        .await??;
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests;
