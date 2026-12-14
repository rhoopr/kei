#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use bytes::Bytes;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

use crate::download::core_io::{Fetch, FetchError, Fetched, Recorded, fetch, parse_sha256};
use crate::download::error::DownloadError;
use crate::download::limiter::BandwidthLimiter;
use crate::retry::RetryConfig;

use super::super::publication::FinalPathCollision;
use super::super::replacement::ConditionalPublishTargetChanged;
use super::super::test_support::ISSUE_507_JPEG_HEADER;
use super::{
    BoxError, DownloadClient, DownloadLimits, DownloadOpts, DownloadResponse, DownloadedFile,
    STALE_PART_FILE_SECS, attempt_download, download_file, temp_download_path,
};

/// Production's staging suffix (`PARTIAL_SUFFIX`).
const SUFFIX: &str = ".kei-tmp";
/// Capture time every case asks `fetch` to give the saved file.
const MODIFIED: i64 = 1_700_000_000;
/// A body the media check accepts under `.jpg`.
const JPEG: [u8; 8] = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn capture_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(MODIFIED.unsigned_abs())
}

fn modified_time(path: &Path) -> SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

/// One copy saved below a temporary download folder, with the inputs the
/// drain gives `core_io::fetch`.
struct FetchCase {
    _dir: TempDir,
    /// The download folder.
    root: PathBuf,
    path: PathBuf,
    url: String,
    /// iCloud's base64 checksum, which names the staging file.
    checksum: String,
    size: u64,
    retry: RetryConfig,
    cancel: CancellationToken,
    replace: Option<Recorded>,
    /// Every SHA-256 `before_replace` was called with.
    before_replace: Mutex<Vec<String>>,
}

impl FetchCase {
    /// `name` is relative to the download folder; folders in it are not
    /// created.
    fn new(name: &str, size: u64) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().to_path_buf();
        Self {
            path: root.join(name),
            root,
            _dir: dir,
            url: format!("http://stub/{name}"),
            checksum: base64::engine::general_purpose::STANDARD.encode([0x42u8; 32]),
            size,
            retry: RetryConfig {
                max_retries: 0,
                base_delay_secs: 0,
                max_delay_secs: 0,
            },
            cancel: CancellationToken::new(),
            replace: None,
            before_replace: Mutex::new(Vec::new()),
        }
    }

    fn with_retries(mut self, max_retries: u32) -> Self {
        self.retry.max_retries = max_retries;
        self
    }

    fn with_url(mut self, url: String) -> Self {
        self.url = url;
        self
    }

    /// Where the download is staged before publication.
    fn part(&self) -> PathBuf {
        temp_download_path(&self.path, &self.checksum, SUFFIX).unwrap()
    }

    fn seed_part(&self, bytes: &[u8]) {
        std::fs::write(self.part(), bytes).unwrap();
    }

    fn replaced_with(&self) -> Vec<String> {
        self.before_replace.lock().unwrap().clone()
    }

    async fn fetch(&self, client: &impl DownloadClient) -> Result<Fetched, FetchError> {
        self.fetch_limited(client, None).await
    }

    async fn fetch_limited(
        &self,
        client: &impl DownloadClient,
        bandwidth: Option<&BandwidthLimiter>,
    ) -> Result<Fetched, FetchError> {
        let before_replace = &self.before_replace;
        Box::pin(fetch(
            Fetch {
                client,
                url: &self.url,
                root: &self.root,
                path: &self.path,
                checksum: &self.checksum,
                size: self.size,
                temp_suffix: SUFFIX,
                retry: &self.retry,
                replace: self.replace,
                modified: MODIFIED,
                cancel: &self.cancel,
                bandwidth,
            },
            async move |sha256: &str| {
                before_replace.lock().unwrap().push(sha256.to_owned());
                Ok(())
            },
        ))
        .await
    }

    /// The retrying transfer `fetch` starts with, leaving its file staged.
    async fn download_file(
        &self,
        client: &impl DownloadClient,
        limits: DownloadLimits<'_>,
    ) -> Result<DownloadedFile, DownloadError> {
        download_file(
            client,
            &self.url,
            &self.path,
            &self.checksum,
            &self.retry,
            SUFFIX,
            DownloadOpts {
                root: Some(&self.root),
                expected_size: Some(self.size),
            },
            limits,
        )
        .await
    }

    /// One transfer attempt with the options `fetch` gives it.
    async fn attempt(
        &self,
        client: &impl DownloadClient,
        bandwidth: Option<&BandwidthLimiter>,
        cancel: Option<&CancellationToken>,
    ) -> Result<u64, DownloadError> {
        let part = self.part();
        Box::pin(attempt_download(
            client,
            &self.url,
            &self.path,
            &part,
            Some(&self.root),
            Some(self.size),
            bandwidth,
            cancel,
        ))
        .await
        .map(|downloaded| downloaded.bytes_fetched)
    }

    /// `fetch` saved exactly `body`, reported its hash and size, gave it the
    /// capture time and left no staging file.
    fn assert_published(&self, fetched: &Fetched, body: &[u8]) {
        self.assert_resumed(fetched, body, 0);
    }

    /// Like `assert_published` for a fetch that resumed `kept` bytes an
    /// earlier attempt left in the staging file: only the rest count as
    /// received.
    fn assert_resumed(&self, fetched: &Fetched, body: &[u8], kept: usize) {
        assert_eq!(std::fs::read(&self.path).unwrap(), body);
        assert_eq!(fetched.sha256, sha256_hex(body));
        assert_eq!(
            fetched.bytes,
            (body.len() - kept) as u64,
            "only bytes received in this fetch count"
        );
        assert_eq!(modified_time(&self.path), capture_time());
        assert!(!self.part().exists(), "the staging file was published");
    }

    fn assert_nothing_published(&self) {
        assert!(
            !self.path.exists(),
            "nothing may be published at {}",
            self.path.display()
        );
    }
}

/// The transfer error a failed `fetch` carries.
fn download_error(result: Result<Fetched, FetchError>) -> DownloadError {
    match result {
        Err(FetchError::Failed(error)) => error
            .downcast::<DownloadError>()
            .unwrap_or_else(|error| panic!("not a transfer error: {error:#}")),
        other => panic!("expected a failed transfer, got {other:?}"),
    }
}

/// A download that fails before any response does not put its URL, whose
/// path and query are tokens for one file, in the error text that is logged
/// and saved as the copy's last error.
#[tokio::test]
async fn download_request_errors_leave_the_url_out() {
    const CANARY: &str = "CANARY-c7d2";
    let url = format!("http://127.0.0.1:1/B/{CANARY}/IMG_0001.JPG?o={CANARY}");
    let Err(error) = DownloadClient::fetch(&reqwest::Client::new(), &url, None).await else {
        panic!("nothing listens on port 1");
    };
    let text = format!("{error} | {error:?}");
    assert!(!text.contains(CANARY), "{text}");
}

// --- Stub clients ---

/// Stub HTTP client for testing the download pipeline without a network.
/// Records the resume offset of every request.
struct StubDownloadClient {
    status: u16,
    content_length: Option<u64>,
    content_range: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
    requests: Mutex<Vec<Option<u64>>>,
}

impl StubDownloadClient {
    fn ok(body: &[u8]) -> Self {
        Self {
            status: 200,
            content_length: Some(body.len() as u64),
            content_range: None,
            content_type: None,
            body: body.to_vec(),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    fn with_content_length(mut self, content_length: Option<u64>) -> Self {
        self.content_length = content_length;
        self
    }

    fn with_content_type(mut self, ct: &str) -> Self {
        self.content_type = Some(ct.to_string());
        self
    }

    fn with_content_range(mut self, content_range: &str) -> Self {
        self.content_range = Some(content_range.to_string());
        self
    }

    fn requests(&self) -> Vec<Option<u64>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl DownloadClient for StubDownloadClient {
    async fn fetch(
        &self,
        _url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        self.requests.lock().unwrap().push(resume_from);
        let chunks: Vec<Result<Bytes, BoxError>> = vec![Ok(Bytes::from(self.body.clone()))];
        let content_range = self.content_range.clone().or_else(|| {
            resume_from.and_then(|start| {
                let end = start.checked_add(self.body.len() as u64)?.checked_sub(1)?;
                Some(format!("bytes {start}-{end}/*"))
            })
        });
        Ok(DownloadResponse {
            status: self.status,
            content_length: self.content_length,
            content_range,
            content_type: self.content_type.clone(),
            stream: Box::pin(futures_util::stream::iter(chunks)),
        })
    }
}

/// Hold the sole blocking worker after file setup, so Tokio's buffered
/// write cannot reach the filesystem before the stream fails or is cancelled.
struct BlockedWriteClient {
    release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    stream_exit: Arc<tokio::sync::Notify>,
    cancel: Option<CancellationToken>,
}

#[async_trait::async_trait]
impl DownloadClient for BlockedWriteClient {
    async fn fetch(
        &self,
        _url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        use futures_util::StreamExt;
        assert_eq!(resume_from, None);
        let release = self.release.lock().unwrap().take().unwrap();
        let first = futures_util::stream::once(async move {
            let (started, ready) = tokio::sync::oneshot::channel();
            tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                let _ = release.recv();
            });
            ready.await.unwrap();
            Ok(Bytes::from_static(&[0xff, 0xd8, 0xff, 0xe0]))
        });
        let stream_exit = Arc::clone(&self.stream_exit);
        let cancel = self.cancel.clone();
        let last = futures_util::stream::once(async move {
            stream_exit.notify_one();
            if let Some(token) = cancel {
                token.cancel();
                futures_util::future::pending::<Result<Bytes, BoxError>>().await
            } else {
                Err(std::io::Error::other("synthetic transport EOF").into())
            }
        });
        Ok(DownloadResponse {
            status: 200,
            content_length: Some(8),
            content_range: None,
            content_type: Some("image/jpeg".to_string()),
            stream: Box::pin(first.chain(last)),
        })
    }
}

fn assert_failed_transfer_waits_for_pending_write(cancel: bool) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (release, receiver) = std::sync::mpsc::channel();
        let token = CancellationToken::new();
        let client = BlockedWriteClient {
            release: Mutex::new(Some(receiver)),
            stream_exit: Arc::new(tokio::sync::Notify::new()),
            cancel: cancel.then(|| token.clone()),
        };
        let case = FetchCase::new("pending-write.jpg", 8);
        let download = case.attempt(&client, None, cancel.then_some(&token));
        tokio::pin!(download);
        let observation = async {
            let controller = async {
                tokio::select! {
                    result = &mut download => Some(result),
                    () = client.stream_exit.notified() => {
                        tokio::time::timeout(Duration::from_millis(100), &mut download)
                            .await
                            .ok()
                    }
                }
            };
            // No assertion or panic may strand the blocked worker.
            let observed = tokio::time::timeout(Duration::from_secs(5), controller).await;
            drop(release);
            let (returned_before_write, result) = match observed {
                Ok(Some(result)) => (true, result),
                Ok(None) => (false, download.await),
                Err(error) => panic!("fixture never reached stream exit: {error}"),
            };
            // Join queued filesystem work even for the unfixed negative control.
            tokio::task::spawn_blocking(|| {}).await.unwrap();
            assert!(
                !returned_before_write,
                "transfer returned before its pending filesystem write completed"
            );
            if cancel {
                assert!(matches!(
                    result,
                    Err(DownloadError::Interrupted {
                        bytes_written: 4,
                        ..
                    })
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(DownloadError::Http {
                        bytes_written: 4,
                        ..
                    })
                ));
            }
            assert_eq!(std::fs::read(case.part()).unwrap(), JPEG[..4]);
            // The next fetch, with a fresh token, resumes the settled prefix
            // and publishes it.
            let resumed = StubDownloadClient::ok(&JPEG[4..]).with_status(206);
            let fetched = case.fetch(&resumed).await.unwrap();
            assert_eq!(resumed.requests(), vec![Some(4)]);
            case.assert_resumed(&fetched, &JPEG, 4);
        };
        tokio::time::timeout(Duration::from_secs(5), observation)
            .await
            .expect("released write must settle within the fixture deadline");
    });
}

#[test]
fn transport_error_waits_for_pending_filesystem_write() {
    assert_failed_transfer_waits_for_pending_write(false);
}

#[test]
fn cancellation_waits_for_pending_filesystem_write() {
    assert_failed_transfer_waits_for_pending_write(true);
}

// --- Saved copies through `fetch` ---

#[tokio::test]
async fn attempt_download_happy_path_writes_and_renames() {
    let client = StubDownloadClient::ok(&JPEG);
    let case = FetchCase::new("happy.jpg", JPEG.len() as u64);

    let fetched = case.fetch(&client).await.unwrap();

    case.assert_published(&fetched, &JPEG);
    assert_eq!(client.requests(), vec![None]);
    assert!(
        case.replaced_with().is_empty(),
        "a new copy replaces nothing"
    );
}

/// `download_file` stops at the verified staging file; publishing it is
/// the caller's job.
#[tokio::test]
async fn download_file_leaves_the_verified_file_at_its_staging_path() {
    let client = StubDownloadClient::ok(&JPEG);
    let case = FetchCase::new("staged.jpg", JPEG.len() as u64);

    let downloaded = case
        .download_file(&client, DownloadLimits::default())
        .await
        .unwrap();

    assert_eq!(downloaded.bytes_fetched, JPEG.len() as u64);
    assert_eq!(std::fs::read(case.part()).unwrap(), JPEG);
    case.assert_nothing_published();
    drop(downloaded);
}

#[tokio::test]
async fn attempt_download_content_length_mismatch_removes_part() {
    // Server claims 100 bytes but body is only 8
    let client = StubDownloadClient::ok(&JPEG).with_content_length(Some(100));
    let case = FetchCase::new("cl_mismatch.jpg", JPEG.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::ContentLengthMismatch { .. }),
        "expected ContentLengthMismatch, got: {err}"
    );
    assert!(!case.part().exists(), ".part should be removed on mismatch");
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_expected_size_mismatch_removes_part() {
    // Body is 8 bytes but iCloud reported 1024
    let client = StubDownloadClient::ok(&JPEG).with_content_length(None);
    let case = FetchCase::new("size_mismatch.jpg", 1024);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::ContentLengthMismatch { .. }),
        "expected ContentLengthMismatch, got: {err}"
    );
    assert!(!case.part().exists(), ".part should be removed");
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_invalid_content_removes_part() {
    // HTML error page served as a .heic file
    let html = b"<!DOCTYPE html><html>Service Unavailable</html>";
    let client = StubDownloadClient::ok(html);
    let case = FetchCase::new("invalid_content.heic", html.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "expected InvalidContent, got: {err}"
    );
    assert!(
        !case.part().exists(),
        ".part should be removed on bad content"
    );
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_promotes_valid_jpeg_with_png_extension_issue_507() {
    let client = StubDownloadClient::ok(&ISSUE_507_JPEG_HEADER);
    let case = FetchCase::new("cachedImage.PNG", ISSUE_507_JPEG_HEADER.len() as u64);

    let fetched = case.fetch(&client).await.unwrap();

    case.assert_published(&fetched, &ISSUE_507_JPEG_HEADER);
}

#[tokio::test]
async fn attempt_download_rejects_same_size_unknown_media_body_under_known_extension() {
    let body = b"not media bytes";
    let client = StubDownloadClient::ok(body);
    let case = FetchCase::new("unknown_header.jpg", body.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "expected InvalidContent, got: {err}"
    );
    assert!(!case.part().exists(), ".part should be removed");
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_http_error_returns_http_status() {
    let client = StubDownloadClient::ok(b"").with_status(503);
    let case = FetchCase::new("http_err.jpg", 8);

    let err = case.attempt(&client, None, None).await.unwrap_err();

    assert!(
        matches!(err, DownloadError::HttpStatus { status: 503, .. }),
        "expected HttpStatus 503, got: {err}"
    );
}

#[tokio::test]
async fn attempt_download_resume_appends_to_existing_part() {
    let case = FetchCase::new("resume.jpg", 6);
    // A partial .part file: the first 2 bytes of the JPEG header.
    case.seed_part(&[0xFF, 0xD8]);
    // The stub answers 206 with the remaining bytes.
    let client = StubDownloadClient::ok(&[0xFF, 0xE0, 0x00, 0x10]).with_status(206);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(client.requests(), vec![Some(2)]);
    case.assert_resumed(&fetched, &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10], 2);
}

#[tokio::test]
async fn download_file_resume_wrong_content_range_keeps_existing_part_and_errors() {
    let case = FetchCase::new("bad_range.jpg", 8);
    case.seed_part(&JPEG[..4]);
    let client = StubDownloadClient::ok(&JPEG[4..])
        .with_status(206)
        .with_content_range("bytes 0-3/8");

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "expected InvalidContent for wrong Content-Range, got: {err}"
    );
    assert_eq!(
        std::fs::read(case.part()).unwrap(),
        JPEG[..4],
        "existing .part bytes must remain unchanged for a future safe retry"
    );
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_resume_rejects_version_rotation_via_content_length() {
    // If the .part carries K bytes from version A and the server's Range
    // response's Content-Length (+ resume_offset) totals a different size
    // than iCloud reported, the resume must be rejected to avoid producing
    // a Frankenfile of {A-prefix || B-suffix} bytes.
    // .part carries 100 bytes from version A (expected size 150)
    let case = FetchCase::new("rotation.jpg", 150);
    case.seed_part(&[0xAA; 100]);
    // Server returns 206 claiming the remaining 80 bytes of a 180-byte file
    // (version B rotation: total 180, not the expected 150).
    let client = StubDownloadClient::ok(&[0xBB; 80]).with_status(206);

    let err = download_error(case.fetch(&client).await);

    match err {
        DownloadError::ContentLengthMismatch {
            expected, received, ..
        } => {
            assert_eq!(expected, 150);
            assert_eq!(received, 180); // resume_offset + reported remaining
        }
        other => panic!("expected ContentLengthMismatch, got: {other:?}"),
    }
    // The stale .part must be removed so the next attempt starts clean.
    assert!(
        !case.part().exists(),
        ".part should be removed after rotation detection"
    );
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_resume_fallback_truncates_and_rewrites() {
    let case = FetchCase::new("resume_fallback.jpg", JPEG.len() as u64);
    case.seed_part(b"stale partial data");
    // Server ignores Range and returns 200 with the full body
    let client = StubDownloadClient::ok(&JPEG);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(client.requests(), vec![Some(18)]);
    // Server returned 200 (full body), so the stale .part was overwritten.
    case.assert_published(&fetched, &JPEG);
}

#[tokio::test]
async fn attempt_download_expected_size_matches_succeeds() {
    let body = [0xFF, 0xD8, 0xFF, 0xE0];
    let client = StubDownloadClient::ok(&body).with_content_length(None);
    let case = FetchCase::new("size_ok.jpg", body.len() as u64);

    let fetched = case.fetch(&client).await.unwrap();

    case.assert_published(&fetched, &body);
}

/// Verify that the retained length is forwarded to the client as the
/// resume offset.
#[tokio::test]
async fn attempt_download_passes_resume_offset_to_client() {
    let case = FetchCase::new("offset_pass.bin", 103);
    case.seed_part(&[0xAA; 100]);
    let client = StubDownloadClient::ok(&[0xBB, 0xCC, 0xDD]).with_status(206);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(
        client.requests(),
        vec![Some(100)],
        "client should receive the .part file size as resume offset"
    );
    let mut expected = vec![0xAA; 100];
    expected.extend([0xBB, 0xCC, 0xDD]);
    case.assert_resumed(&fetched, &expected, 100);
}

#[derive(Debug)]
struct InterruptingResumeClient {
    body: Vec<u8>,
    first_chunk_len: usize,
    calls: std::sync::atomic::AtomicUsize,
    resume_requests: Mutex<Vec<Option<u64>>>,
    release_first_chunk: Arc<tokio::sync::Notify>,
    first_chunk_delivered: Arc<tokio::sync::Notify>,
}

impl InterruptingResumeClient {
    fn new(body: Vec<u8>, first_chunk_len: usize) -> Self {
        Self {
            body,
            first_chunk_len,
            calls: std::sync::atomic::AtomicUsize::new(0),
            resume_requests: Mutex::new(Vec::new()),
            release_first_chunk: Arc::new(tokio::sync::Notify::new()),
            first_chunk_delivered: Arc::new(tokio::sync::Notify::new()),
        }
    }

    fn pending_after_first_chunk(&self) -> DownloadResponse {
        let first_chunk = self.body[..self.first_chunk_len].to_vec();
        let release_first_chunk = Arc::clone(&self.release_first_chunk);
        let first_chunk_delivered = Arc::clone(&self.first_chunk_delivered);
        let stream = futures_util::stream::unfold(Some(first_chunk), move |next| {
            let release_first_chunk = Arc::clone(&release_first_chunk);
            let first_chunk_delivered = Arc::clone(&first_chunk_delivered);
            async move {
                let Some(chunk) = next else {
                    std::future::pending().await
                };
                release_first_chunk.notified().await;
                first_chunk_delivered.notify_one();
                Some((Ok(Bytes::from(chunk)), None))
            }
        });
        DownloadResponse {
            status: 200,
            content_length: Some(self.body.len() as u64),
            content_range: None,
            content_type: Some("image/jpeg".to_string()),
            stream: Box::pin(stream),
        }
    }

    fn remaining_from(&self, resume_from: u64) -> DownloadResponse {
        let offset = usize::try_from(resume_from).expect("resume offset fits usize");
        let chunks: Vec<Result<Bytes, BoxError>> =
            vec![Ok(Bytes::from(self.body[offset..].to_vec()))];
        DownloadResponse {
            status: 206,
            content_length: Some((self.body.len() - offset) as u64),
            content_range: Some(format!(
                "bytes {resume_from}-{}/{}",
                self.body.len() - 1,
                self.body.len()
            )),
            content_type: Some("image/jpeg".to_string()),
            stream: Box::pin(futures_util::stream::iter(chunks)),
        }
    }

    fn resume_requests(&self) -> Vec<Option<u64>> {
        self.resume_requests.lock().unwrap().clone()
    }

    fn release_first_chunk(&self) {
        self.release_first_chunk.notify_one();
    }

    async fn wait_until_first_chunk_delivered(&self) {
        self.first_chunk_delivered.notified().await;
    }
}

#[async_trait::async_trait]
impl DownloadClient for InterruptingResumeClient {
    async fn fetch(
        &self,
        _url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        self.resume_requests.lock().unwrap().push(resume_from);
        let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(if call == 0 {
            self.pending_after_first_chunk()
        } else {
            self.remaining_from(resume_from.expect("second request must resume"))
        })
    }
}

#[tokio::test]
async fn download_file_interrupted_mid_body_keeps_part_and_resumes() {
    let mut body = vec![0xFF, 0xD8, 0xFF, 0xE0];
    body.extend((4..128u8).map(|n| n.wrapping_mul(3)));
    let first_chunk_len = 4;
    let client = InterruptingResumeClient::new(body.clone(), first_chunk_len);
    let mut case = FetchCase::new("interrupted.jpg", body.len() as u64);
    let part_path = case.part();

    let first_result = tokio::time::timeout(Duration::from_secs(5), async {
        let download = case.fetch(&client);
        let cancel_after_partial = async {
            client.release_first_chunk();
            client.wait_until_first_chunk_delivered().await;
            let mut partial_bytes_are_visible = false;
            for _ in 0..1000 {
                let part_len = tokio::fs::metadata(&part_path)
                    .await
                    .map(|meta| meta.len())
                    .unwrap_or(0);
                if part_len == first_chunk_len as u64 {
                    partial_bytes_are_visible = true;
                    break;
                }
                tokio::task::yield_now().await;
            }
            assert!(
                partial_bytes_are_visible,
                "test setup should wait until the first chunk reaches the .part file"
            );
            case.cancel.cancel();
        };
        let (result, ()) = tokio::join!(download, cancel_after_partial);
        result
    })
    .await
    .expect("interrupted download should not hang");

    assert!(
        matches!(first_result, Err(FetchError::Interrupted)),
        "mid-body shutdown must interrupt the download, got {first_result:?}"
    );
    case.assert_nothing_published();
    assert_eq!(
        std::fs::metadata(&part_path).unwrap().len(),
        4,
        "interrupted download must leave the resumable .part bytes"
    );

    // The next cycle has a fresh token.
    case.cancel = CancellationToken::new();
    let fetched = case
        .fetch(&client)
        .await
        .expect("second run should resume and publish");

    assert_eq!(
        client.resume_requests(),
        vec![None, Some(4)],
        "second request must use the partial-file offset"
    );
    case.assert_resumed(&fetched, &body, 4);
}

// --- Retry ---

/// Stub client that returns a configurable error status for the first N
/// calls, then succeeds with the given body. Tracks total call count and
/// notifies `failure_served` each time it answers with the error status.
struct RetryingStubClient {
    fail_count: u32,
    fail_status: u16,
    body: Vec<u8>,
    calls: std::sync::atomic::AtomicU32,
    failure_served: tokio::sync::Notify,
}

impl RetryingStubClient {
    fn new(fail_count: u32, fail_status: u16, body: Vec<u8>) -> Self {
        Self {
            fail_count,
            fail_status,
            body,
            calls: std::sync::atomic::AtomicU32::new(0),
            failure_served: tokio::sync::Notify::new(),
        }
    }

    fn call_count(&self) -> u32 {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl DownloadClient for RetryingStubClient {
    async fn fetch(
        &self,
        _url: &str,
        _resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n < self.fail_count {
            // Return the error status with an empty body
            let chunks: Vec<Result<Bytes, BoxError>> = vec![];
            self.failure_served.notify_one();
            Ok(DownloadResponse {
                status: self.fail_status,
                content_length: None,
                content_range: None,
                content_type: None,
                stream: Box::pin(futures_util::stream::iter(chunks)),
            })
        } else {
            let chunks: Vec<Result<Bytes, BoxError>> = vec![Ok(Bytes::from(self.body.clone()))];
            Ok(DownloadResponse {
                status: 200,
                content_length: Some(self.body.len() as u64),
                content_range: None,
                content_type: None,
                stream: Box::pin(futures_util::stream::iter(chunks)),
            })
        }
    }
}

/// Fetch through a RetryingStubClient, returning the result and call count
/// for assertion.
async fn run_retry_fetch(
    fail_count: u32,
    fail_status: u16,
    max_retries: u32,
) -> (Result<Fetched, FetchError>, u32, FetchCase) {
    let client = RetryingStubClient::new(fail_count, fail_status, JPEG.to_vec());
    let case = FetchCase::new("photo.jpg", JPEG.len() as u64).with_retries(max_retries);
    let result = case.fetch(&client).await;
    (result, client.call_count(), case)
}

#[tokio::test]
async fn download_file_retries_on_429_then_succeeds() {
    let (result, calls, case) = run_retry_fetch(2, 429, 3).await;
    case.assert_published(&result.unwrap(), &JPEG);
    assert_eq!(calls, 3, "should have retried twice then succeeded");
}

#[tokio::test]
async fn download_file_retries_on_503_then_succeeds() {
    let (result, calls, case) = run_retry_fetch(1, 503, 3).await;
    case.assert_published(&result.unwrap(), &JPEG);
    assert_eq!(calls, 2, "should have retried once then succeeded");
}

#[tokio::test]
async fn download_file_aborts_on_non_retryable_status() {
    let (result, calls, case) = run_retry_fetch(1, 400, 3).await;
    let err = download_error(result);
    assert_eq!(calls, 1, "should abort immediately on 400");
    assert!(
        matches!(err, DownloadError::HttpStatus { status: 400, .. }),
        "expected HttpStatus 400, got: {err:?}"
    );
    case.assert_nothing_published();
}

/// A signed URL that expired is refused; `fetch` reports it as expired so
/// the drain looks up a fresh one instead of retrying the same URL.
#[tokio::test]
async fn download_file_aborts_on_expired_url_410_for_cleanup_refresh() {
    for status in [410, 401, 403, 404] {
        let (result, calls, case) = run_retry_fetch(1, status, 3).await;
        assert!(
            matches!(result, Err(FetchError::Expired)),
            "HTTP {status} must report an expired URL, got {result:?}"
        );
        assert_eq!(
            calls, 1,
            "HTTP {status}: retrying a refused URL is pointless"
        );
        case.assert_nothing_published();
    }
}

#[tokio::test]
async fn download_file_exhausts_retries_on_persistent_429() {
    let (result, calls, case) = run_retry_fetch(10, 429, 2).await;
    let err = download_error(result);
    // 1 initial + 2 retries = 3 total attempts
    assert_eq!(calls, 3, "should exhaust all retry attempts");
    assert!(
        matches!(err, DownloadError::HttpStatus { status: 429, .. }),
        "expected HttpStatus 429, got: {err:?}"
    );
    case.assert_nothing_published();
}

// --- Content-type validation tests ---

#[tokio::test]
async fn attempt_download_rejects_text_html_content_type() {
    let html = b"<!DOCTYPE html><html>Error</html>";
    let client = StubDownloadClient::ok(html).with_content_type("text/html; charset=utf-8");
    let case = FetchCase::new("ct_html.heic", html.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "expected InvalidContent, got: {err}"
    );
    assert!(
        err.is_retryable(),
        "content-type rejection should be retryable"
    );
    assert!(
        err.to_string().contains("content-type"),
        "error message should mention content-type"
    );
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_rejects_application_json_content_type() {
    let body = br#"{"error":"Forbidden"}"#;
    let client = StubDownloadClient::ok(body).with_content_type("application/json");
    let case = FetchCase::new("ct_json.jpg", body.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "expected InvalidContent, got: {err}"
    );
    assert!(
        err.to_string().contains("JSON content-type"),
        "error message should identify JSON content-type, got: {err}"
    );
    assert!(
        !case.part().exists(),
        ".part should be deleted after JSON content-type rejection"
    );
    case.assert_nothing_published();
}

#[tokio::test]
async fn attempt_download_accepts_image_jpeg_content_type() {
    let body = [0xFF, 0xD8, 0xFF, 0xE0];
    let client = StubDownloadClient::ok(&body).with_content_type("image/jpeg");
    let case = FetchCase::new("ct_jpeg.jpg", body.len() as u64);

    let fetched = case.fetch(&client).await.unwrap();

    case.assert_published(&fetched, &body);
}

#[tokio::test]
async fn attempt_download_accepts_octet_stream_content_type() {
    let body = [0xFF, 0xD8, 0xFF, 0xE0];
    let client = StubDownloadClient::ok(&body).with_content_type("application/octet-stream");
    let case = FetchCase::new("ct_octet.jpg", body.len() as u64);

    let fetched = case.fetch(&client).await.unwrap();

    case.assert_published(&fetched, &body);
}

#[tokio::test]
async fn attempt_download_rejects_text_html_case_insensitive() {
    let html = b"<html>error</html>";
    let client = StubDownloadClient::ok(html).with_content_type("Text/HTML");
    let case = FetchCase::new("ct_html_upper.jpg", html.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(matches!(err, DownloadError::InvalidContent { .. }));
    case.assert_nothing_published();
}

// --- wiremock integration tests ---

/// Test the real reqwest::Client DownloadClient impl against a mock HTTP server.
mod wiremock_tests {
    use super::{BandwidthLimiter, DownloadError, FetchCase, download_error};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A copy of `name` served by `server`.
    fn served(server: &MockServer, name: &str, size: u64) -> FetchCase {
        FetchCase::new(name, size).with_url(format!("{}/{name}", server.uri()))
    }

    #[tokio::test]
    async fn real_client_rejects_html_content_type() {
        let server = crate::start_wiremock_or_skip!();
        let body = "<!DOCTYPE html><html>Rate Limited</html>";

        Mock::given(method("GET"))
            .and(path("/error-page.heic"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(body)
                    .insert_header("content-type", "text/html; charset=utf-8"),
            )
            .mount(&server)
            .await;

        let case = served(&server, "error-page.heic", body.len() as u64);
        let err = download_error(case.fetch(&reqwest::Client::new()).await);
        assert!(
            matches!(err, DownloadError::InvalidContent { .. }),
            "expected InvalidContent for HTML content-type, got {err:?}"
        );
        case.assert_nothing_published();
    }

    #[tokio::test]
    async fn real_client_resume_with_range_header() {
        let server = crate::start_wiremock_or_skip!();
        let full_body = super::JPEG;

        Mock::given(method("GET"))
            .and(path("/resume.jpg"))
            .and(header("Range", "bytes=4-"))
            .respond_with(
                ResponseTemplate::new(206)
                    .set_body_bytes(full_body[4..].to_vec())
                    .insert_header("content-length", "4")
                    .insert_header("content-range", "bytes 4-7/8"),
            )
            .expect(1)
            .mount(&server)
            .await;

        let case = served(&server, "resume.jpg", full_body.len() as u64);
        case.seed_part(&full_body[..4]);

        let fetched = case.fetch(&reqwest::Client::new()).await.unwrap();

        case.assert_resumed(&fetched, &full_body, 4);
    }

    /// A complete HTTP body shorter than the expected media must fail the
    /// size check, remove its partial file, and never publish the final path.
    #[tokio::test]
    async fn truncated_response_does_not_promote_to_final_path() {
        assert_short_http_response(false).await;
    }

    /// An incomplete HTTP body is a retryable transport failure. Keep only
    /// resumable partial bytes, never a final file, without waiting for timeout.
    #[tokio::test]
    async fn truncated_transport_preserves_partial_without_publication() {
        assert_short_http_response(true).await;
    }

    async fn assert_short_http_response(declare_full_length: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Hyper/wiremock may keep a mismatched Content-Length response alive.
        // Serve raw HTTP so EOF is deterministic in both debug and release.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let body = [0xFF, 0xD8, 0xFF, 0xE0];
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
                assert!(request.len() < 4096, "unexpectedly large fixture request");
            }
            assert!(request.starts_with(b"GET /truncated.jpg HTTP/1.1\r\n"));
            let length = if declare_full_length {
                "Content-Length: 8\r\n"
            } else {
                ""
            };
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\n{length}Connection: close\r\n\r\n"
            )
            .into_bytes();
            response.extend_from_slice(&body);
            socket.write_all(&response).await.unwrap();
            socket.shutdown().await.unwrap();
            // Dropping the socket closes it, rather than relying on a client
            // timeout or on a mock server's connection lifetime.
        };

        let case =
            FetchCase::new("truncated.jpg", 8).with_url(format!("http://{address}/truncated.jpg"));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(case.fetch(&client), serve)
        })
        .await
        .expect("closed short response must finish within the fixture deadline");

        let err = download_error(result);
        assert!(
            !case.path.exists(),
            "final path must NOT exist on truncation; got file with size {:?}",
            std::fs::metadata(&case.path).ok().map(|m| m.len())
        );
        let entries: Vec<_> = std::fs::read_dir(&case.root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        if declare_full_length {
            assert!(
                matches!(
                    err,
                    DownloadError::Http {
                        content_length: Some(8),
                        bytes_written: 4,
                        ..
                    }
                ),
                "expected truncated transport after four bytes, got: {err:?}"
            );
            assert!(err.is_retryable(), "transport EOF must remain resumable");
            assert_eq!(entries, vec![case.part()]);
            assert_eq!(std::fs::read(case.part()).unwrap(), body);
        } else {
            assert!(
                matches!(err, DownloadError::ContentLengthMismatch { .. }),
                "expected completed-body size mismatch, got: {err:?}"
            );
            assert!(
                entries.is_empty(),
                "no partial or other files may remain after size mismatch; got {entries:?}"
            );
        }
    }

    /// When the destination's folder is removed between its creation and
    /// the per-asset write, the download MUST surface an error (not silently
    /// succeed, not panic, not create the folder again). Symptom in the wild
    /// looks like "0 photos synced, 0 errors" because the producer thinks
    /// everything is fine. Pin the error so a future refactor that ignored
    /// ENOENT on the part-open path tells us.
    #[tokio::test]
    async fn download_to_missing_parent_dir_surfaces_error() {
        let server = crate::start_wiremock_or_skip!();
        let body = vec![0xFF, 0xD8, 0xFF, 0xE0, 0xAA, 0xBB, 0xCC, 0xDD];

        Mock::given(method("GET"))
            .and(path("/Trip/orphan.jpg"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(body.clone())
                    .insert_header("content-type", "image/jpeg"),
            )
            .expect(0)
            .mount(&server)
            .await;

        // Create the folder, then remove it before fetching. This mirrors
        // the "folder removed between creation and write" race.
        let case = served(&server, "Trip/orphan.jpg", body.len() as u64);
        let folder = case.root.join("Trip");
        std::fs::create_dir(&folder).unwrap();
        std::fs::remove_dir(&folder).unwrap();

        let result = case.fetch(&reqwest::Client::new()).await;

        let err = download_error(result);
        // The error must have a message (so the surfacing log is
        // actionable) — this is the kei "no silent failures" invariant
        // applied to the per-asset write level.
        assert!(
            !err.to_string().is_empty(),
            "error must have a non-empty message; got {err:?}"
        );
        // Nothing was created at the (still-missing) path or folder.
        case.assert_nothing_published();
        assert!(!folder.exists(), "the removed folder must not come back");
    }

    /// A pre-existing temp file from a prior interrupted run
    /// must NOT corrupt the next download. Specifically: when the
    /// server answers the resume request with a full body (status 200),
    /// the temp file must be replaced — no concatenation of
    /// stale prefix bytes onto fresh bytes (the "frankenfile" failure
    /// mode that passes the size check but fails image decode).
    ///
    /// We verify by writing 100 bytes of garbage to the .part path
    /// up front, then driving a 200-byte download from a wiremock
    /// server. The final file must be byte-identical to the 200-byte
    /// payload, NOT 300 bytes (100 garbage + 200 payload), NOT a
    /// mixed 200-byte file with stale prefix.
    #[tokio::test]
    async fn pre_existing_part_file_replaced_atomically_on_fresh_download() {
        let server = crate::start_wiremock_or_skip!();

        // 200-byte payload starting with JPEG SOI/JFIF signature so
        // content-type sniffing accepts it. The remaining bytes are
        // a stable repeating pattern so we can check byte-equality.
        let mut payload: Vec<u8> = vec![0xFF, 0xD8, 0xFF, 0xE0];
        payload.extend((4..200u16).map(|i| (i & 0xff) as u8));
        assert_eq!(payload.len(), 200);

        Mock::given(method("GET"))
            .and(path("/replace.jpg"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_bytes(payload.clone())
                    .insert_header("content-type", "image/jpeg"),
            )
            .expect(1)
            .mount(&server)
            .await;

        let case = served(&server, "replace.jpg", payload.len() as u64);
        // Pre-populate the .part path with garbage from a prior run.
        let stale_garbage = vec![0xCC; 100];
        case.seed_part(&stale_garbage);

        let fetched = case
            .fetch(&reqwest::Client::new())
            .await
            .expect("download should succeed when .part is freshly truncated");

        // Final file must equal the payload exactly. NOT 300 bytes,
        // NOT prefixed-with-garbage, NOT empty; and the .part is gone.
        case.assert_published(&fetched, &payload);
    }

    /// End-to-end throttle test: pull a fixed payload through `fetch` with a
    /// real HTTP server and assert wall-clock elapsed time at least
    /// approaches what the cap predicts.
    #[tokio::test]
    async fn bandwidth_limiter_throttles_download() {
        use std::time::Instant;

        // 64 KiB at 64 KiB/s -> expect ~1s. Lenient lower bound
        // (>= expected * 0.6) so CI jitter doesn't flake; overshoot is
        // fine because it only means the limiter is stricter than required.
        let body_size = 64 * 1024usize;
        let body = vec![0xAAu8; body_size];
        let limit = 64 * 1024u64;
        let expected_secs = body_size as f64 / limit as f64;

        let server = crate::start_wiremock_or_skip!();
        Mock::given(method("GET"))
            .and(path("/throttle.bin"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;

        let case = served(&server, "throttle.bin", body_size as u64);
        let limiter = BandwidthLimiter::new(limit);

        let start = Instant::now();
        let fetched = case
            .fetch_limited(&reqwest::Client::new(), Some(&limiter))
            .await
            .expect("throttled download succeeds");
        let elapsed = start.elapsed().as_secs_f64();

        assert!(
            elapsed >= expected_secs * 0.6,
            "elapsed {elapsed:.2}s under {limit} B/s cap for {body_size} B \
             should be close to expected {expected_secs:.2}s",
        );
        case.assert_published(&fetched, &body);
    }
}

// ── Gap: text/html content-type rejection before writing to disk ──

#[tokio::test]
async fn attempt_download_html_content_type_rejected_before_write() {
    // CDN returns HTTP 200 with content-type text/html (rate-limit page).
    // Should be rejected BEFORE writing to the .part file.
    let body = b"<html>Rate Limited</html>";
    let client = StubDownloadClient::ok(body).with_content_type("text/html; charset=utf-8");
    let case = FetchCase::new("html_ct.heic", body.len() as u64);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "text/html content-type should be rejected, got: {err}"
    );
    assert!(err.is_retryable(), "HTML error page should be retryable");
    assert!(
        !case.part().exists(),
        ".part should be deleted after HTML rejection"
    );
    case.assert_nothing_published();
}

// ── Gap: empty body (zero-byte download) rejected ────────────────

#[tokio::test]
async fn attempt_download_zero_byte_body_rejected() {
    let client = StubDownloadClient::ok(&[]);
    let case = FetchCase::new("zero_body.jpg", 0);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(err, DownloadError::InvalidContent { .. }),
        "zero-byte download should be rejected, got: {err}"
    );
    case.assert_nothing_published();
}

// ── Gap: stale .part file (>1h) triggers restart from zero ──────

#[tokio::test]
async fn attempt_download_stale_part_file_restarted() {
    let full_body = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
    let case = FetchCase::new("stale_part.jpg", full_body.len() as u64);

    // Create a stale .part file and backdate its mtime past the limit
    case.seed_part(b"stale partial data from yesterday");
    let old_mtime = SystemTime::now() - Duration::from_secs(STALE_PART_FILE_SECS + 3600);
    let times = std::fs::FileTimes::new()
        .set_modified(old_mtime)
        .set_accessed(old_mtime);
    std::fs::File::options()
        .write(true)
        .open(case.part())
        .unwrap()
        .set_times(times)
        .unwrap();

    let client = StubDownloadClient::ok(&full_body);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(
        client.requests(),
        vec![None],
        "a stale .part must not be resumed"
    );
    // The stale data is replaced with the fresh download
    case.assert_published(&fetched, &full_body);
}

// ── Gap: expected_size check catches truncation with Content-Length ──

#[tokio::test]
async fn attempt_download_expected_size_catches_truncation() {
    // Server sends 8 bytes with matching Content-Length, but iCloud reported
    // the file as 1024 bytes. The expected-size check should catch this.
    let client = StubDownloadClient::ok(&JPEG); // CL = 8 bytes
    let case = FetchCase::new("api_size.jpg", 1024);

    let err = download_error(case.fetch(&client).await);

    assert!(
        matches!(
            err,
            DownloadError::ContentLengthMismatch {
                expected: 1024,
                received: 8,
                ..
            }
        ),
        "expected_size mismatch should produce ContentLengthMismatch, got: {err}"
    );
    assert!(
        !case.part().exists(),
        ".part should be removed on size mismatch"
    );
    case.assert_nothing_published();
}

// ── Gap: two concurrent writers cannot both succeed ──────────────

/// Stub that blocks inside `fetch()` on a barrier so two concurrent
/// downloads reach the create_new section close enough in time for the
/// race to manifest if exclusivity is broken.
struct GatedStubDownloadClient {
    body: Vec<u8>,
    barrier: Arc<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl DownloadClient for GatedStubDownloadClient {
    async fn fetch(
        &self,
        _url: &str,
        _resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        self.barrier.wait().await;
        let chunks: Vec<Result<Bytes, BoxError>> = vec![Ok(Bytes::from(self.body.clone()))];
        Ok(DownloadResponse {
            status: 200,
            content_length: Some(self.body.len() as u64),
            content_range: None,
            content_type: None,
            stream: Box::pin(futures_util::stream::iter(chunks)),
        })
    }
}

/// Concurrent fetches of one copy race on the same .part path and must
/// never produce a file whose bytes are interleaved from both writers.
/// Whether zero or one writer reports Ok depends on the interleaving:
/// unlink + create_new is racy, so a failure on both sides is a legitimate
/// outcome the caller must be prepared for. The non-negotiables are that
/// two different bodies are never both reported saved, a reported save left
/// exactly its body, and a file at the final path matches exactly one
/// writer's body.
#[tokio::test]
async fn attempt_download_concurrent_writers_never_corrupt_final_file() {
    let jpeg_body = |fill: u8| {
        let mut body = vec![fill; 256];
        body[..4].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        body
    };
    for iteration in 0..20 {
        let case = FetchCase::new("photo.jpg", 256);
        let body_a = jpeg_body(0xAA);
        let body_b = jpeg_body(0xBB);
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let client_a = GatedStubDownloadClient {
            body: body_a.clone(),
            barrier: Arc::clone(&barrier),
        };
        let client_b = GatedStubDownloadClient {
            body: body_b.clone(),
            barrier: Arc::clone(&barrier),
        };

        let (a, b) = tokio::join!(case.fetch(&client_a), case.fetch(&client_b));

        let saved: Vec<_> = [(&a, &body_a), (&b, &body_b)]
            .into_iter()
            .filter_map(|(result, body)| result.as_ref().ok().map(|fetched| (fetched, body)))
            .collect();
        assert!(
            saved.len() <= 1,
            "iteration {iteration}: two different bodies cannot both be saved; a={a:?} b={b:?}"
        );
        match std::fs::read(&case.path) {
            Ok(final_bytes) => {
                assert!(
                    final_bytes == body_a || final_bytes == body_b,
                    "iteration {iteration}: final file must match exactly one writer's body \
                     (no interleaving); got {} bytes, first: {:?}. a={a:?} b={b:?}",
                    final_bytes.len(),
                    &final_bytes[..final_bytes.len().min(8)],
                );
                if let Some((fetched, body)) = saved.first() {
                    assert_eq!(&&final_bytes, body, "iteration {iteration}");
                    assert_eq!(fetched.sha256, sha256_hex(body), "iteration {iteration}");
                }
            }
            Err(error) => assert!(
                saved.is_empty(),
                "iteration {iteration}: a reported save left no file ({error}); a={a:?} b={b:?}"
            ),
        }
    }
}

// ── Gap: HTTP 4xx error (not 401/403) is not retryable ──────────

#[tokio::test]
async fn attempt_download_http_404_not_retryable() {
    let client = StubDownloadClient::ok(b"Not Found").with_status(404);
    let case = FetchCase::new("not_found.jpg", 8);

    let err = case.attempt(&client, None, None).await.unwrap_err();

    assert!(
        matches!(err, DownloadError::HttpStatus { status: 404, .. }),
        "expected HttpStatus 404, got: {err}"
    );
    assert!(!err.is_retryable(), "404 should not be retryable");
}

#[cfg(unix)]
#[tokio::test]
async fn resume_leaf_swap_during_body_never_redirects_writes_or_publishes() {
    struct SwappingClient {
        part: PathBuf,
        sentinel: PathBuf,
        symlink: bool,
    }
    #[async_trait::async_trait]
    impl DownloadClient for SwappingClient {
        async fn fetch(&self, _: &str, resume: Option<u64>) -> Result<DownloadResponse, BoxError> {
            assert_eq!(resume, Some(2));
            let part = self.part.clone();
            let sentinel = self.sentinel.clone();
            let symlink = self.symlink;
            Ok(DownloadResponse {
                status: 206,
                content_length: Some(6),
                content_range: Some("bytes 2-7/8".to_string()),
                content_type: Some("image/jpeg".to_string()),
                stream: Box::pin(futures_util::stream::once(async move {
                    // Executed after the writer is selected, just before its first write.
                    std::fs::rename(&part, part.with_extension("retained")).unwrap();
                    if symlink {
                        std::os::unix::fs::symlink(&sentinel, &part).unwrap();
                    } else {
                        std::fs::write(&part, b"foreign regular file").unwrap();
                    }
                    Ok(Bytes::from_static(&[0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46]))
                })),
            })
        }
    }
    for symlink in [true, false] {
        let case = FetchCase::new("swapped_resume.jpg", 8);
        let part = case.part();
        let external = TempDir::new().unwrap();
        let sentinel = external.path().join("sentinel");
        std::fs::write(&sentinel, b"external sentinel").unwrap();
        case.seed_part(&[0xFF, 0xD8]);
        let client = SwappingClient {
            part: part.clone(),
            sentinel: sentinel.clone(),
            symlink,
        };
        let error = download_error(case.fetch(&client).await);
        assert!(matches!(error, DownloadError::Disk(_)), "{error}");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"external sentinel");
        case.assert_nothing_published();
        assert_eq!(
            std::fs::read(part.with_extension("retained")).unwrap(),
            JPEG
        );
        if !symlink {
            assert_eq!(std::fs::read(&part).unwrap(), b"foreign regular file");
        }
    }
}

// Regression coverage for interrupted retries and retained complete parts.
struct EofRangeClient {
    body: Vec<u8>,
    fresh_status: u16,
    fresh_content_type: &'static str,
    requests: Mutex<Vec<Option<u64>>>,
}

#[async_trait::async_trait]
impl DownloadClient for EofRangeClient {
    async fn fetch(
        &self,
        _url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        self.requests.lock().unwrap().push(resume_from);
        let (status, body) = if resume_from.is_some() {
            (416, Vec::new())
        } else {
            (self.fresh_status, self.body.clone())
        };
        Ok(DownloadResponse {
            status,
            content_length: Some(body.len() as u64),
            content_range: None,
            content_type: Some(self.fresh_content_type.to_string()),
            stream: Box::pin(futures_util::stream::iter(vec![Ok(Bytes::from(body))])),
        })
    }
}

#[tokio::test]
async fn tactical_complete_part_416_recovers_with_full_download() {
    let body = include_bytes!("../../../../tests/data/media/pattern.jpg").to_vec();
    let client = EofRangeClient {
        fresh_status: 200,
        fresh_content_type: "image/jpeg",
        body: body.clone(),
        requests: Mutex::new(Vec::new()),
    };
    let case = FetchCase::new("complete.jpg", body.len() as u64).with_retries(2);
    case.seed_part(&body);

    let fetched = case
        .fetch(&client)
        .await
        .expect("416 at EOF must recover in a bounded first invocation");

    assert_eq!(
        *client.requests.lock().unwrap(),
        vec![Some(body.len() as u64), None]
    );
    case.assert_published(&fetched, &body);
}

#[tokio::test(start_paused = true)]
async fn tactical_cancel_during_503_backoff_is_prompt_and_preserves_part() {
    let client = RetryingStubClient::new(1, 503, JPEG.to_vec());
    let mut case = FetchCase::new("backoff.jpg", JPEG.len() as u64);
    case.retry = RetryConfig {
        max_retries: 1,
        base_delay_secs: 60,
        max_delay_secs: 60,
    };
    case.seed_part(&JPEG[..4]);
    let token = CancellationToken::new();
    let download = case.download_file(
        &client,
        DownloadLimits {
            shutdown_token: Some(&token),
            bandwidth_limiter: None,
        },
    );
    tokio::pin!(download);
    let controller = async {
        // The stub answered 503; nothing else yields before the retry
        // starts waiting out its backoff.
        client.failure_served.notified().await;
        token.cancel();
    };
    let observation = async {
        // Time is paused. This timeout is virtual and far below the 60+ second backoff.
        tokio::time::timeout(Duration::from_millis(250), &mut download).await
    };
    let (prompt, ()) = tokio::join!(observation, controller);
    let was_prompt = prompt.is_ok();
    let result = match prompt {
        Ok(result) => result,
        Err(_) => download.await,
    };
    assert!(was_prompt, "shutdown must interrupt retry backoff promptly");
    assert_eq!(
        client.call_count(),
        1,
        "cancelled retry must not fetch again"
    );
    assert!(
        matches!(
            result,
            Err(DownloadError::Interrupted {
                bytes_written: 4,
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(std::fs::read(case.part()).unwrap(), JPEG[..4]);
    case.assert_nothing_published();
}

struct ThrottledChunkClient {
    delivered: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl DownloadClient for ThrottledChunkClient {
    async fn fetch(
        &self,
        _url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        assert_eq!(resume_from, Some(4));
        let delivered = Arc::clone(&self.delivered);
        Ok(DownloadResponse {
            status: 206,
            content_length: Some(124),
            content_range: Some("bytes 4-127/128".to_string()),
            content_type: Some("image/jpeg".to_string()),
            stream: Box::pin(futures_util::stream::once(async move {
                delivered.notify_one();
                Ok(Bytes::from(vec![0; 124]))
            })),
        })
    }
}

#[tokio::test]
async fn tactical_cancel_during_bandwidth_wait_is_prompt_and_preserves_part() {
    let client = ThrottledChunkClient {
        delivered: Arc::new(tokio::sync::Notify::new()),
    };
    let case = FetchCase::new("bandwidth.jpg", 128);
    let initial = [0xff, 0xd8, 0xff, 0xe0];
    case.seed_part(&initial);
    let limiter = BandwidthLimiter::new(1);
    let token = CancellationToken::new();
    let download = case.attempt(&client, Some(&limiter), Some(&token));
    tokio::pin!(download);
    let cancel = async {
        // Notification comes from polling the ready stream chunk. The same poll
        // then enters consume(), before this controller can run.
        client.delivered.notified().await;
        token.cancel();
    };
    let observe = async { tokio::time::timeout(Duration::from_secs(1), &mut download).await };
    let (result, ()) = tokio::join!(observe, cancel);
    assert_eq!(std::fs::read(case.part()).unwrap(), initial);
    assert!(
        matches!(
            result,
            Ok(Err(DownloadError::Interrupted {
                bytes_written: 4,
                ..
            }))
        ),
        "cancellation must interrupt the 124-second bandwidth wait promptly: {result:?}"
    );
}

#[tokio::test]
async fn tactical_416_fresh_failure_is_bounded_and_retains_part() {
    for fresh_status in [416, 503] {
        let body = include_bytes!("../../../../tests/data/media/pattern.jpg").to_vec();
        let client = EofRangeClient {
            body: body.clone(),
            requests: Mutex::new(Vec::new()),
            fresh_status,
            fresh_content_type: "image/jpeg",
        };
        let case = FetchCase::new("failed-fresh.jpg", body.len() as u64);
        case.seed_part(&body);

        let result = download_error(case.fetch(&client).await);

        assert!(
            matches!(result, DownloadError::HttpStatus { status, .. } if status == fresh_status),
            "{result:?}"
        );
        assert_eq!(
            *client.requests.lock().unwrap(),
            vec![Some(body.len() as u64), None]
        );
        assert_eq!(std::fs::read(case.part()).unwrap(), body);
        case.assert_nothing_published();
    }
}

struct CancelBeforeResponseClient {
    token: CancellationToken,
}

#[async_trait::async_trait]
impl DownloadClient for CancelBeforeResponseClient {
    async fn fetch(
        &self,
        _url: &str,
        resume_from: Option<u64>,
    ) -> Result<DownloadResponse, BoxError> {
        assert_eq!(resume_from, Some(4));
        self.token.cancel();
        StubDownloadClient::ok(&[0xff, 0xd8, 0xff, 0xe0, 1, 2, 3, 4])
            .fetch("http://stub", None)
            .await
    }
}

#[tokio::test]
async fn tactical_cancelled_full_response_preserves_resume_before_truncation() {
    let token = CancellationToken::new();
    let client = CancelBeforeResponseClient {
        token: token.clone(),
    };
    let case = FetchCase::new("cancel-response.jpg", 8);
    let initial = [0xff, 0xd8, 0xff, 0xe0];
    case.seed_part(&initial);

    let result = case.attempt(&client, None, Some(&token)).await;

    assert!(matches!(
        result,
        Err(DownloadError::Interrupted {
            bytes_written: 4,
            ..
        })
    ));
    assert_eq!(std::fs::read(case.part()).unwrap(), initial);
}

#[tokio::test]
async fn tactical_precancelled_transfer_does_not_fetch_or_reset_part() {
    let client = RetryingStubClient::new(0, 503, vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3, 4]);
    let case = FetchCase::new("cancel-before-fetch.jpg", 8);
    let initial = [0xff, 0xd8, 0xff, 0xe0];
    case.seed_part(&initial);
    let token = CancellationToken::new();
    token.cancel();

    let result = case.attempt(&client, None, Some(&token)).await;

    assert!(matches!(
        result,
        Err(DownloadError::Interrupted {
            bytes_written: 4,
            ..
        })
    ));
    assert_eq!(client.call_count(), 0);
    assert_eq!(std::fs::read(case.part()).unwrap(), initial);
}

#[tokio::test]
async fn tactical_bandwidth_cancel_then_resume_reuses_refunded_limiter() {
    let client = ThrottledChunkClient {
        delivered: Arc::new(tokio::sync::Notify::new()),
    };
    let case = FetchCase::new("bandwidth-resume.jpg", 128);
    let initial = [0xff, 0xd8, 0xff, 0xe0];
    case.seed_part(&initial);
    let limiter = BandwidthLimiter::new(128);
    let token = CancellationToken::new();
    let download = case.attempt(&client, Some(&limiter), Some(&token));
    let cancel = async {
        client.delivered.notified().await;
        token.cancel();
    };
    let (result, ()) = tokio::join!(download, cancel);
    assert!(matches!(
        result,
        Err(DownloadError::Interrupted {
            bytes_written: 4,
            ..
        })
    ));
    assert_eq!(std::fs::read(case.part()).unwrap(), initial);
    assert_eq!(
        limiter.total_bytes_consumed(),
        0,
        "cancelled chunk must refund its reservation before resuming"
    );

    let resumed = tokio::time::timeout(
        Duration::from_secs(30),
        case.fetch_limited(&client, Some(&limiter)),
    )
    .await
    .expect("resumed transfer must complete within the watchdog")
    .unwrap();

    assert_eq!(limiter.total_bytes_consumed(), 124);
    let mut expected = initial.to_vec();
    expected.resize(128, 0);
    case.assert_resumed(&resumed, &expected, initial.len());
}

#[tokio::test]
async fn tactical_416_rejected_fresh_content_type_preserves_retained_part() {
    for content_type in ["text/html", "application/json"] {
        let body = include_bytes!("../../../../tests/data/media/pattern.jpg").to_vec();
        let client = EofRangeClient {
            body: b"error document".to_vec(),
            fresh_status: 200,
            fresh_content_type: content_type,
            requests: Mutex::new(Vec::new()),
        };
        let case = FetchCase::new("rejected-fresh.jpg", body.len() as u64);
        case.seed_part(&body);

        let result = download_error(case.fetch(&client).await);

        assert!(
            matches!(result, DownloadError::InvalidContent { .. }),
            "{result:?}"
        );
        assert_eq!(
            *client.requests.lock().unwrap(),
            vec![Some(body.len() as u64), None]
        );
        assert_eq!(
            std::fs::read(case.part()).unwrap(),
            body,
            "a rejected fresh response must preserve retained bytes"
        );
        case.assert_nothing_published();
    }
}

/// A folder that became a link after the drain created it is caught when
/// the `.part` file is opened from the download folder: nothing is
/// requested or written through it.
#[cfg(unix)]
#[tokio::test]
async fn a_linked_folder_below_the_root_is_refused_before_downloading() {
    let client = RetryingStubClient::new(0, 200, JPEG.to_vec());
    let case = FetchCase::new("Albums/Trip/photo.jpg", JPEG.len() as u64);
    let outside = TempDir::new().unwrap();
    std::fs::create_dir(outside.path().join("Trip")).unwrap();
    std::os::unix::fs::symlink(outside.path(), case.root.join("Albums")).unwrap();

    let error = download_error(case.fetch(&client).await);

    let message = error.to_string();
    assert!(
        message.contains(&format!("{} is a link", case.root.join("Albums").display())),
        "{message}"
    );
    assert_eq!(client.call_count(), 0, "nothing is requested");
    assert_eq!(
        std::fs::read_dir(outside.path().join("Trip"))
            .unwrap()
            .count(),
        0
    );
}

// --- Publication through `fetch` ---

/// A different file already at the destination is never overwritten by a
/// fetch without recorded bytes: publication refuses with a collision and
/// the file keeps its bytes.
#[tokio::test]
async fn fetch_never_overwrites_a_different_file_at_the_destination() {
    let case = FetchCase::new("photo.jpg", JPEG.len() as u64);
    std::fs::write(&case.path, b"someone else's photo").unwrap();
    let client = StubDownloadClient::ok(&JPEG);

    let result = case.fetch(&client).await;

    let Err(FetchError::Failed(error)) = result else {
        panic!("a different destination must not be replaced: {result:?}");
    };
    assert!(
        error
            .chain()
            .any(|cause| cause.downcast_ref::<FinalPathCollision>().is_some()),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&case.path).unwrap(), b"someone else's photo");
    assert!(case.replaced_with().is_empty());
}

/// The same bytes already at the destination count as saved.
#[tokio::test]
async fn fetch_accepts_identical_bytes_already_at_the_destination() {
    let case = FetchCase::new("photo.jpg", JPEG.len() as u64);
    std::fs::write(&case.path, JPEG).unwrap();
    let theirs = modified_time(&case.path);
    let client = StubDownloadClient::ok(&JPEG);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(fetched.sha256, sha256_hex(&JPEG));
    assert_eq!(std::fs::read(&case.path).unwrap(), JPEG);
    assert_eq!(
        modified_time(&case.path),
        theirs,
        "the file already there keeps its own time"
    );
    assert!(!case.part().exists(), "the redundant download is removed");
    assert!(case.replaced_with().is_empty());
}

/// With recorded bytes, `fetch` replaces the copy only while it still holds
/// them, and tells the caller the new SHA-256 before it does.
#[tokio::test]
async fn fetch_replaces_only_a_copy_that_holds_the_recorded_bytes() {
    let old = [0xFF, 0xD8, 0xFF, 0xE0, 0x01, 0x02, 0x03, 0x04];
    let recorded = Recorded {
        size: old.len() as u64,
        sha256: parse_sha256(&sha256_hex(&old)).unwrap(),
    };
    let client = StubDownloadClient::ok(&JPEG);

    // The copy still holds the recorded bytes: it is replaced.
    let mut case = FetchCase::new("photo.jpg", JPEG.len() as u64);
    std::fs::write(&case.path, old).unwrap();
    case.replace = Some(recorded);
    let fetched = case.fetch(&client).await.unwrap();
    case.assert_published(&fetched, &JPEG);
    assert_eq!(case.replaced_with(), vec![sha256_hex(&JPEG)]);

    // The copy was edited since: it keeps its bytes.
    let mut case = FetchCase::new("photo.jpg", JPEG.len() as u64);
    std::fs::write(&case.path, b"edited locally").unwrap();
    case.replace = Some(recorded);
    let result = case.fetch(&client).await;
    let Err(FetchError::Failed(error)) = result else {
        panic!("an edited copy must not be replaced: {result:?}");
    };
    assert!(
        error.chain().any(|cause| cause
            .downcast_ref::<ConditionalPublishTargetChanged>()
            .is_some()),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&case.path).unwrap(), b"edited locally");
}
