#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Which HTTP errors are retried, and how retries end.

use super::*;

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
