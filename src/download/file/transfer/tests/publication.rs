#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Publishing a verified download without replacing other files.

use super::*;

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
            retry_after: None,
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
