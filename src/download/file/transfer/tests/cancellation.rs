#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! A stopped or failed transfer waits for pending writes and keeps its `.part` file.

use super::*;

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
            retry_after: None,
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
            retry_after: None,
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
