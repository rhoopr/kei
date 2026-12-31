//! Checking a finished download against iCloud's checksum.

use super::super::super::icloud_checksum::icloud_checksum_for_tests;
use super::*;

/// The photo, and what a bad connection made of it: same size, same start.
const GOOD: &[u8] = b"\xFF\xD8\xFF\xE0 the photo";
const DAMAGED: &[u8] = b"\xFF\xD8\xFF\xE0 thX photo";
const DAMAGED_AGAIN: &[u8] = b"\xFF\xD8\xFF\xE0 the_photo";

/// Serves one body per request, in order, and honors `Range`. The last body
/// repeats.
struct Bodies {
    bodies: Vec<&'static [u8]>,
    requests: Mutex<Vec<Option<u64>>>,
    served: tokio::sync::Notify,
}

impl Bodies {
    fn new(bodies: &[&'static [u8]]) -> Self {
        Self {
            bodies: bodies.to_vec(),
            requests: Mutex::default(),
            served: tokio::sync::Notify::new(),
        }
    }

    fn requests(&self) -> Vec<Option<u64>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl DownloadClient for Bodies {
    async fn fetch(&self, _: &str, resume: Option<u64>) -> Result<DownloadResponse, BoxError> {
        let body = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(resume);
            self.bodies[(requests.len() - 1).min(self.bodies.len() - 1)]
        };
        self.served.notify_one();
        let start = resume.unwrap_or(0);
        let rest = body[usize::try_from(start).unwrap()..].to_vec();
        Ok(DownloadResponse {
            retry_after: None,
            status: if resume.is_some() { 206 } else { 200 },
            content_length: Some(rest.len() as u64),
            content_range: resume
                .map(|start| format!("bytes {start}-{}/{}", body.len() - 1, body.len())),
            content_type: None,
            stream: Box::pin(futures_util::stream::iter([Ok(Bytes::from(rest))])),
        })
    }
}

/// A photo whose iCloud checksum is the one of `GOOD`.
fn photo() -> FetchCase {
    let mut case = FetchCase::new("photo.jpg", GOOD.len() as u64);
    case.checksum = icloud_checksum_for_tests(GOOD);
    case
}

fn assert_saved(case: &FetchCase, fetched: &Fetched, body: &[u8]) {
    assert_eq!(std::fs::read(&case.path).unwrap(), body);
    assert_eq!(fetched.sha256, sha256_hex(body));
    assert!(!case.part().exists());
}

#[tokio::test]
async fn a_download_that_matches_is_saved_after_one_request() {
    let case = photo();
    let client = Bodies::new(&[GOOD]);
    let fetched = case.fetch(&client).await.unwrap();
    case.assert_published(&fetched, GOOD);
    assert_eq!(client.requests(), [None]);
}

/// Also without retries: only a second download can tell a damaged one from
/// a checksum kei misreads.
#[tokio::test]
async fn contract_download_checked_against_icloud_checksum_replaces_a_damaged_download() {
    for retries in [0, 3] {
        let case = photo().with_retries(retries);
        let client = Bodies::new(&[DAMAGED, GOOD]);
        let fetched = case.fetch(&client).await.unwrap();
        assert_saved(&case, &fetched, GOOD);
        assert_eq!(client.requests(), [None, None], "nothing is resumed");
        assert_eq!(fetched.bytes, 2 * GOOD.len() as u64);
    }
}

#[tokio::test]
async fn contract_download_checked_against_icloud_checksum_saves_bytes_icloud_sends_twice() {
    let case = photo().with_retries(3);
    let client = Bodies::new(&[DAMAGED]);
    let fetched = case.fetch(&client).await.unwrap();
    assert_saved(&case, &fetched, DAMAGED);
    assert_eq!(client.requests(), [None, None]);
}

#[tokio::test]
async fn contract_download_checked_against_icloud_checksum_fails_when_every_download_differs() {
    let case = photo().with_retries(2);
    let client = Bodies::new(&[DAMAGED, DAMAGED_AGAIN, DAMAGED, DAMAGED_AGAIN]);
    let error = download_error(case.fetch(&client).await);
    assert!(
        matches!(error, DownloadError::ChecksumMismatch { .. }),
        "{error}"
    );
    assert!(!error.to_string().contains(&case.checksum), "{error}");
    assert_eq!(client.requests(), [None, None, None]);
    case.assert_nothing_published();
    assert!(!case.part().exists(), "a damaged download is not kept");
}

#[tokio::test]
async fn a_checksum_of_an_unknown_format_leaves_the_download_unchecked() {
    let mut case = photo();
    case.checksum = base64::engine::general_purpose::STANDARD.encode([0x02_u8; 21]);
    let client = Bodies::new(&[DAMAGED]);
    let fetched = case.fetch(&client).await.unwrap();
    case.assert_published(&fetched, DAMAGED);
    assert_eq!(client.requests(), [None]);
}

/// A stopped run left a partial file whose start is damaged.
#[tokio::test]
async fn a_resumed_download_with_a_damaged_start_is_downloaded_from_the_start() {
    let case = photo();
    let kept = b"\xFF\xD8\xFF\xE0?the p";
    std::fs::write(case.part(), kept).unwrap();
    let client = Bodies::new(&[GOOD]);
    let fetched = case.fetch(&client).await.unwrap();
    assert_saved(&case, &fetched, GOOD);
    let resumed = kept.len() as u64 - UNSYNCED_TAIL;
    assert_eq!(client.requests(), [Some(resumed), None]);
}

/// A stop while kei waits to download again saves nothing, and the next run
/// starts over.
#[tokio::test]
async fn a_stop_between_the_two_downloads_leaves_nothing_behind() {
    let mut case = photo().with_retries(3);
    case.retry.base_delay_secs = 3600;
    case.retry.max_delay_secs = 3600;
    let client = Bodies::new(&[DAMAGED]);
    let (result, ()) = tokio::join!(case.fetch(&client), async {
        client.served.notified().await;
        // Long enough to refuse the first download; the pause after it is
        // an hour.
        tokio::time::sleep(Duration::from_millis(300)).await;
        case.cancel.cancel();
    });
    assert!(matches!(result, Err(FetchError::Interrupted)), "{result:?}");
    case.assert_nothing_published();
    assert!(!case.part().exists());

    case.cancel = CancellationToken::new();
    let client = Bodies::new(&[GOOD]);
    let fetched = case.fetch(&client).await.unwrap();
    case.assert_published(&fetched, GOOD);
    assert_eq!(client.requests(), [None]);
}

/// The bytes recorded before a replacement are the checked ones, never the
/// damaged ones.
#[tokio::test]
async fn a_damaged_new_version_never_reaches_the_saved_copy() {
    let mut case = photo();
    std::fs::write(&case.path, b"old version").unwrap();
    case.replace = Some(Recorded {
        size: 11,
        sha256: parse_sha256(&sha256_hex(b"old version")).unwrap(),
    });
    let fetched = case.fetch(&Bodies::new(&[DAMAGED, GOOD])).await.unwrap();
    assert_saved(&case, &fetched, GOOD);
    assert_eq!(case.replaced_with(), [sha256_hex(GOOD)]);
}
