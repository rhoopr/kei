#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Resuming a `.part` file, and starting over when the server cannot resume it.

use super::*;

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
    case.assert_part_kept(&JPEG[..4]);
    case.assert_nothing_published();
}

/// A resumed download that ends at another size than iCloud reported mixes
/// two versions of the photo. It is refused and its partial file removed, so
/// the next attempt starts over instead of failing the same way again.
#[tokio::test]
async fn a_resumed_download_of_the_wrong_size_is_refused_and_starts_over() {
    let body: Vec<u8> = JPEG.iter().copied().cycle().take(150).collect();
    for remaining in [20, 80] {
        let case = FetchCase::new("rotation.jpg", 150);
        case.seed_part(&[0xAA; 100]);
        let client = StubDownloadClient::ok(&vec![0xBB; remaining]).with_status(206);

        let err = download_error(case.fetch(&client).await);

        assert_eq!(client.requests(), vec![Some(100)]);
        match err {
            DownloadError::ContentLengthMismatch {
                expected, received, ..
            } => {
                assert_eq!(expected, 150);
                assert_eq!(received, 100 + remaining as u64);
            }
            other => panic!("expected ContentLengthMismatch, got: {other:?}"),
        }
        assert!(!case.part().exists(), "the mixed file is removed");
        case.assert_nothing_published();

        let client = StubDownloadClient::ok(&body);
        let fetched = case.fetch(&client).await.unwrap();
        assert_eq!(client.requests(), vec![None]);
        case.assert_published(&fetched, &body);
    }
}

#[tokio::test]
async fn attempt_download_resume_fallback_truncates_and_rewrites() {
    let case = FetchCase::new("resume_fallback.jpg", JPEG.len() as u64);
    case.seed_part(b"old");
    // Server ignores Range and returns 200 with the full body
    let client = StubDownloadClient::ok(&JPEG);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(client.requests(), vec![Some(3)]);
    // Server returned 200 (full body), so the stale .part was overwritten.
    case.assert_published(&fetched, &JPEG);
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
            retry_after: None,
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
            retry_after: None,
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
    let first_chunk_len = 4 + usize::try_from(UNSYNCED_TAIL).unwrap();
    let mut body = vec![0xFF, 0xD8, 0xFF, 0xE0];
    body.extend((4..first_chunk_len + 124).map(|n| (n % 251) as u8));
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
        first_chunk_len as u64,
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
        "the next run downloads again only the end that may not be on disk"
    );
    case.assert_resumed(&fetched, &body, 4);
}

/// A connection lost mid-body: the retry in the same run synced what it had,
/// so it asks only for the rest, however little there is.
#[tokio::test]
async fn retry_in_the_same_run_resumes_from_the_synced_length() {
    struct DroppedOnce(Mutex<Vec<Option<u64>>>);
    #[async_trait::async_trait]
    impl DownloadClient for DroppedOnce {
        async fn fetch(&self, _: &str, resume: Option<u64>) -> Result<DownloadResponse, BoxError> {
            self.0.lock().unwrap().push(resume);
            let Some(offset) = resume else {
                let chunks: Vec<Result<Bytes, BoxError>> = vec![
                    Ok(Bytes::copy_from_slice(&JPEG[..4])),
                    Err("connection reset".into()),
                ];
                let mut response = StubDownloadClient::ok(&JPEG).fetch("", None).await?;
                response.stream = Box::pin(futures_util::stream::iter(chunks));
                return Ok(response);
            };
            StubDownloadClient::ok(&JPEG[usize::try_from(offset)?..])
                .with_status(206)
                .fetch("", resume)
                .await
        }
    }
    let case = FetchCase::new("dropped.jpg", JPEG.len() as u64).with_retries(1);
    let client = DroppedOnce(Mutex::new(Vec::new()));

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(*client.0.lock().unwrap(), vec![None, Some(4)]);
    case.assert_resumed(&fetched, &JPEG, 4);
}

/// A long download is synced as it goes, so a power cut can only damage the
/// end that the next run downloads again.
#[tokio::test]
async fn a_long_download_never_leaves_more_unsynced_than_the_next_run_drops() {
    let size = 3 * UNSYNCED_TAIL;
    let case = FetchCase::new("long.mov", size);
    let client = StubDownloadClient::ok(&[0]).with_content_length(Some(size));
    let sent = usize::try_from(2 * UNSYNCED_TAIL).unwrap() + 1;
    struct Stops(StubDownloadClient, usize, CancellationToken);
    #[async_trait::async_trait]
    impl DownloadClient for Stops {
        async fn fetch(&self, _: &str, resume: Option<u64>) -> Result<DownloadResponse, BoxError> {
            let mut response = self.0.fetch("", resume).await?;
            let (body, sent, cancel) = (self.0.body.clone(), self.1, self.2.clone());
            response.stream = Box::pin(futures_util::stream::iter((0..sent).map(move |n| {
                if n + 1 == sent {
                    cancel.cancel();
                }
                Ok(Bytes::from(body.clone()))
            })));
            Ok(response)
        }
    }
    let cancel = CancellationToken::new();
    let client = Stops(client, sent, cancel.clone());
    let mut synced = 0;

    let result = case
        .attempt(&client, None, Some(&cancel), &mut synced)
        .await;

    assert!(matches!(result, Err(DownloadError::Interrupted { .. })));
    let written = std::fs::metadata(case.part()).unwrap().len();
    assert!(written > UNSYNCED_TAIL, "{written}");
    assert!(written - synced <= UNSYNCED_TAIL, "{written} {synced}");
}

/// Two keis with their own data folders share a partial file. This one
/// resumes behind the place the other is writing at, and the other finishes
/// first: the file has no gap.
#[tokio::test]
async fn resuming_a_partial_file_another_kei_is_writing_leaves_no_gap() {
    struct OtherFinishes(PathBuf);
    #[async_trait::async_trait]
    impl DownloadClient for OtherFinishes {
        async fn fetch(&self, _: &str, resume: Option<u64>) -> Result<DownloadResponse, BoxError> {
            let body = [&JPEG[..], &JPEG[..]].concat();
            let offset = usize::try_from(resume.unwrap())?;
            let mut response = StubDownloadClient::ok(&body[offset..])
                .with_status(206)
                .fetch("", resume)
                .await?;
            let part = self.0.clone();
            response.stream = Box::pin(futures_util::stream::once(async move {
                // The other kei was at byte 12 and writes the rest.
                let mut other = std::fs::OpenOptions::new().write(true).open(&part)?;
                std::io::Seek::seek(&mut other, std::io::SeekFrom::Start(12))?;
                std::io::Write::write_all(&mut other, &body[12..])?;
                assert_eq!(
                    std::fs::read(&part)?,
                    body,
                    "nothing before byte 12 is missing"
                );
                Ok(Bytes::copy_from_slice(&body[offset..]))
            }));
            Ok(response)
        }
    }
    let body = [&JPEG[..], &JPEG[..]].concat();
    let case = FetchCase::new("shared.jpg", body.len() as u64);
    std::fs::write(case.part(), &body[..12]).unwrap();

    let fetched = case.fetch(&OtherFinishes(case.part())).await.unwrap();

    case.assert_resumed(&fetched, &body, 8);
}

/// A partial file longer than the photo is not resumed.
#[tokio::test]
async fn a_partial_file_longer_than_the_photo_is_downloaded_again() {
    let case = FetchCase::new("too_long.jpg", JPEG.len() as u64);
    std::fs::write(case.part(), [0xAA; 9]).unwrap();
    let client = StubDownloadClient::ok(&JPEG);

    let fetched = case.fetch(&client).await.unwrap();

    assert_eq!(client.requests(), vec![None]);
    case.assert_published(&fetched, &JPEG);
}

/// An earlier release of kei with its own data folder appends to the same
/// partial file: the file is longer than what this one counted, so it is not
/// published.
#[tokio::test]
async fn a_partial_file_another_kei_wrote_to_is_not_published() {
    struct SharedPart(PathBuf);
    #[async_trait::async_trait]
    impl DownloadClient for SharedPart {
        async fn fetch(&self, _: &str, resume: Option<u64>) -> Result<DownloadResponse, BoxError> {
            let mut response = StubDownloadClient::ok(&JPEG).fetch("", resume).await?;
            let part = self.0.clone();
            response.stream = Box::pin(futures_util::stream::iter(
                [4, JPEG.len()].into_iter().map(move |end: usize| {
                    if end == JPEG.len() {
                        // The other process appends what it received.
                        let mut other = std::fs::OpenOptions::new().append(true).open(&part)?;
                        std::io::Write::write_all(&mut other, &[0xAA; 16])?;
                    }
                    Ok(Bytes::copy_from_slice(&JPEG[end.saturating_sub(4)..end]))
                }),
            ));
            Ok(response)
        }
    }
    let case = FetchCase::new("shared.jpg", JPEG.len() as u64);

    let error = download_error(case.fetch(&SharedPart(case.part())).await);

    assert!(
        matches!(
            error,
            DownloadError::ContentLengthMismatch { expected: 8, .. }
        ),
        "{error}"
    );
    case.assert_nothing_published();
    assert!(!case.part().exists(), "the mixed file is not resumed");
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
                retry_after: None,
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
            retry_after: None,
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
    let body = include_bytes!("../../../../../tests/data/media/pattern.jpg").to_vec();
    let kept = body.len() - usize::try_from(UNSYNCED_TAIL).unwrap();
    let client = EofRangeClient {
        fresh_status: 200,
        fresh_content_type: "image/jpeg",
        body: body.clone(),
        requests: Mutex::new(Vec::new()),
    };
    let case = FetchCase::new("complete.jpg", body.len() as u64).with_retries(2);
    case.seed_part(&body[..kept]);

    let fetched = case
        .fetch(&client)
        .await
        .expect("416 at EOF must recover in a bounded first invocation");

    assert_eq!(
        *client.requests.lock().unwrap(),
        vec![Some(kept as u64), None]
    );
    case.assert_published(&fetched, &body);
}

#[tokio::test]
async fn tactical_416_fresh_failure_is_bounded_and_retains_part() {
    for fresh_status in [416, 503] {
        let body = include_bytes!("../../../../../tests/data/media/pattern.jpg").to_vec();
        let kept = body.len() - usize::try_from(UNSYNCED_TAIL).unwrap();
        let client = EofRangeClient {
            body: body.clone(),
            requests: Mutex::new(Vec::new()),
            fresh_status,
            fresh_content_type: "image/jpeg",
        };
        let case = FetchCase::new("failed-fresh.jpg", body.len() as u64);
        case.seed_part(&body[..kept]);

        let result = download_error(case.fetch(&client).await);

        assert!(
            matches!(result, DownloadError::HttpStatus { status, .. } if status == fresh_status),
            "{result:?}"
        );
        assert_eq!(
            *client.requests.lock().unwrap(),
            vec![Some(kept as u64), None]
        );
        case.assert_part_kept(&body[..kept]);
        case.assert_nothing_published();
    }
}

#[tokio::test]
async fn tactical_416_rejected_fresh_content_type_preserves_retained_part() {
    for content_type in ["text/html", "application/json"] {
        let body = include_bytes!("../../../../../tests/data/media/pattern.jpg").to_vec();
        let kept = body.len() - usize::try_from(UNSYNCED_TAIL).unwrap();
        let client = EofRangeClient {
            body: b"error document".to_vec(),
            fresh_status: 200,
            fresh_content_type: content_type,
            requests: Mutex::new(Vec::new()),
        };
        let case = FetchCase::new("rejected-fresh.jpg", body.len() as u64);
        case.seed_part(&body[..kept]);

        let result = download_error(case.fetch(&client).await);

        assert!(
            matches!(result, DownloadError::InvalidContent { .. }),
            "{result:?}"
        );
        assert_eq!(
            *client.requests.lock().unwrap(),
            vec![Some(kept as u64), None]
        );
        case.assert_part_kept(&body[..kept]);
        case.assert_nothing_published();
    }
}
