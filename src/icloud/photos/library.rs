use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use super::cloudkit::ZoneId;
use super::queries::encode_params;
use super::session::{PhotosRequestError, PhotosSession};
use crate::icloud::error::ICloudError;

/// CloudKit zone name for the user's own (non-shared) library.
pub(crate) const PRIMARY_ZONE_NAME: &str = "PrimarySync";

/// Prefix CloudKit uses for every shared-library zone name. Centralised so
/// library selector matching, the `{library}` truncation rule, and stub-library
/// constructors all classify zones the same way.
pub(crate) const SHARED_ZONE_PREFIX: &str = "SharedSync-";

/// True when `zone_name` is a CloudKit shared library (every name beginning
/// with [`SHARED_ZONE_PREFIX`]).
pub(crate) fn is_shared_zone(zone_name: &str) -> bool {
    zone_name.starts_with(SHARED_ZONE_PREFIX)
}
use crate::retry::RetryConfig;

/// Map typed CloudKit initialization failures to the library-level iCloud
/// contract consumed by sync orchestration.
fn map_library_init_error(error: &PhotosRequestError) -> ICloudError {
    match error {
        PhotosRequestError::CloudKit(ck) if ck.service_not_activated => {
            ICloudError::ServiceNotActivated {
                code: ck.code.to_string(),
                reason: ck.reason.to_string(),
            }
        }
        // HTTP 421: HTTP/2 connection routed to the wrong CloudKit
        // partition. Caller resets the pool and retries.
        PhotosRequestError::Status(http_err) if http_err.status == 421 => {
            ICloudError::MisdirectedRequest
        }
        // HTTP 401 / 403 both route through SessionExpired so the sync loop
        // re-auths. 401 is the classic stale-session signal; 403 has many
        // causes (rate limits, rotated routing cookies, and ADP edge cases not
        // caught by `i_cdp_enabled` or by CloudKit body errors handled above).
        // If the 403 truly is persistent ADP, AUTH_ERROR_THRESHOLD in the
        // download pipeline stops the sync rather than spamming retries.
        PhotosRequestError::Status(http_err)
            if http_err.status == 401 || http_err.status == 403 =>
        {
            log_cloudkit_auth_hint(http_err);
            ICloudError::SessionExpired {
                status: http_err.status,
            }
        }
        error if super::session::is_busy_request(error) => ICloudError::Busy(error.to_string()),
        PhotosRequestError::CloudKit(_)
        | PhotosRequestError::Status(_)
        | PhotosRequestError::Transport(_) => ICloudError::Connection(error.to_string()),
    }
}

fn log_cloudkit_auth_hint(http_err: &crate::icloud::photos::session::HttpStatusError) {
    if http_err.status != 401 {
        return;
    }
    let Some(body) = http_err.body.as_deref() else {
        return;
    };
    if body.contains("no auth method found") {
        tracing::warn!(
            "iCloud Photos refused the saved session (HTTP 401, no auth method found). \
             Sign in at icloud.com and accept any new terms or prompts, then run \
             `kei login` and try again. Security keys on your Apple ID can also cause \
             this (see issue #221)."
        );
    }
}

/// Why [`PhotoLibrary::check_indexing_once`] cannot tell whether indexing
/// finished: iCloud reported no state, or one kei does not know.
const INDEXING_UNREPORTED: &str =
    "iCloud did not say whether it has finished indexing the photo library";

/// What a stub library's indexing check answers.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StubIndexing {
    /// `FINISHED`.
    Finished,
    /// `RUNNING`.
    Running,
    /// A state kei does not recognize, as when iCloud says `FAILED`.
    Unavailable,
    /// The check itself fails, as when iCloud cannot be reached.
    CheckFails,
}

pub struct PhotoLibrary {
    #[cfg(test)]
    /// What the stub's indexing check answers; `None` asks the session.
    stub_indexing: Option<StubIndexing>,
    service_endpoint: Arc<str>,
    params: Arc<HashMap<String, Value>>,
    session: Box<dyn PhotosSession>,
    zone_id: Arc<ZoneId>,
    retry_config: RetryConfig,
}

impl Clone for PhotoLibrary {
    fn clone(&self) -> Self {
        Self {
            #[cfg(test)]
            stub_indexing: self.stub_indexing,
            service_endpoint: Arc::clone(&self.service_endpoint),
            params: Arc::clone(&self.params),
            session: self.session.clone_box(),
            zone_id: Arc::clone(&self.zone_id),
            retry_config: self.retry_config,
        }
    }
}

impl std::fmt::Debug for PhotoLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhotoLibrary")
            .field("service_endpoint", &self.service_endpoint)
            .finish_non_exhaustive()
    }
}

impl PhotoLibrary {
    /// A library kei has not asked iCloud about yet.
    pub(super) fn new(
        service_endpoint: String,
        params: Arc<HashMap<String, Value>>,
        session: Box<dyn PhotosSession>,
        zone_id: ZoneId,
        retry_config: RetryConfig,
    ) -> Self {
        Self {
            #[cfg(test)]
            stub_indexing: None,
            service_endpoint: Arc::from(service_endpoint),
            params,
            session,
            zone_id: Arc::new(zone_id),
            retry_config,
        }
    }

    /// Check that iCloud answers for this library.
    ///
    /// Each sync cycle reads the indexing state again and decides what waits
    /// for indexing, so only a failure to reach iCloud is an error here.
    pub(super) async fn check_reachable(&self) -> Result<(), ICloudError> {
        match self.check_indexing_once().await {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!("iCloud is still indexing this photo library");
            }
            Err(ICloudError::IndexingUnavailable(reason)) => {
                tracing::debug!(
                    reason,
                    "Loading the photo library without its indexing state"
                );
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Read iCloud's indexing state once: `true` for `FINISHED`, `false` for
    /// `RUNNING`. Any other state, or none, is `IndexingUnavailable`; the
    /// sync cycle then carries on as if indexing were finished (see
    /// `sync_core::indexing`).
    pub(crate) async fn check_indexing_once(&self) -> Result<bool, ICloudError> {
        #[cfg(test)]
        match self.stub_indexing {
            Some(StubIndexing::Finished) => return Ok(true),
            Some(StubIndexing::Running) => return Ok(false),
            Some(StubIndexing::Unavailable) => {
                return Err(ICloudError::IndexingUnavailable(INDEXING_UNREPORTED));
            }
            Some(StubIndexing::CheckFails) => {
                return Err(ICloudError::Connection(
                    "stub indexing check failed".to_owned(),
                ));
            }
            None => {}
        }
        let url = format!(
            "{}/records/query?{}",
            self.service_endpoint,
            encode_params(&self.params)
        );
        let body = json!({
            "query": {"recordType": "CheckIndexingState"},
            "zoneID": &*self.zone_id,
        });

        let response = super::session::retry_post(
            self.session.as_ref(),
            &url,
            &body.to_string(),
            &[("Content-type", "text/plain")],
            &self.retry_config,
        )
        .await
        .map_err(|e| map_library_init_error(&e))?;

        let query: super::cloudkit::QueryResponse =
            serde_json::from_value(response).map_err(|e| ICloudError::Connection(e.to_string()))?;
        let indexing_state = query
            .records
            .first()
            .and_then(|record| record.fields.pointer("/state/value"))
            .and_then(Value::as_str);
        match indexing_state {
            Some("FINISHED") => Ok(true),
            Some("RUNNING") => Ok(false),
            _ => Err(ICloudError::IndexingUnavailable(INDEXING_UNREPORTED)),
        }
    }

    /// Returns the zone name (e.g., "`PrimarySync`", "SharedSync-{UUID}").
    pub fn zone_name(&self) -> &str {
        &self.zone_id.zone_name
    }

    /// Build an endpoint URL for this library's database with its query parameters.
    pub(super) fn endpoint_url(&self, path: &str) -> String {
        format!(
            "{}/{path}?{}",
            self.service_endpoint,
            encode_params(&self.params)
        )
    }

    pub(super) fn session(&self) -> &dyn PhotosSession {
        self.session.as_ref()
    }

    pub(super) fn zone_id(&self) -> &ZoneId {
        &self.zone_id
    }

    pub(super) fn retry_config(&self) -> &RetryConfig {
        &self.retry_config
    }
}

#[cfg(test)]
impl PhotoLibrary {
    /// Test-only primary library that bypasses the indexing check.
    pub(crate) fn new_stub(session: Box<dyn PhotosSession>) -> Self {
        Self::new_stub_with_zone(session, PRIMARY_ZONE_NAME)
    }

    /// Make the stub's indexing check answer this.
    pub(crate) fn with_stub_indexing(mut self, indexing: StubIndexing) -> Self {
        self.stub_indexing = Some(indexing);
        self
    }

    /// [`Self::new_stub`] for another zone name.
    pub(crate) fn new_stub_with_zone(session: Box<dyn PhotosSession>, zone_name: &str) -> Self {
        Self {
            stub_indexing: Some(StubIndexing::Finished),
            service_endpoint: Arc::from("https://stub.example.com"),
            params: Arc::new(HashMap::new()),
            session,
            zone_id: Arc::new(ZoneId::named(zone_name)),
            retry_config: RetryConfig::default(),
        }
    }
}

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;

    fn http_status(status: u16) -> crate::icloud::photos::session::HttpStatusError {
        crate::icloud::photos::session::HttpStatusError {
            status,
            url: "https://p60-ckdatabasews.icloud.com/database".into(),
            retry_after: None,
            body: None,
        }
    }

    fn http_status_error(status: u16) -> PhotosRequestError {
        PhotosRequestError::Status(http_status(status))
    }

    #[test]
    fn map_library_init_error_maps_421_401_and_403_http_statuses() {
        assert!(
            matches!(
                map_library_init_error(&http_status_error(421)),
                ICloudError::MisdirectedRequest
            ),
            "421 should force the SRP/routing recovery path"
        );
        assert!(
            matches!(
                map_library_init_error(&http_status_error(401)),
                ICloudError::SessionExpired { status: 401 }
            ),
            "401 should invalidate the cached session"
        );
        assert!(
            matches!(
                map_library_init_error(&http_status_error(403)),
                ICloudError::SessionExpired { status: 403 }
            ),
            "403 should route through bounded reauth rather than ADP guessing"
        );
    }

    struct IndexingStateSession {
        response: Value,
    }

    #[async_trait::async_trait]
    impl PhotosSession for IndexingStateSession {
        async fn post(
            &self,
            _url: &str,
            _body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
            Ok(self.response.clone())
        }

        fn clone_box(&self) -> Box<dyn PhotosSession> {
            Box::new(IndexingStateSession {
                response: self.response.clone(),
            })
        }
    }

    /// Open the primary library over `session`, as startup does.
    async fn open(session: impl PhotosSession + 'static) -> Result<PhotoLibrary, ICloudError> {
        let library = PhotoLibrary::new(
            "https://example.com".into(),
            Arc::new(HashMap::new()),
            Box::new(session),
            ZoneId::named(PRIMARY_ZONE_NAME),
            RetryConfig {
                max_retries: 0,
                ..RetryConfig::default()
            },
        );
        library.check_reachable().await?;
        Ok(library)
    }

    #[tokio::test]
    async fn indexing_state_finished_initializes_library() {
        let lib = open(IndexingStateSession {
            response: json!({
                "records": [{"fields": {"state": {"value": "FINISHED"}}}]
            }),
        })
        .await
        .unwrap();

        assert_eq!(lib.zone_name(), "PrimarySync");
        assert!(lib.check_indexing_once().await.unwrap());
    }

    #[tokio::test]
    async fn indexing_state_running_still_loads_the_library() {
        let library = open(IndexingStateSession {
            response: json!({
                "records": [{"fields": {"state": {"value": "RUNNING"}}}]
            }),
        })
        .await
        .unwrap();
        assert!(!library.check_indexing_once().await.unwrap());
    }

    #[tokio::test]
    async fn indexing_state_missing_or_unknown_still_loads_the_library() {
        for response in [
            json!({"records": []}),
            json!({"records": [{"fields": {"state": {"value": "PAUSED"}}}]}),
        ] {
            let library = open(IndexingStateSession { response }).await.unwrap();
            assert!(matches!(
                library.check_indexing_once().await,
                Err(ICloudError::IndexingUnavailable(_))
            ));
        }
    }

    /// Stub that returns an HTTP 403 error (the typed error produced by `PhotosSession::post`).
    struct Forbidden403Session;

    #[async_trait::async_trait]
    impl PhotosSession for Forbidden403Session {
        async fn post(
            &self,
            _url: &str,
            _body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
            Err(crate::icloud::photos::session::HttpStatusError {
                status: 403,
                url: "https://p60-ckdatabasews.icloud.com/database/1/com.apple.photos.cloud/production/private/records/query".into(),
                retry_after: None,
                body: None,
            }.into())
        }

        fn clone_box(&self) -> Box<dyn PhotosSession> {
            Box::new(Forbidden403Session)
        }
    }

    #[tokio::test]
    async fn http_403_maps_to_session_expired() {
        // Bare HTTP 403 (without a CloudKit body error) has too many causes
        // to assume ADP. Route it through SessionExpired so the sync loop
        // re-authenticates once; genuine ADP is surfaced via `i_cdp_enabled`
        // before we reach CloudKit, and CloudKit-body errors (ZONE_NOT_FOUND,
        // ACCESS_DENIED) still map to ServiceNotActivated via `service_not_activated`.
        let err = open(Forbidden403Session).await.unwrap_err();

        assert!(
            matches!(err, ICloudError::SessionExpired { status: 403 }),
            "expected SessionExpired {{ 403 }} so the message tracks the actual status, got: {err:?}"
        );
        assert!(
            err.to_string().contains("HTTP 403"),
            "display must mention HTTP 403, got: {err}"
        );
    }

    /// Stub whose CloudKit body reports an `ACCESS_DENIED` service error.
    /// These are the ADP-class signals; they should still produce a clear
    /// `ServiceNotActivated` error with the ADP guidance message.
    struct AccessDeniedBodySession;

    #[async_trait::async_trait]
    impl PhotosSession for AccessDeniedBodySession {
        async fn post(
            &self,
            _url: &str,
            _body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
            Ok(json!({
                "serverErrorCode": "ACCESS_DENIED",
                "reason": "private db access disabled for this account",
            }))
        }

        fn clone_box(&self) -> Box<dyn PhotosSession> {
            Box::new(AccessDeniedBodySession)
        }
    }

    #[tokio::test]
    async fn cloudkit_access_denied_still_maps_to_service_not_activated() {
        let err = open(AccessDeniedBodySession).await.unwrap_err();

        assert!(
            matches!(err, ICloudError::ServiceNotActivated { .. }),
            "ADP body signal must still surface ServiceNotActivated, got: {err:?}"
        );
        let display = err.to_string();
        assert!(
            display.contains("Advanced Data Protection"),
            "expected ADP guidance, got: {display}"
        );
    }

    /// Stub that returns HTTP 401, the signature of a stale cached session
    /// surviving the 421 auth-cache fallback.
    struct Unauthorized401Session;

    #[async_trait::async_trait]
    impl PhotosSession for Unauthorized401Session {
        async fn post(
            &self,
            _url: &str,
            _body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
            Err(crate::icloud::photos::session::HttpStatusError {
                status: 401,
                url: "https://p60-ckdatabasews.icloud.com/database/1/com.apple.photos.cloud/production/private/records/query".into(),
                retry_after: None,
                body: None,
            }.into())
        }

        fn clone_box(&self) -> Box<dyn PhotosSession> {
            Box::new(Unauthorized401Session)
        }
    }

    struct NoAuthMethodFoundSession(u16);

    #[async_trait::async_trait]
    impl PhotosSession for NoAuthMethodFoundSession {
        async fn post(
            &self,
            _url: &str,
            _body: String,
            _headers: &[(&str, &str)],
        ) -> Result<Value, crate::icloud::photos::session::PhotosRequestError> {
            Err(crate::icloud::photos::session::HttpStatusError {
                status: self.0,
                url: "https://example.com/private-url-marker".into(),
                retry_after: None,
                body: Some(
                    r#"{"serverErrorCode":"AUTHENTICATION_FAILED","reason":"no auth method found","requestId":"private-body-marker"}"#
                        .into(),
                ),
            }.into())
        }

        fn clone_box(&self) -> Box<dyn PhotosSession> {
            Box::new(NoAuthMethodFoundSession(self.0))
        }
    }

    #[tracing_test::traced_test]
    #[tokio::test]
    async fn http_401_no_auth_method_found_still_maps_to_session_expired() {
        let err = open(NoAuthMethodFoundSession(401)).await.unwrap_err();

        assert!(
            matches!(err, ICloudError::SessionExpired { status: 401 }),
            "the hint must preserve session recovery, got: {err:?}"
        );
        assert!(logs_contain("no auth method found"));
        assert!(logs_contain("HTTP 401"));
        assert!(logs_contain(
            "Sign in at icloud.com and accept any new terms or prompts"
        ));
        assert!(logs_contain("then run `kei login` and try again"));
        assert!(logs_contain("Security keys on your Apple ID"));
        assert!(!logs_contain("private-body-marker"));
        assert!(!logs_contain("private-url-marker"));
    }

    #[tracing_test::traced_test]
    #[tokio::test]
    async fn http_403_no_auth_method_found_does_not_log_auth_hint() {
        let err = open(NoAuthMethodFoundSession(403)).await.unwrap_err();

        assert!(matches!(err, ICloudError::SessionExpired { status: 403 }));
        assert!(!logs_contain("Sign in at icloud.com"));
        assert!(!logs_contain("Security keys on your Apple ID"));
    }

    #[tracing_test::traced_test]
    #[tokio::test]
    async fn http_401_without_matching_body_does_not_log_auth_hint() {
        let err = open(Unauthorized401Session).await.unwrap_err();

        assert!(matches!(err, ICloudError::SessionExpired { status: 401 }));
        assert!(!logs_contain("Sign in at icloud.com"));
        assert!(!logs_contain("Security keys on your Apple ID"));
    }

    // ── fetch_folders pagination (CF-1, 2026-05-03 robustness review) ────
    //
    // Apple's CloudKit `records/query` endpoint defaults to
    // resultsLimit=200 and returns a `continuationMarker` when more
    // records exist. Before the fix, `fetch_folders` issued a single
    // POST and trusted the response was complete — users with >200 user
    // albums silently lost the tail. Tail-album members would route
    // into the unfiled pass instead of `{album}` paths, and
    // `--album all !TailAlbum` would bail "Excluded album not found"
    // even though the album exists in iCloud.
}
