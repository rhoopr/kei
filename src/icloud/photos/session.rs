#[cfg(debug_assertions)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::retry::{self, RetryAction, RetryConfig, parse_retry_after_header};

/// Upper bound on any `Retry-After` hint from CloudKit, chosen so a
/// pathological server value can't stall the retry loop.
const RETRY_AFTER_MAX: Duration = retry::RETRY_AFTER_LIMIT;

#[cfg(debug_assertions)]
async fn dump_body(dir: &std::path::Path, id: usize, kind: &str, body: &str) {
    use tokio::io::AsyncWriteExt;

    let timestamp = crate::dates::now_unix_millis();
    let result: std::io::Result<()> = async {
        let mut directory = tokio::fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        directory.mode(0o700);
        directory.create(dir).await?;
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
            .open(dir.join(format!("{id:06}.{kind}.{timestamp}.json")))
            .await?;
        file.write_all(body.as_bytes()).await?;
        file.flush().await
    }
    .await;
    if result.is_err() {
        tracing::warn!(id, kind, "Could not dump Photos body");
    }
}

/// Async HTTP session trait for the photos service.
///
/// Abstracted as a trait so album/library code can be tested with stubs
/// without hitting the real iCloud API.
#[async_trait::async_trait]
pub trait PhotosSession: Send + Sync {
    async fn post(
        &self,
        url: &str,
        body: String,
        headers: &[(&str, &str)],
    ) -> Result<Value, PhotosRequestError>;

    /// Clone this session into a new boxed trait object.
    fn clone_box(&self) -> Box<dyn PhotosSession>;
}

/// Why a Photos request failed. Retry and sign-in decisions match on this.
///
/// It converts into the `anyhow::Error` of the error it holds, not of this
/// wrapper, so messages, exit codes and diagnostics see the same error they
/// did before the wrapper existed.
pub(crate) enum PhotosRequestError {
    /// iCloud answered with an HTTP error status.
    Status(HttpStatusError),
    /// iCloud answered with an error code in the response body.
    CloudKit(CloudKitServerError),
    /// The request or its reply did not arrive, or the reply was not JSON.
    Transport(reqwest::Error),
    /// Any other failure. kei reports it and does not retry it.
    Other(anyhow::Error),
}

impl From<HttpStatusError> for PhotosRequestError {
    fn from(error: HttpStatusError) -> Self {
        Self::Status(error)
    }
}

impl From<CloudKitServerError> for PhotosRequestError {
    fn from(error: CloudKitServerError) -> Self {
        Self::CloudKit(error)
    }
}

impl From<reqwest::Error> for PhotosRequestError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error)
    }
}

impl From<PhotosRequestError> for anyhow::Error {
    fn from(error: PhotosRequestError) -> Self {
        match error {
            PhotosRequestError::Status(error) => error.into(),
            PhotosRequestError::CloudKit(error) => error.into(),
            PhotosRequestError::Transport(error) => error.into(),
            PhotosRequestError::Other(error) => error,
        }
    }
}

impl PhotosRequestError {
    /// The error this stands for: the one `anyhow::Error::from` holds.
    pub(crate) fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
        match self {
            Self::Status(error) => error,
            Self::CloudKit(error) => error,
            Self::Transport(error) => error,
            Self::Other(error) => &**error,
        }
    }
}

/// Shows the variant and the message chain only. A derived `Debug` would
/// print an error body that can carry account details, which the
/// `anyhow::Error` this stands for never shows.
impl std::fmt::Debug for PhotosRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let variant = match self {
            Self::Status(_) => "Status",
            Self::CloudKit(_) => "CloudKit",
            Self::Transport(_) => "Transport",
            Self::Other(_) => "Other",
        };
        write!(f, "{variant}({self:#})")
    }
}

impl std::fmt::Display for PhotosRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::error_chain::{fmt_anyhow, fmt_chain};
        match self {
            Self::Status(error) => fmt_chain(f, &[], error),
            Self::CloudKit(error) => fmt_chain(f, &[], error),
            Self::Transport(error) => fmt_chain(f, &[], error),
            Self::Other(error) => fmt_anyhow(f, error),
        }
    }
}

// Blanket impl lets `reqwest::Client` (from auth) be used directly as a
// `PhotosSession` without an adapter, since Client is Arc-backed and cheap to clone.
#[async_trait::async_trait]
impl PhotosSession for reqwest::Client {
    async fn post(
        &self,
        url: &str,
        body: String,
        headers: &[(&str, &str)],
    ) -> Result<Value, PhotosRequestError> {
        let (response, _dump) = post_response(self, url, body, headers).await?;
        // Keep reqwest's decode error type and the existing retry classification
        // for ordinary JSON requests such as bounded resource lookups.
        let json: Value = response.json().await.map_err(reqwest::Error::without_url)?;
        #[cfg(debug_assertions)]
        if let Some((dir, id)) = &_dump {
            dump_body(dir, *id, "res", &json.to_string()).await;
        }
        Ok(json)
    }

    fn clone_box(&self) -> Box<dyn PhotosSession> {
        Box::new(self.clone())
    }
}

type BodyDump = Option<(std::path::PathBuf, usize)>;

async fn post_response(
    client: &reqwest::Client,
    url: &str,
    body: String,
    headers: &[(&str, &str)],
) -> Result<(reqwest::Response, BodyDump), PhotosRequestError> {
    #[cfg(debug_assertions)]
    let dump = std::env::var_os("KEI_REQUEST_DUMP_DIR")
        .filter(|dir| !dir.is_empty())
        .map(|dir| {
            static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
            (
                std::path::PathBuf::from(dir),
                NEXT_ID.fetch_add(1, Ordering::Relaxed),
            )
        });
    #[cfg(debug_assertions)]
    if let Some((dir, id)) = &dump {
        dump_body(dir, *id, "req", &body).await;
    }
    let mut builder = client.post(url).body(body);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    // reqwest's error text includes the full URL, query string and all.
    let resp = builder.send().await.map_err(reqwest::Error::without_url)?;
    let status = resp.status();

    if status.is_client_error() || status.is_server_error() {
        // The query string carries the account's dsid and client ID.
        let url = crate::redact::endpoint(resp.url().as_str());
        let retry_after = parse_retry_after_header(resp.headers(), RETRY_AFTER_MAX);
        let resp_body = read_bounded_error_body(resp, &url).await;
        #[cfg(debug_assertions)]
        if let Some((dir, id)) = &dump {
            dump_body(dir, *id, "res", &resp_body).await;
        }
        // The body can carry account and record details, so logs get a
        // classification of it instead. 421 is logged at WARN because the
        // reason tells a session problem (such as the missing web-auth
        // cookie from #199) from Advanced Data Protection or an account
        // that is not set up, without RUST_LOG=debug.
        let reason = error_reason(status.as_u16(), &resp_body);
        if status.as_u16() == 421 {
            tracing::warn!(
                status = %status,
                endpoint = %url,
                reason,
                "iCloud sent a request to the wrong server (HTTP 421); kei retries"
            );
        } else {
            tracing::debug!(
                status = %status,
                endpoint = %url,
                reason,
                "CloudKit error response"
            );
        }
        let preserved = if resp_body.is_empty() {
            None
        } else {
            Some(truncate_body(&resp_body))
        };
        return Err(PhotosRequestError::Status(HttpStatusError {
            status: status.as_u16(),
            url,
            retry_after,
            body: preserved,
        }));
    }

    #[cfg(not(debug_assertions))]
    let dump = None;
    Ok((resp, dump))
}

// SharedSession delegates to the inner Session's http_client(). The read lock
// is held only long enough to clone the Arc-backed Client, then released before
// the actual HTTP call so other tasks can read concurrently.
#[async_trait::async_trait]
impl PhotosSession for crate::auth::SharedSession {
    async fn post(
        &self,
        url: &str,
        body: String,
        headers: &[(&str, &str)],
    ) -> Result<Value, PhotosRequestError> {
        let client = self.read().await.http_client().clone();
        PhotosSession::post(&client, url, body, headers).await
    }

    fn clone_box(&self) -> Box<dyn PhotosSession> {
        Box::new(self.clone())
    }
}

/// HTTP error with structured status code for typed error handling.
/// Wraps non-success HTTP responses from CloudKit endpoints. `url` is the
/// endpoint without its query string ([`crate::redact::endpoint`]), since the
/// error's text reaches logs and the state file.
///
/// `retry_after` is populated from the `Retry-After` response header when
/// present, so callers can honor the server-provided delay on 429/503
/// instead of falling back to exponential backoff alone.
///
/// `body` lets library initialization recognize "no auth method found" in a
/// CloudKit 401 without another request. It is truncated to bound memory use
/// when CloudKit returns a large HTML error page.
#[derive(Debug, thiserror::Error)]
#[error("Apple returned HTTP {status} for {url}")]
pub(crate) struct HttpStatusError {
    pub status: u16,
    pub url: String,
    pub retry_after: Option<Duration>,
    pub body: Option<String>,
}

/// What an HTTP error response says, as a fixed label that is safe to log in
/// place of the body.
fn error_reason(status: u16, body: &str) -> &'static str {
    let lower = body.to_ascii_lowercase();
    if lower.contains("no auth method found") {
        "no_auth_method"
    } else if lower.contains("x-apple-webauth") {
        "missing_web_auth_cookie"
    } else if lower.contains("private db access disabled")
        || SERVICE_NOT_ACTIVATED_ERRORS
            .iter()
            .chain(&["ACCESS_DENIED"])
            .any(|code| body.contains(code))
    {
        "service_not_activated"
    } else {
        match status {
            401 | 403 | 421 => "session_rejected",
            429 => "rate_limited",
            500.. => "server_error",
            _ => "client_error",
        }
    }
}

/// Whether iCloud refused the session. This is the only place that decides it.
///
/// - 401 and 403: the session or its routing cookies are no longer accepted.
/// - 421: the request reached the wrong CloudKit partition. Where it can,
///   kei first retries once on a fresh connection pool; a 421 that reaches
///   this check has outlived that, and stale routing state in the session
///   is the likely cause.
/// - 429 and 5xx are not session errors. They are retried with backoff.
///
/// The decision reads typed statuses only, never provider text or URLs.
/// Callers keep their checkpoint and route a `true` through the bounded
/// re-authentication in `crate::startup::session`.
///
/// Its callers hold the error of a whole sync step or startup as an
/// `anyhow::Error`, among many other errors kei only reports. A refusal
/// reaches them as one of two typed errors: a request's [`HttpStatusError`]
/// (see [`PhotosRequestError`], which converts into it unchanged) or the
/// [`ICloudError`](crate::icloud::error::ICloudError) library setup maps it
/// to. This finds that error once at the boundary; the decision is a match.
///
/// A [`FeedError`](super::feed::FeedError) can also hold the request's
/// error. `?`, `.into()` and `.context()` put the `FeedError` itself in the
/// `anyhow::Error`, so this looks inside it too.
#[must_use]
pub(crate) fn is_session_error(error: &anyhow::Error) -> bool {
    use super::feed::FeedError;
    use crate::icloud::error::ICloudError;
    match error.downcast_ref::<FeedError>() {
        Some(FeedError::Request(PhotosRequestError::Status(http))) => is_refused_status(http),
        Some(FeedError::Request(PhotosRequestError::Other(error)) | FeedError::Other(error)) => {
            is_session_error(error)
        }
        Some(
            FeedError::Request(PhotosRequestError::CloudKit(_) | PhotosRequestError::Transport(_))
            | FeedError::PositionRejected(_),
        ) => false,
        None => {
            error
                .downcast_ref::<HttpStatusError>()
                .is_some_and(is_refused_status)
                || matches!(
                    error.downcast_ref::<ICloudError>(),
                    Some(ICloudError::SessionExpired { .. } | ICloudError::MisdirectedRequest)
                )
        }
    }
}

/// Whether `error` is iCloud refusing kei as busy after its retries: HTTP
/// 429 or 503 on a request or a download, or a CloudKit answer that asks
/// kei to try again later.
pub(crate) fn is_busy_error(error: &anyhow::Error) -> bool {
    use super::feed::FeedError;
    match error.downcast_ref::<FeedError>() {
        Some(FeedError::Request(PhotosRequestError::Status(http))) => {
            crate::busy::is_busy_status(http.status)
        }
        Some(FeedError::Request(PhotosRequestError::CloudKit(cloudkit))) => {
            crate::busy::is_busy_code(&cloudkit.code)
        }
        Some(FeedError::Request(PhotosRequestError::Other(error)) | FeedError::Other(error)) => {
            is_busy_error(error)
        }
        Some(FeedError::Request(PhotosRequestError::Transport(error))) => error
            .status()
            .is_some_and(|status| crate::busy::is_busy_status(status.as_u16())),
        Some(FeedError::PositionRejected(_)) => false,
        None => {
            error
                .downcast_ref::<HttpStatusError>()
                .is_some_and(|http| crate::busy::is_busy_status(http.status))
                || error
                    .downcast_ref::<CloudKitServerError>()
                    .is_some_and(|cloudkit| crate::busy::is_busy_code(&cloudkit.code))
                || error
                    .downcast_ref::<crate::download::error::DownloadError>()
                    .is_some_and(crate::download::error::DownloadError::is_rate_limited)
        }
    }
}

fn is_refused_status(http: &HttpStatusError) -> bool {
    matches!(http.status, 401 | 403 | 421)
}

/// Maximum number of bytes preserved from an HTTP error body. Apple's
/// CloudKit error JSON is typically a few hundred bytes; HTML error pages
/// and stack traces are occasionally much larger. Cap it so a degenerate
/// response can't bloat the error path.
const MAX_PRESERVED_BODY: usize = 1024;

/// Read a CloudKit error-response body, capping at `MAX_PRESERVED_BODY`
/// bytes plus a small UTF-8 grace margin. The full body can be megabytes
/// (rate-limit HTML pages, stack traces) but the caller only ever keeps
/// the first ~1 KiB for diagnostics, so streaming the first chunks is
/// safer than materialising a 10 MB String we're about to throw away.
async fn read_bounded_error_body(resp: reqwest::Response, url: &str) -> String {
    use futures_util::StreamExt;
    // A few extra bytes past the cap so `truncate_body` has room to land
    // on a char boundary without re-fetching.
    const CAP: usize = MAX_PRESERVED_BODY + 16;
    let mut buf: Vec<u8> = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(bytes) => {
                let remaining = CAP.saturating_sub(buf.len());
                if remaining == 0 {
                    break;
                }
                let take = bytes.len().min(remaining);
                #[allow(
                    clippy::indexing_slicing,
                    reason = "`take` is bounded above by `bytes.len()` via min()"
                )]
                buf.extend_from_slice(&bytes[..take]);
                if buf.len() >= CAP {
                    break;
                }
            }
            Err(e) => {
                tracing::debug!(
                    error = %e.without_url(),
                    endpoint = %url,
                    "CloudKit error-response body read failed; proceeding with partial body"
                );
                break;
            }
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Shorten `body` to at most `MAX_PRESERVED_BODY` bytes without splitting
/// a multi-byte UTF-8 character.
fn truncate_body(body: &str) -> String {
    if body.len() <= MAX_PRESERVED_BODY {
        return body.to_string();
    }
    format!("{}…", truncate_str(body, MAX_PRESERVED_BODY))
}

#[expect(
    clippy::string_slice,
    reason = "floor_char_boundary guarantees a valid char boundary"
)]
pub(crate) fn truncate_str(s: &str, max_bytes: usize) -> &str {
    &s[..s.floor_char_boundary(max_bytes)]
}

/// `CloudKit` server error codes that indicate a transient condition.
/// These arrive as HTTP 200 with a `serverErrorCode` field in the JSON body.
const RETRYABLE_SERVER_ERRORS: &[&str] =
    &["RETRY_LATER", "TRY_AGAIN_LATER", "CAS_OP_LOCK", "THROTTLED"];

/// `CloudKit` server error codes that indicate the iCloud service is not
/// activated or accessible (e.g. ADP enabled, incomplete iCloud setup).
const SERVICE_NOT_ACTIVATED_ERRORS: &[&str] = &["ZONE_NOT_FOUND", "AUTHENTICATION_FAILED"];

/// Error type for `CloudKit` server errors embedded in the JSON response body.
/// These are distinct from HTTP-level errors and represent API-level failures.
#[derive(Debug, thiserror::Error)]
#[error("iCloud returned an error ({code}): {reason}")]
pub struct CloudKitServerError {
    pub(crate) code: Box<str>,
    pub(crate) reason: Box<str>,
    pub(crate) retryable: bool,
    /// True when the error indicates the iCloud service is not activated
    /// (ADP enabled, incomplete setup, or private db access disabled).
    pub(crate) service_not_activated: bool,
}

/// Check whether an error code or reason indicates the iCloud service is not
/// activated (ADP enabled, incomplete setup, or private db access disabled).
fn is_service_not_activated(code: &str, reason: &str) -> bool {
    SERVICE_NOT_ACTIVATED_ERRORS
        .iter()
        .any(|&s| s.eq_ignore_ascii_case(code))
        || code.eq_ignore_ascii_case("ACCESS_DENIED")
        || reason
            .to_ascii_lowercase()
            .contains("private db access disabled")
}

/// Check a `CloudKit` JSON response for `serverErrorCode` or per-record errors.
/// Returns `Err` if a server error is found, `Ok(response)` otherwise.
fn check_cloudkit_errors(response: Value) -> Result<Value, PhotosRequestError> {
    // Top-level serverErrorCode (e.g. from CAS Op-Lock)
    if let Some(code) = response.get("serverErrorCode").and_then(Value::as_str) {
        let reason = response
            .get("reason")
            .and_then(Value::as_str)
            .or_else(|| response.get("serverErrorMessage").and_then(Value::as_str))
            .unwrap_or("unknown");
        let retryable = RETRYABLE_SERVER_ERRORS
            .iter()
            .any(|&s| s.eq_ignore_ascii_case(code));
        let service_not_activated = is_service_not_activated(code, reason);
        tracing::warn!(
            error_code = code,
            retryable,
            service_not_activated,
            "iCloud returned an error: {reason}"
        );
        return Err(PhotosRequestError::CloudKit(CloudKitServerError {
            code: code.into(),
            reason: reason.into(),
            retryable,
            service_not_activated,
        }));
    }

    // Per-record errors make the whole page unusable. Filtering errored
    // records out of a mixed page can make enumeration look complete while
    // silently dropping assets from the snapshot.
    if let Some(records) = response.get("records").and_then(Value::as_array) {
        let has_errors = records
            .iter()
            .any(|r| r.get("serverErrorCode").and_then(Value::as_str).is_some());

        if has_errors {
            let mut first_retryable = None;
            let mut first_permanent = None;
            for record in records {
                if let Some(code) = record.get("serverErrorCode").and_then(Value::as_str) {
                    let reason = record
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let record_name = record
                        .get("recordName")
                        .and_then(Value::as_str)
                        .unwrap_or("(unknown)");
                    let retryable = RETRYABLE_SERVER_ERRORS
                        .iter()
                        .any(|&s| s.eq_ignore_ascii_case(code));
                    let service_not_activated = is_service_not_activated(code, reason);
                    if retryable {
                        tracing::warn!(
                            record = %crate::redact::alias(record_name),
                            error_code = code,
                            retryable,
                            service_not_activated,
                            "iCloud could not return one item; retrying: {reason}"
                        );
                        first_retryable.get_or_insert_with(|| CloudKitServerError {
                            code: code.into(),
                            reason: reason.into(),
                            retryable,
                            service_not_activated,
                        });
                    } else {
                        tracing::error!(
                            record = %crate::redact::alias(record_name),
                            error_code = code,
                            retryable,
                            service_not_activated,
                            "iCloud could not return one item: {reason}"
                        );
                        first_permanent.get_or_insert_with(|| CloudKitServerError {
                            code: code.into(),
                            reason: reason.into(),
                            retryable,
                            service_not_activated,
                        });
                    }
                }
            }

            if let Some(err) = first_retryable.or(first_permanent) {
                return Err(PhotosRequestError::CloudKit(err));
            }
            return Err(PhotosRequestError::Other(anyhow::anyhow!(
                "iCloud reported errors for some items without saying what went wrong"
            )));
        }
    }

    Ok(response)
}

/// Classify API errors for retry: network failures, server-side errors
/// (5xx, 429), and retryable `CloudKit` server errors are transient;
/// client errors (4xx) and non-retryable server errors are permanent.
fn classify_api_error(e: &PhotosRequestError) -> RetryAction {
    match e {
        PhotosRequestError::CloudKit(ck_err) if ck_err.retryable => RetryAction::Retry,
        PhotosRequestError::Status(http_err)
            if http_err.status == 429 || http_err.status >= 500 =>
        {
            match http_err.retry_after {
                Some(d) => RetryAction::RetryAfter(d),
                None => RetryAction::Retry,
            }
        }
        PhotosRequestError::Transport(reqwest_err) => match reqwest_err.status() {
            Some(status) if status.as_u16() == 429 || status.as_u16() >= 500 => RetryAction::Retry,
            Some(_) => RetryAction::Abort,
            None => RetryAction::Retry,
        },
        PhotosRequestError::CloudKit(_)
        | PhotosRequestError::Status(_)
        | PhotosRequestError::Other(_) => RetryAction::Abort,
    }
}

/// [`classify_api_error`], counting each attempt iCloud refused as busy.
fn classify_and_count(e: &PhotosRequestError) -> RetryAction {
    let busy = match e {
        PhotosRequestError::Status(http) => crate::busy::is_busy_status(http.status),
        PhotosRequestError::CloudKit(cloudkit) => crate::busy::is_busy_code(&cloudkit.code),
        PhotosRequestError::Transport(error) => error
            .status()
            .is_some_and(|status| crate::busy::is_busy_status(status.as_u16())),
        PhotosRequestError::Other(_) => false,
    };
    if busy {
        crate::busy::refused();
    }
    classify_api_error(e)
}

/// Retry a `session.post()` call with default exponential backoff.
///
/// Inspects each response for `CloudKit` server errors (`serverErrorCode`)
/// and converts retryable ones (e.g. `TRY_AGAIN_LATER`, `CAS_OP_LOCK`)
/// into transient errors that trigger automatic retry.
pub async fn retry_post(
    session: &dyn PhotosSession,
    url: &str,
    body: &str,
    headers: &[(&str, &str)],
    retry_config: &RetryConfig,
) -> Result<Value, PhotosRequestError> {
    retry::retry_with_backoff(retry_config, classify_and_count, || async {
        session
            .post(url, body.to_owned(), headers)
            .await
            .and_then(check_cloudkit_errors)
    })
    .await
}

/// Retry transport and HTTP failures while leaving record-level CloudKit
/// errors in the response for a batch-aware caller to classify. This is used
/// by `/records/lookup`, where one explicit `UNKNOWN_ITEM` is a successful
/// deletion result and must not fail unrelated records in the same batch.
pub(crate) async fn retry_post_allowing_record_errors(
    session: &dyn PhotosSession,
    url: &str,
    body: &str,
    headers: &[(&str, &str)],
    retry_config: &RetryConfig,
) -> Result<Value, PhotosRequestError> {
    retry::retry_with_backoff(retry_config, classify_and_count, || async {
        session.post(url, body.to_owned(), headers).await
    })
    .await
}

/// Errors from `changes/zone` when syncToken is invalid.
#[derive(Debug, thiserror::Error)]
pub enum SyncTokenError {
    /// Token is invalid/corrupted — fall back to full enumeration
    #[error("iCloud rejected the saved sync position: {reason}")]
    InvalidToken { reason: Box<str> },
    /// Zone no longer exists — stop syncing this zone
    #[error(
        "iCloud Photos library {zone_name} no longer exists. Run `kei list libraries` to see your libraries."
    )]
    ZoneNotFound { zone_name: Box<str> },
    /// Unexpected zone-level error (e.g. `RETRY_LATER`, THROTTLED) —
    /// treat as transient; do NOT advance the sync token.
    #[error("iCloud could not read library {zone_name} ({error_code}). Try again later.")]
    UnexpectedZoneError {
        zone_name: Box<str>,
        error_code: Box<str>,
    },
}

impl SyncTokenError {
    /// Whether this error should trigger a fallback from incremental to full sync.
    /// Only token/zone-level issues warrant full re-enumeration; transient errors
    /// (THROTTLED, `RETRY_LATER`) should propagate without triggering an expensive fallback.
    pub fn should_fallback_to_full(&self) -> bool {
        matches!(self, Self::InvalidToken { .. } | Self::ZoneNotFound { .. })
    }
}

/// Check if a `ChangesZoneResult` contains a zone-level error.
/// Returns `Ok(())` if no error, `Err(SyncTokenError)` if there is one.
pub fn check_changes_zone_error(
    server_error_code: Option<&str>,
    reason: Option<&str>,
    zone_name: &str,
) -> Result<(), SyncTokenError> {
    match server_error_code {
        Some("BAD_REQUEST") => Err(SyncTokenError::InvalidToken {
            reason: reason.unwrap_or("Unknown sync continuation type").into(),
        }),
        Some("ZONE_NOT_FOUND") => Err(SyncTokenError::ZoneNotFound {
            zone_name: zone_name.into(),
        }),
        Some(code) => Err(SyncTokenError::UnexpectedZoneError {
            zone_name: zone_name.into(),
            error_code: code.into(),
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloudkit(err: &PhotosRequestError) -> &CloudKitServerError {
        match err {
            PhotosRequestError::CloudKit(error) => error,
            other => panic!("expected a CloudKit error, got {other:?}"),
        }
    }

    fn status(err: &PhotosRequestError) -> &HttpStatusError {
        match err {
            PhotosRequestError::Status(error) => error,
            other => panic!("expected an HTTP status error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn normal_photos_transport_retains_decode_error_retry_classification() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/records/lookup"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{"))
            .mount(&server)
            .await;
        let error = PhotosSession::post(
            &reqwest::Client::new(),
            &format!("{}/records/lookup", server.uri()),
            "{}".into(),
            &[],
        )
        .await
        .unwrap_err();
        assert!(matches!(error, PhotosRequestError::Transport(_)));
        assert!(matches!(classify_api_error(&error), RetryAction::Retry));
    }

    /// Canaries in a CloudKit URL's query string and in an error response
    /// body reach neither the logs, at any level, nor the error's text. The
    /// WARN line for a 421 names the endpoint and a reason instead, and the
    /// body stays on the error for kei's own classification.
    #[tokio::test]
    async fn http_errors_log_a_reason_not_the_query_string_or_body() {
        use wiremock::matchers::method;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        const CANARY: &str = "CANARY-5e1d";
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(421)
                    .set_body_string(format!("Missing X-APPLE-WEBAUTH-USER cookie {CANARY}")),
            )
            .mount(&server)
            .await;
        let (capture, _guard) = crate::test_helpers::TracingCapture::install();
        let url = format!(
            "{}/database/1/records/query?dsid={CANARY}&clientId={CANARY}",
            server.uri()
        );

        let error = PhotosSession::post(&reqwest::Client::new(), &url, "{}".into(), &[])
            .await
            .unwrap_err();

        let text = format!("{error:#} | {error:?}");
        assert!(!text.contains(CANARY), "{text}");
        assert!(text.contains("/database/1/records/query"), "{text}");
        let events = capture.events();
        assert!(!format!("{events:?}").contains(CANARY), "{events:?}");
        assert!(
            capture.contains_event(|event| event.level == tracing::Level::WARN
                && event.field("reason") == Some("missing_web_auth_cookie")),
            "{events:?}"
        );
        let http = status(&error);
        assert_eq!(http.status, 421);
        assert!(
            http.body
                .as_deref()
                .is_some_and(|body| body.contains(CANARY))
        );
    }

    #[test]
    fn error_reasons_come_from_the_status_and_known_markers() {
        for (status, body, reason) in [
            (401, "no auth method found", "no_auth_method"),
            (
                421,
                "Missing X-APPLE-WEBAUTH-USER cookie",
                "missing_web_auth_cookie",
            ),
            (
                403,
                r#"{"serverErrorCode":"ZONE_NOT_FOUND"}"#,
                "service_not_activated",
            ),
            (403, "Private DB access disabled", "service_not_activated"),
            (421, "", "session_rejected"),
            (429, "slow down", "rate_limited"),
            (503, "<html>", "server_error"),
            (404, "", "client_error"),
        ] {
            assert_eq!(error_reason(status, body), reason, "{status} {body}");
        }
    }

    /// A request that fails before any response (here, nothing listens)
    /// does not put its URL in the error text.
    #[tokio::test]
    async fn connection_errors_leave_the_url_out() {
        const CANARY: &str = "CANARY-9b42";
        let error = PhotosSession::post(
            &reqwest::Client::new(),
            &format!("http://127.0.0.1:1/records/query?dsid={CANARY}"),
            "{}".into(),
            &[],
        )
        .await
        .unwrap_err();
        let text = format!("{error:#} | {error:?}");
        assert!(!text.contains(CANARY), "{text}");
        assert!(matches!(classify_api_error(&error), RetryAction::Retry));
    }

    #[test]
    fn provider_session_error_classification_uses_typed_status_not_body() {
        for status in [400, 401, 403, 404, 410, 421, 429, 500, 503] {
            let error = anyhow::Error::new(HttpStatusError {
                status,
                url: "https://example.invalid/private?token=secret".into(),
                retry_after: None,
                body: Some("Invalid global session HTTP 421".into()),
            })
            .context("wrapped provider request");
            assert_eq!(is_session_error(&error), matches!(status, 401 | 403 | 421));
        }
        assert!(!is_session_error(&anyhow::anyhow!(
            "HTTP 421 Invalid global session"
        )));
    }

    /// The one session classifier: 401, 403 and 421 mean iCloud refused the
    /// session, whether they arrive as a raw HTTP status or as the typed
    /// errors library setup produces. 429 and 5xx are retried, never
    /// re-authenticated.
    #[test]
    fn session_error_decision_for_401_403_421_and_5xx() {
        use crate::icloud::error::ICloudError;
        let http = |status| {
            anyhow::Error::new(HttpStatusError {
                status,
                url: "https://example.invalid/records/query".into(),
                retry_after: None,
                body: None,
            })
        };
        for status in [401, 403, 421] {
            assert!(is_session_error(&http(status)), "HTTP {status}");
        }
        for status in [429, 500, 502, 503, 504] {
            assert!(!is_session_error(&http(status)), "HTTP {status}");
        }

        let session: Vec<(&str, anyhow::Error)> = vec![
            ("401", ICloudError::SessionExpired { status: 401 }.into()),
            ("403", ICloudError::SessionExpired { status: 403 }.into()),
            ("421", ICloudError::MisdirectedRequest.into()),
            (
                "wrapped 401",
                anyhow::Error::from(ICloudError::SessionExpired { status: 401 })
                    .context("while initializing photos service"),
            ),
        ];
        for (label, error) in session {
            assert!(is_session_error(&error), "{label}");
        }

        let other: Vec<(&str, anyhow::Error)> = vec![
            (
                "connection",
                ICloudError::Connection("DNS timeout".into()).into(),
            ),
            (
                "service not activated",
                ICloudError::ServiceNotActivated {
                    code: "ZONE_NOT_FOUND".into(),
                    reason: "ADP".into(),
                }
                .into(),
            ),
            (
                "io",
                ICloudError::from(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "denied",
                ))
                .into(),
            ),
            (
                "json",
                ICloudError::from(
                    serde_json::from_str::<serde_json::Value>("not json").unwrap_err(),
                )
                .into(),
            ),
            (
                "boxed foreign error",
                anyhow::Error::from_boxed(Box::new(std::io::Error::other("foreign"))),
            ),
            ("plain message", anyhow::anyhow!("config parse failed")),
        ];
        for (label, error) in other {
            assert!(!is_session_error(&error), "{label}");
        }
    }

    /// A sync counts a library as unread because iCloud was busy only for
    /// HTTP 429 and 503 and CloudKit's try-again-later answers, however the
    /// error is wrapped.
    #[test]
    fn busy_errors_are_429_503_and_try_again_later() {
        let http = |status| {
            anyhow::Error::new(HttpStatusError {
                status,
                url: "https://example.invalid/changes/zone".into(),
                retry_after: None,
                body: None,
            })
            .context("listing PrimarySync")
        };
        for status in [429, 503] {
            assert!(is_busy_error(&http(status)), "HTTP {status}");
        }
        for status in [401, 421, 500, 502, 504] {
            assert!(!is_busy_error(&http(status)), "HTTP {status}");
        }
        let cloudkit = |code: &str| {
            anyhow::Error::new(CloudKitServerError {
                code: code.into(),
                reason: "".into(),
                retryable: true,
                service_not_activated: false,
            })
        };
        for code in ["THROTTLED", "RETRY_LATER", "TRY_AGAIN_LATER"] {
            assert!(is_busy_error(&cloudkit(code)), "{code}");
        }
        assert!(!is_busy_error(&cloudkit("CAS_OP_LOCK")));
        assert!(!is_busy_error(&anyhow::anyhow!("HTTP 503")));
        let download = |status| {
            anyhow::Error::new(crate::download::error::DownloadError::HttpStatus {
                status,
                path: "IMG_0001.JPG".into(),
                retry_after: None,
            })
        };
        assert!(is_busy_error(&download(503)));
        assert!(!is_busy_error(&download(500)));
    }

    #[test]
    fn test_classify_non_reqwest_error_aborts() {
        let e = PhotosRequestError::Other(anyhow::anyhow!("some other error"));
        assert_eq!(classify_api_error(&e), RetryAction::Abort);
    }

    #[tokio::test]
    async fn test_shared_session_implements_photos_session() {
        let dir = tempfile::tempdir().unwrap();
        let session = crate::auth::session::Session::new(
            dir.path(),
            "test@shared.com",
            "https://example.com",
            None,
        )
        .await
        .unwrap();
        let shared: crate::auth::SharedSession =
            std::sync::Arc::new(tokio::sync::RwLock::new(session));

        // Verify it can be boxed as a PhotosSession
        let boxed: Box<dyn PhotosSession> = Box::new(shared.clone());
        assert_eq!(
            std::sync::Arc::strong_count(&shared),
            2,
            "boxing SharedSession as PhotosSession must retain the same shared session"
        );
        let _cloned = boxed.clone_box();
        assert_eq!(
            std::sync::Arc::strong_count(&shared),
            3,
            "clone_box must clone the underlying SharedSession"
        );

        // Verify clone_box produces a valid trait object
        let _cloned2 = _cloned.clone_box();
        assert_eq!(
            std::sync::Arc::strong_count(&shared),
            4,
            "cloned trait object must remain cloneable"
        );
    }

    #[test]
    fn test_check_cloudkit_errors_pass_through_normal() {
        let response = serde_json::json!({"records": [{"recordName": "A"}]});
        let result = check_cloudkit_errors(response.clone());
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), response);
    }

    #[test]
    fn test_check_cloudkit_errors_top_level_retryable() {
        let response = serde_json::json!({
            "serverErrorCode": "TRY_AGAIN_LATER",
            "reason": "Sync zone CAS Op-Lock failed"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert_eq!(&*ck_err.code, "TRY_AGAIN_LATER");
        assert!(ck_err.retryable);
        assert!(!ck_err.service_not_activated);
        assert_eq!(classify_api_error(&err), RetryAction::Retry);
    }

    #[test]
    fn test_check_cloudkit_errors_top_level_non_retryable() {
        let response = serde_json::json!({
            "serverErrorCode": "ZONE_NOT_FOUND",
            "reason": "Zone not found"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(!ck_err.retryable);
        assert!(ck_err.service_not_activated);
        assert_eq!(classify_api_error(&err), RetryAction::Abort);
    }

    #[test]
    fn test_check_cloudkit_errors_per_record_mixed() {
        let response = serde_json::json!({
            "records": [
                {"recordName": "A"},
                {"serverErrorCode": "RETRY_LATER", "reason": "busy"}
            ]
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert_eq!(&*ck_err.code, "RETRY_LATER");
        assert!(ck_err.retryable);
        assert_eq!(classify_api_error(&err), RetryAction::Retry);
    }

    #[test]
    fn test_check_cloudkit_errors_per_record_all_errored() {
        // When ALL records are errored, return Err
        let response = serde_json::json!({
            "records": [
                {"serverErrorCode": "RETRY_LATER", "reason": "busy"},
                {"serverErrorCode": "RETRY_LATER", "reason": "still busy"}
            ]
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert_eq!(&*ck_err.code, "RETRY_LATER");
        assert!(ck_err.retryable);
    }

    #[test]
    fn test_check_cloudkit_errors_cas_op_lock() {
        let response = serde_json::json!({
            "serverErrorCode": "CAS_OP_LOCK",
            "reason": "concurrent write rejected"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(ck_err.retryable);
        assert!(!ck_err.service_not_activated);
    }

    #[test]
    fn test_check_cloudkit_errors_throttled() {
        let response = serde_json::json!({
            "serverErrorCode": "THROTTLED",
            "reason": "rate limited"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(ck_err.retryable);
        assert!(!ck_err.service_not_activated);
    }

    #[test]
    fn test_check_cloudkit_errors_zone_not_found_is_service_not_activated() {
        let response = serde_json::json!({
            "serverErrorCode": "ZONE_NOT_FOUND",
            "reason": "CKError: Zone not found"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(!ck_err.retryable);
        assert!(ck_err.service_not_activated);
    }

    #[test]
    fn test_check_cloudkit_errors_authentication_failed_is_service_not_activated() {
        let response = serde_json::json!({
            "serverErrorCode": "AUTHENTICATION_FAILED",
            "reason": "Authentication failed"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(!ck_err.retryable);
        assert!(ck_err.service_not_activated);
    }

    #[test]
    fn test_check_cloudkit_errors_access_denied_is_service_not_activated() {
        let response = serde_json::json!({
            "serverErrorCode": "ACCESS_DENIED",
            "reason": "private db access disabled for this account"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(!ck_err.retryable);
        assert!(ck_err.service_not_activated);
    }

    #[test]
    fn test_check_cloudkit_errors_private_db_disabled_by_reason() {
        // Even with an unknown error code, "private db access disabled" in the
        // reason should trigger service_not_activated detection.
        let response = serde_json::json!({
            "serverErrorCode": "UNKNOWN_CODE",
            "reason": "private db access disabled for this account"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(ck_err.service_not_activated);
    }

    #[test]
    fn test_classify_network_error_retries() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let err = rt
            .block_on(reqwest::Client::new().get("http://127.0.0.1:1").send())
            .unwrap_err();
        let e = PhotosRequestError::Transport(err);
        assert_eq!(classify_api_error(&e), RetryAction::Retry);
    }

    #[test]
    fn test_classify_retryable_cloudkit_error() {
        let err = PhotosRequestError::CloudKit(CloudKitServerError {
            code: "RETRY_LATER".into(),
            reason: "busy".into(),
            retryable: true,
            service_not_activated: false,
        });
        assert_eq!(classify_api_error(&err), RetryAction::Retry);
    }

    #[test]
    fn test_classify_non_retryable_cloudkit_error() {
        let err = PhotosRequestError::CloudKit(CloudKitServerError {
            code: "ZONE_NOT_FOUND".into(),
            reason: "missing".into(),
            retryable: false,
            service_not_activated: true,
        });
        assert_eq!(classify_api_error(&err), RetryAction::Abort);
    }

    #[test]
    fn test_is_service_not_activated_normal_error() {
        assert!(!is_service_not_activated("RETRY_LATER", "busy"));
    }

    #[test]
    fn test_check_cloudkit_errors_server_error_message_fallback() {
        let response = serde_json::json!({
            "serverErrorCode": "SOME_ERROR",
            "serverErrorMessage": "fallback message"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert_eq!(&*ck_err.reason, "fallback message");
    }

    #[test]
    fn test_check_cloudkit_errors_no_reason_defaults_to_unknown() {
        let response = serde_json::json!({
            "serverErrorCode": "SOME_ERROR"
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert_eq!(&*ck_err.reason, "unknown");
    }

    #[test]
    fn test_check_cloudkit_errors_empty_records_ok() {
        let response = serde_json::json!({"records": []});
        assert!(check_cloudkit_errors(response).is_ok());
    }

    #[test]
    fn test_cloudkit_server_error_display() {
        let err = CloudKitServerError {
            code: "TEST".into(),
            reason: "test reason".into(),
            retryable: false,
            service_not_activated: false,
        };
        let msg = err.to_string();
        assert!(msg.contains("TEST"));
        assert!(msg.contains("test reason"));
    }

    #[test]
    fn test_check_changes_zone_error_no_error() {
        let result = check_changes_zone_error(None, None, "PrimarySync");
        assert!(result.is_ok());
    }

    #[test]
    fn test_check_changes_zone_error_unknown_code_is_unexpected() {
        let result = check_changes_zone_error(Some("SOME_OTHER_CODE"), None, "PrimarySync");
        assert!(result.is_err());
        match result.unwrap_err() {
            SyncTokenError::UnexpectedZoneError {
                zone_name,
                error_code,
            } => {
                assert_eq!(&*zone_name, "PrimarySync");
                assert_eq!(&*error_code, "SOME_OTHER_CODE");
            }
            other => panic!("Expected UnexpectedZoneError, got {other:?}"),
        }
    }

    #[test]
    fn test_check_changes_zone_error_bad_request() {
        let result = check_changes_zone_error(
            Some("BAD_REQUEST"),
            Some("Unknown sync continuation type"),
            "PrimarySync",
        );
        assert!(result.is_err());
        match result.unwrap_err() {
            SyncTokenError::InvalidToken { reason } => {
                assert_eq!(&*reason, "Unknown sync continuation type");
            }
            other => panic!("Expected InvalidToken, got {other:?}"),
        }
    }

    #[test]
    fn test_check_changes_zone_error_bad_request_no_reason() {
        let result = check_changes_zone_error(Some("BAD_REQUEST"), None, "PrimarySync");
        match result.unwrap_err() {
            SyncTokenError::InvalidToken { reason } => {
                assert_eq!(&*reason, "Unknown sync continuation type");
            }
            other => panic!("Expected InvalidToken, got {other:?}"),
        }
    }

    #[test]
    fn test_check_changes_zone_error_zone_not_found() {
        let result = check_changes_zone_error(Some("ZONE_NOT_FOUND"), None, "SharedSync-123");
        assert!(result.is_err());
        match result.unwrap_err() {
            SyncTokenError::ZoneNotFound { zone_name } => {
                assert_eq!(&*zone_name, "SharedSync-123");
            }
            other => panic!("Expected ZoneNotFound, got {other:?}"),
        }
    }

    #[test]
    fn test_sync_token_error_display_invalid_token() {
        let err = SyncTokenError::InvalidToken {
            reason: "bad token".into(),
        };
        assert_eq!(
            err.to_string(),
            "iCloud rejected the saved sync position: bad token"
        );
    }

    #[test]
    fn test_sync_token_error_display_zone_not_found() {
        let err = SyncTokenError::ZoneNotFound {
            zone_name: "SharedSync-ABC".into(),
        };
        assert_eq!(
            err.to_string(),
            "iCloud Photos library SharedSync-ABC no longer exists. Run `kei list libraries` to see your libraries."
        );
    }

    #[test]
    fn test_sync_token_error_downcast_from_anyhow() {
        let err: anyhow::Error = SyncTokenError::InvalidToken {
            reason: "expired".into(),
        }
        .into();
        let downcasted = err.downcast_ref::<SyncTokenError>();
        assert!(downcasted.is_some());
        assert_eq!(
            downcasted.unwrap().to_string(),
            "iCloud rejected the saved sync position: expired"
        );
    }

    #[test]
    fn test_sync_token_error_display_empty_reason() {
        let err = SyncTokenError::InvalidToken { reason: "".into() };
        assert_eq!(err.to_string(), "iCloud rejected the saved sync position: ");
    }

    /// T-2: Mock session returns HTTP 503 on first call, 200 on second.
    /// `retry_post` should retry the call and return the successful response.
    #[tokio::test]
    async fn test_retry_post_retries_on_503() {
        struct RetrySession {
            call_count: std::sync::atomic::AtomicU32,
        }

        #[async_trait::async_trait]
        impl PhotosSession for RetrySession {
            async fn post(
                &self,
                _url: &str,
                _body: String,
                _headers: &[(&str, &str)],
            ) -> Result<Value, PhotosRequestError> {
                let n = self
                    .call_count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    // First call: simulate 503 via CloudKit serverErrorCode
                    Ok(serde_json::json!({
                        "serverErrorCode": "TRY_AGAIN_LATER",
                        "reason": "Service Unavailable"
                    }))
                } else {
                    // Second call: success
                    Ok(serde_json::json!({
                        "records": [{"recordName": "A1"}]
                    }))
                }
            }

            fn clone_box(&self) -> Box<dyn PhotosSession> {
                panic!("not needed for test")
            }
        }

        let session = RetrySession {
            call_count: std::sync::atomic::AtomicU32::new(0),
        };
        let config = RetryConfig {
            max_retries: 3,
            base_delay_secs: 0,
            max_delay_secs: 0,
        };

        let refusals = crate::busy::refusals();
        let result = retry_post(&session, "https://example.com/api", "{}", &[], &config).await;
        // Other tests share the counter, so it can only have grown more.
        assert!(
            crate::busy::refusals() > refusals,
            "the busy answer is counted for the sync's report"
        );
        assert!(
            result.is_ok(),
            "retry_post should succeed on second attempt"
        );

        let response = result.unwrap();
        let records = response["records"].as_array().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["recordName"], "A1");

        // Verify exactly 2 calls were made (1 retry + 1 success)
        assert_eq!(
            session.call_count.load(std::sync::atomic::Ordering::SeqCst),
            2
        );
    }

    // ── Gap: empty records array passes through cleanly ──────────────

    #[test]
    fn test_check_cloudkit_errors_empty_records_array() {
        let response = serde_json::json!({"records": []});
        let result = check_cloudkit_errors(response.clone());
        assert!(result.is_ok());
        let val = result.unwrap();
        assert_eq!(val["records"].as_array().unwrap().len(), 0);
    }

    // ── Gap: response without records key passes through ─────────────

    #[test]
    fn test_check_cloudkit_errors_no_records_key() {
        // Some CloudKit endpoints return data without a "records" key
        // (e.g., zones/list). Should pass through unmodified.
        let response = serde_json::json!({"zones": [{"zoneID": {"zoneName": "PrimarySync"}}]});
        let result = check_cloudkit_errors(response.clone());
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), response);
    }

    // ── Gap: per-record mixed with non-retryable error ───────────────

    #[test]
    fn test_check_cloudkit_errors_per_record_non_retryable_still_filters() {
        let response = serde_json::json!({
            "records": [
                {"recordName": "VALID_1"},
                {"serverErrorCode": "ZONE_NOT_FOUND", "reason": "not found"},
                {"recordName": "VALID_2"}
            ]
        });
        let err = check_cloudkit_errors(response).unwrap_err();
        let ck_err = cloudkit(&err);
        assert_eq!(&*ck_err.code, "ZONE_NOT_FOUND");
        assert!(!ck_err.retryable);
        assert_eq!(classify_api_error(&err), RetryAction::Abort);
    }

    // ── Gap: SyncTokenError::should_fallback_to_full classification ──

    #[test]
    fn test_sync_token_error_fallback_classification() {
        let invalid = SyncTokenError::InvalidToken {
            reason: "bad token".into(),
        };
        assert!(
            invalid.should_fallback_to_full(),
            "InvalidToken should trigger full fallback"
        );

        let zone_gone = SyncTokenError::ZoneNotFound {
            zone_name: "Primary".into(),
        };
        assert!(
            zone_gone.should_fallback_to_full(),
            "ZoneNotFound should trigger full fallback"
        );

        let transient = SyncTokenError::UnexpectedZoneError {
            zone_name: "Primary".into(),
            error_code: "RETRY_LATER".into(),
        };
        assert!(
            !transient.should_fallback_to_full(),
            "UnexpectedZoneError should NOT trigger full fallback"
        );
    }

    fn http_503() -> HttpStatusError {
        HttpStatusError {
            status: 503,
            url: "https://example.com".to_string(),
            retry_after: None,
            body: None,
        }
    }

    /// The retry decision reads the request's typed error, so it does not
    /// depend on how an error is wrapped. A downcast cannot see a status
    /// behind a boxed-error boundary; no production path boxes one today.
    #[test]
    fn classify_reads_the_typed_status_a_downcast_missed() {
        let boxed = anyhow::Error::from_boxed(Box::new(http_503()));
        assert!(boxed.downcast_ref::<HttpStatusError>().is_none());
        let typed = PhotosRequestError::Status(http_503());
        assert_eq!(classify_api_error(&typed), RetryAction::Retry);
    }

    /// A request error becomes the same `anyhow::Error` the request returned
    /// before the typed error existed: same type for the session check and
    /// the error reports, same text.
    #[test]
    fn request_errors_convert_into_the_error_they_hold() {
        let typed = PhotosRequestError::Status(HttpStatusError {
            status: 401,
            ..http_503()
        });
        let shown = (format!("{typed}"), format!("{typed:#}"));
        let error = anyhow::Error::from(typed).context("reading changes");
        assert_eq!(
            error.downcast_ref::<HttpStatusError>().map(|e| e.status),
            Some(401)
        );
        assert!(is_session_error(&error));
        let inner = error.root_cause();
        assert_eq!((format!("{inner}"), format!("{inner:#}")), shown);

        let cloudkit = anyhow::Error::from(PhotosRequestError::CloudKit(CloudKitServerError {
            code: "RETRY_LATER".into(),
            reason: "busy".into(),
            retryable: true,
            service_not_activated: false,
        }));
        assert!(cloudkit.is::<CloudKitServerError>());

        let other = PhotosRequestError::Other(anyhow::anyhow!("root").context("outer"));
        assert_eq!(format!("{other}"), "outer");
        assert_eq!(format!("{other:#}"), "outer: root");
        let other = anyhow::Error::from(other);
        assert_eq!(format!("{other:#}"), "outer: root");
    }

    #[test]
    fn classify_http_status_error_retries_5xx() {
        let err = PhotosRequestError::Status(HttpStatusError {
            status: 503,
            url: "https://example.com".to_string(),
            retry_after: None,
            body: None,
        });
        assert!(matches!(classify_api_error(&err), RetryAction::Retry));
    }

    #[test]
    fn classify_http_status_error_retries_429() {
        let err = PhotosRequestError::Status(HttpStatusError {
            status: 429,
            url: "https://example.com".to_string(),
            retry_after: None,
            body: None,
        });
        assert!(matches!(classify_api_error(&err), RetryAction::Retry));
    }

    #[test]
    fn classify_http_status_error_honors_retry_after() {
        let err = PhotosRequestError::Status(HttpStatusError {
            status: 429,
            url: "https://example.com".to_string(),
            retry_after: Some(Duration::from_secs(7)),
            body: None,
        });
        match classify_api_error(&err) {
            RetryAction::RetryAfter(d) => assert_eq!(d, Duration::from_secs(7)),
            other => panic!("expected RetryAfter, got {other:?}"),
        }
    }

    #[test]
    fn classify_http_status_error_503_with_retry_after() {
        let err = PhotosRequestError::Status(HttpStatusError {
            status: 503,
            url: "https://example.com".to_string(),
            retry_after: Some(Duration::from_secs(2)),
            body: None,
        });
        match classify_api_error(&err) {
            RetryAction::RetryAfter(d) => assert_eq!(d, Duration::from_secs(2)),
            other => panic!("expected RetryAfter, got {other:?}"),
        }
    }

    #[test]
    fn classify_http_status_error_aborts_4xx() {
        let err = PhotosRequestError::Status(HttpStatusError {
            status: 401,
            url: "https://example.com".to_string(),
            retry_after: None,
            body: None,
        });
        assert!(matches!(classify_api_error(&err), RetryAction::Abort));
    }

    #[test]
    fn classify_http_status_error_aborts_403() {
        let err = PhotosRequestError::Status(HttpStatusError {
            status: 403,
            url: "https://example.com".to_string(),
            retry_after: None,
            body: None,
        });
        assert!(matches!(classify_api_error(&err), RetryAction::Abort));
    }

    #[test]
    fn truncate_body_leaves_short_bodies_unchanged() {
        let body = r#"{"serverErrorCode":"AUTHENTICATION_FAILED","reason":"no auth method found"}"#;
        assert_eq!(truncate_body(body), body);
    }

    #[test]
    fn truncate_body_clips_oversized_bodies() {
        let body = "x".repeat(MAX_PRESERVED_BODY * 2);
        let out = truncate_body(&body);
        assert!(
            out.len() <= MAX_PRESERVED_BODY + 4,
            "truncated body must stay under the cap plus the marker, got len {}",
            out.len()
        );
        assert!(
            out.ends_with('…'),
            "truncation marker must be appended to signal the clip"
        );
    }

    #[test]
    fn truncate_body_respects_utf8_boundaries() {
        // Multi-byte chars must not be split — pad with a 3-byte char so
        // the naive byte-slice would land in the middle.
        let mut body = "a".repeat(MAX_PRESERVED_BODY - 1);
        body.push('€'); // 3 bytes: 0xE2 0x82 0xAC
        body.push_str(&"b".repeat(MAX_PRESERVED_BODY));
        let out = truncate_body(&body);
        // Must be valid UTF-8 (the format! call would panic otherwise).
        assert!(out.is_char_boundary(out.len() - '…'.len_utf8()));
    }

    // ────────────────────────────────────────────────────────────────
    // wiremock-based tests: exercise the real reqwest path through
    // `PhotosSession::post` to prove that CloudKit error bodies
    // actually end up on `HttpStatusError.body`. The unit-level tests
    // above only cover `truncate_body`; these tests close the loop
    // between "server returned a body" and "caller can read it".
    // ────────────────────────────────────────────────────────────────

    use wiremock::matchers::method as wm_method;
    use wiremock::{Mock, ResponseTemplate};

    #[cfg(all(unix, debug_assertions))]
    #[test]
    fn dump_files_are_private_in_existing_directory() {
        use std::os::unix::fs::PermissionsExt;

        if std::env::var_os("KEI_DUMP_PERMISSION_CHILD").is_some() {
            tokio::runtime::Runtime::new().unwrap().block_on(async {
                let server = wiremock::MockServer::start().await;
                Mock::given(wm_method("POST"))
                    .respond_with(
                        ResponseTemplate::new(200)
                            .set_body_json(serde_json::json!({"records": []})),
                    )
                    .mount(&server)
                    .await;
                let response =
                    PhotosSession::post(&reqwest::Client::new(), &server.uri(), "{}".into(), &[])
                        .await
                        .unwrap();
                assert_eq!(response, serde_json::json!({"records": []}));
            });
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        // Isolate process-wide umask and environment changes from parallel tests.
        let output = std::process::Command::new("sh")
            .args(["-c", "umask 022; exec \"$@\"", "sh"])
            .arg(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "icloud::photos::session::tests::dump_files_are_private_in_existing_directory",
                "--nocapture",
            ])
            .env("KEI_DUMP_PERMISSION_CHILD", "1")
            .env("KEI_REQUEST_DUMP_DIR", dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let files: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(files.len(), 2);
        for file in files {
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            let expected = if file.file_name().to_str().unwrap().contains(".req.") {
                "{}"
            } else {
                "{\"records\":[]}"
            };
            assert_eq!(std::fs::read_to_string(file.path()).unwrap(), expected);
        }
    }

    /// CloudKit can return 401 with
    /// `"no auth method found"` in the JSON body. A real reqwest client
    /// posting to a wiremock endpoint must surface that body on the
    /// resulting `HttpStatusError` so the library.rs mapping can log
    /// the account troubleshooting hint.
    #[tokio::test]
    async fn wiremock_401_preserves_body_in_http_status_error() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "wiremock_401_preserves_body_in_http_status_error",
        ) {
            return;
        }
        let server = crate::start_wiremock_or_skip!();
        let body = r#"{"serverErrorCode":"AUTHENTICATION_FAILED","reason":"no auth method found"}"#;
        Mock::given(wm_method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_string(body))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let err = PhotosSession::post(
            &client,
            &format!("{}/records/query", server.uri()),
            "{}".to_string(),
            &[],
        )
        .await
        .expect_err("401 must propagate as an error");
        let http_err = status(&err);
        assert_eq!(http_err.status, 401);
        let preserved = http_err
            .body
            .as_deref()
            .expect("401 body must be preserved for downstream auth diagnostics");
        assert!(
            preserved.contains("no auth method found"),
            "preserved body must include the CloudKit reason, got: {preserved}"
        );
    }

    /// A 503 body (transient error) is preserved too, so the retry
    /// path's warnings can include server-provided detail. Guards
    /// against a refactor that accidentally scopes body preservation
    /// to 401 only.
    #[tokio::test]
    async fn wiremock_5xx_preserves_body_in_http_status_error() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "wiremock_5xx_preserves_body_in_http_status_error",
        ) {
            return;
        }
        let server = crate::start_wiremock_or_skip!();
        Mock::given(wm_method("POST"))
            .respond_with(ResponseTemplate::new(503).set_body_string("service unavailable"))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let err = PhotosSession::post(
            &client,
            &format!("{}/records/query", server.uri()),
            "{}".to_string(),
            &[],
        )
        .await
        .expect_err("503 must propagate as an error");
        let http_err = status(&err);
        assert_eq!(http_err.status, 503);
        assert_eq!(http_err.body.as_deref(), Some("service unavailable"));
    }

    /// An empty error body yields `body: None`, not `Some("")`. Guards
    /// the downstream check `http_err.body.as_deref()` from having to
    /// special-case "" vs absent.
    #[tokio::test]
    async fn wiremock_empty_body_stays_none() {
        if crate::test_helpers::skip_if_loopback_bind_blocked("wiremock_empty_body_stays_none") {
            return;
        }
        let server = crate::start_wiremock_or_skip!();
        Mock::given(wm_method("POST"))
            .respond_with(ResponseTemplate::new(403)) // no body
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let err = PhotosSession::post(
            &client,
            &format!("{}/records/query", server.uri()),
            "{}".to_string(),
            &[],
        )
        .await
        .expect_err("403 must propagate");
        let http_err = status(&err);
        assert_eq!(http_err.status, 403);
        assert!(
            http_err.body.is_none(),
            "empty response body must be None, not Some(\"\"), got: {:?}",
            http_err.body
        );
    }

    /// HTTP 200 with a truncated / malformed JSON body must surface as an
    /// error, not a silently-empty parse. A silent parse would let a
    /// pathological CloudKit page pretend to be a valid zero-record
    /// response and halt enumeration prematurely.
    #[tokio::test]
    async fn wiremock_200_with_truncated_json_returns_error() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "wiremock_200_with_truncated_json_returns_error",
        ) {
            return;
        }
        let server = crate::start_wiremock_or_skip!();
        Mock::given(wm_method("POST"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("{\"records\": [{\"incomplete\""),
            )
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let result = PhotosSession::post(
            &client,
            &format!("{}/records/query", server.uri()),
            "{}".to_string(),
            &[],
        )
        .await;
        assert!(
            result.is_err(),
            "200 with malformed JSON body must be reported as an error, not a silent empty parse"
        );
    }

    /// `read_bounded_error_body` stops reading off the wire once it
    /// has `MAX_PRESERVED_BODY + 16` bytes, even if the server sent
    /// orders of magnitude more. A regression to `resp.text().await`
    /// would buffer the full body and fail this assertion. The
    /// existing `wiremock_oversized_body_is_truncated` test only
    /// proves the *output* is clipped (because `truncate_body` runs
    /// after the read), so it can't distinguish "streamed and stopped"
    /// from "buffered and trimmed".
    #[tokio::test]
    async fn read_bounded_error_body_caps_at_max_plus_grace() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "read_bounded_error_body_caps_at_max_plus_grace",
        ) {
            return;
        }
        let server = crate::start_wiremock_or_skip!();
        let huge = "x".repeat(64 * 1024);
        Mock::given(wm_method("POST"))
            .respond_with(ResponseTemplate::new(500).set_body_string(&huge))
            .mount(&server)
            .await;

        let resp = reqwest::Client::new()
            .post(format!("{}/records/query", server.uri()))
            .body("{}")
            .send()
            .await
            .expect("request");
        assert!(resp.status().is_server_error());

        let body = read_bounded_error_body(resp, "test").await;
        assert!(
            body.len() <= MAX_PRESERVED_BODY + 16,
            "streaming cap breached: body.len() = {}, cap = {}",
            body.len(),
            MAX_PRESERVED_BODY + 16
        );
    }

    /// An oversized body is truncated with the `…` marker so a
    /// pathological CloudKit response (HTML error page, stack trace)
    /// can't blow up the error path.
    #[tokio::test]
    async fn wiremock_oversized_body_is_truncated() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "wiremock_oversized_body_is_truncated",
        ) {
            return;
        }
        let server = crate::start_wiremock_or_skip!();
        let huge = "x".repeat(MAX_PRESERVED_BODY * 3);
        Mock::given(wm_method("POST"))
            .respond_with(ResponseTemplate::new(500).set_body_string(huge))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let err = PhotosSession::post(
            &client,
            &format!("{}/records/query", server.uri()),
            "{}".to_string(),
            &[],
        )
        .await
        .expect_err("500 must propagate");
        let http_err = status(&err);
        let preserved = http_err.body.as_deref().unwrap();
        assert!(
            preserved.ends_with('…'),
            "oversized body must be clipped with the truncation marker, got (len {}): {}",
            preserved.len(),
            preserved
        );
        assert!(
            preserved.len() <= MAX_PRESERVED_BODY + '…'.len_utf8(),
            "truncated body must stay under the cap plus the marker, got len {}",
            preserved.len()
        );
    }

    #[tokio::test]
    async fn retry_post_persistent_503_terminates_within_max_attempts() {
        struct Always503 {
            call_count: std::sync::atomic::AtomicU32,
        }

        #[async_trait::async_trait]
        impl PhotosSession for Always503 {
            async fn post(
                &self,
                _url: &str,
                _body: String,
                _headers: &[(&str, &str)],
            ) -> Result<Value, PhotosRequestError> {
                self.call_count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(serde_json::json!({
                    "serverErrorCode": "TRY_AGAIN_LATER",
                    "reason": "Service Unavailable"
                }))
            }

            fn clone_box(&self) -> Box<dyn PhotosSession> {
                panic!("not needed for test")
            }
        }

        let session = Always503 {
            call_count: std::sync::atomic::AtomicU32::new(0),
        };
        let config = RetryConfig {
            max_retries: 4,
            base_delay_secs: 0,
            max_delay_secs: 0,
        };

        let result = retry_post(&session, "https://example.com/api", "{}", &[], &config).await;
        assert!(result.is_err(), "persistent 503 must eventually fail");

        let err = result.unwrap_err();
        let ck_err = cloudkit(&err);
        assert!(
            ck_err.retryable,
            "final error must still be tagged retryable"
        );

        let total_calls = session.call_count.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            total_calls, 5,
            "must be exactly max_retries + 1 = 5 attempts, got {total_calls}"
        );
    }
}
