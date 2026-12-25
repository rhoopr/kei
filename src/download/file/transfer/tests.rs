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
    STALE_PART_FILE_SECS, UNSYNCED_TAIL, attempt_download, download_file, temp_download_path,
};

mod cancellation;
mod publication;
mod resume;
mod retry;
mod validation;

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

    /// Leave a `.part` file a stopped run wrote `bytes` to. Its end, which
    /// the run had not synced yet, came back as zeros after a power cut.
    fn seed_part(&self, bytes: &[u8]) {
        std::fs::write(self.part(), bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(self.part())
            .unwrap()
            .set_len(bytes.len() as u64 + UNSYNCED_TAIL)
            .unwrap();
    }

    /// The `.part` file is still as `seed_part(bytes)` left it.
    fn assert_part_kept(&self, bytes: &[u8]) {
        let part = std::fs::read(self.part()).unwrap();
        assert_eq!(part.len() as u64, bytes.len() as u64 + UNSYNCED_TAIL);
        assert!(part.starts_with(bytes));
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
        synced: &mut u64,
    ) -> Result<u64, DownloadError> {
        let part = self.part();
        Box::pin(attempt_download(
            client,
            &self.url,
            &self.path,
            &part,
            Some(&self.root),
            Some(self.size),
            DownloadLimits {
                bandwidth_limiter: bandwidth,
                shutdown_token: cancel,
            },
            synced,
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
            retry_after: None,
            status: self.status,
            content_length: self.content_length,
            content_range,
            content_type: self.content_type.clone(),
            stream: Box::pin(futures_util::stream::iter(chunks)),
        })
    }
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
                retry_after: None,
                status: self.fail_status,
                content_length: None,
                content_range: None,
                content_type: None,
                stream: Box::pin(futures_util::stream::iter(chunks)),
            })
        } else {
            let chunks: Vec<Result<Bytes, BoxError>> = vec![Ok(Bytes::from(self.body.clone()))];
            Ok(DownloadResponse {
                retry_after: None,
                status: 200,
                content_length: Some(self.body.len() as u64),
                content_range: None,
                content_type: None,
                stream: Box::pin(futures_util::stream::iter(chunks)),
            })
        }
    }
}

// --- wiremock integration tests ---

/// Test the real reqwest::Client DownloadClient impl against a mock HTTP server.
mod wiremock_tests;
