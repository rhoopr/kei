#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Size, content type and media checks before a download is published.

use super::*;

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
async fn attempt_download_expected_size_matches_succeeds() {
    let body = [0xFF, 0xD8, 0xFF, 0xE0];
    let client = StubDownloadClient::ok(&body).with_content_length(None);
    let case = FetchCase::new("size_ok.jpg", body.len() as u64);

    let fetched = case.fetch(&client).await.unwrap();

    case.assert_published(&fetched, &body);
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
