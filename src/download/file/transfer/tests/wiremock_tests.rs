#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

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

/// A busy file server that says how long to wait gets that wait before the
/// next attempt, not kei's own backoff (zero here).
/// kei waits the longer of its own pause and `Retry-After`, so a server
/// that asks for one second does not use up every attempt within seconds.
#[test]
fn a_short_retry_after_does_not_cut_the_pause_between_attempts() {
    use std::time::Duration;
    let config = crate::retry::RetryConfig::default();
    let busy = |retry_after| DownloadError::HttpStatus {
        status: 503,
        path: "busy.jpg".into(),
        retry_after,
    };
    let delay = |retry_after: Option<u64>, attempt| {
        super::super::retry_delay(
            &busy(retry_after.map(Duration::from_secs)),
            &config,
            attempt,
        )
    };
    for (attempt, at_least) in [(0, 5), (1, 10), (2, 20)] {
        for retry_after in [None, Some(1)] {
            let waited = delay(retry_after, attempt);
            assert!(waited >= Duration::from_secs(at_least), "{waited:?}");
        }
    }
    assert_eq!(delay(Some(90), 0), Duration::from_secs(90));
}

#[tokio::test]
async fn real_client_waits_as_long_as_retry_after_asks() {
    let server = crate::start_wiremock_or_skip!();
    let body = super::JPEG;

    Mock::given(method("GET"))
        .and(path("/busy.jpg"))
        .respond_with(ResponseTemplate::new(503).insert_header("retry-after", "1"))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/busy.jpg"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
        .expect(1)
        .mount(&server)
        .await;

    let case = served(&server, "busy.jpg", body.len() as u64).with_retries(1);
    let started = std::time::Instant::now();
    case.fetch(&reqwest::Client::new()).await.unwrap();
    let waited = started.elapsed();

    assert!(
        waited >= std::time::Duration::from_secs(1),
        "the retry must wait for Retry-After, waited {waited:?}"
    );
}
