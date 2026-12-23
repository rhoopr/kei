#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Sign-in limits and recovery at start-up and library discovery.

use super::*;

#[tokio::test]
async fn reauth_cycle_limit_stops_before_authentication_and_keeps_session_lock() {
    let (dir, shared_session) = make_shared_session_for_run_cycle().await;
    let mut config = make_run_cycle_config();
    config.auth.cookie_directory = dir.path().to_path_buf();
    let password_provider: crate::password::PasswordProvider =
        std::sync::Arc::new(|| panic!("reauth limit must stop before password resolution"));
    let notifier = crate::notifications::Notifier::new(None);
    let mut attempts = super::super::MAX_REAUTH_ATTEMPTS - 1;

    let error = super::super::recover_expired_cycle(
        &shared_session,
        &config,
        &password_provider,
        &notifier,
        &mut attempts,
        crate::InputMode::NoInput,
    )
    .await
    .expect_err("exhausted recovery budget must stop the sync loop");

    assert_eq!(attempts, super::super::MAX_REAUTH_ATTEMPTS);
    assert_eq!(
        error.to_string(),
        format!(
            "Your iCloud session expired and kei could not refresh it after {} attempts. Run `kei login` and try again.",
            super::super::MAX_REAUTH_ATTEMPTS
        )
    );
    let lock_error =
        auth::session::Session::new(dir.path(), "test@example.com", "https://example.com", None)
            .await
            .expect_err("stopping at the limit must retain the existing session lock");
    assert!(
        lock_error
            .auth_error()
            .is_some_and(auth::error::AuthError::is_lock_contention)
    );
}

#[tokio::test]
async fn unknown_indexing_state_does_not_hold_up_discovery() {
    use wiremock::matchers::path_regex;
    use wiremock::{Mock, ResponseTemplate};

    let server =
        crate::start_wiremock_or_skip!("unknown_indexing_state_does_not_hold_up_discovery");
    let directory = tempfile::tempdir().unwrap();
    let base = server.uri();
    let username = "startup@example.invalid";
    let data = synthetic_cloudkit_auth_account(&base, "fixture");
    tokio::fs::write(
        auth::session_file_path(directory.path(), username, "com"),
        br#"{"session_token":"fixture"}"#,
    )
    .await
    .unwrap();
    let session =
        auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
            .await
            .unwrap();
    session.save_validation_cache(&data).await;
    // Every readiness probe gets a state kei does not know. Discovery
    // still finishes in one pass; each cycle decides what waits.
    Mock::given(path_regex("/private/records/query$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"records":[{"fields":{"state":{"value":"UNKNOWN"}}}]}),
        ))
        .mount(&server)
        .await;
    Mock::given(path_regex("/private/zones/list$")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"zones":[{"zoneID":{"zoneName":"PrimarySync","ownerRecordName":"_defaultOwner"}}]}))).expect(1).mount(&server).await;
    Mock::given(path_regex("/shared/zones/list$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"zones":[]})))
        .expect(1)
        .mount(&server)
        .await;
    let mut config = make_run_cycle_config();
    config.auth.username = username.to_owned();
    config.auth.cookie_directory = directory.path().to_owned();
    config.watch.interval = None;
    let password_provider: crate::password::PasswordProvider =
        std::sync::Arc::new(|| panic!("indexing must not invalidate credentials"));
    let notifier = crate::notifications::Notifier::new(None);
    let initialize = crate::auth::endpoints::with_test_endpoint(
        &base,
        Box::pin(super::super::initialize_libraries(
            auth::AuthResult {
                session,
                data: data.clone(),
                requires_2fa: false,
            },
            crate::retry::RetryConfig::default(),
            &config,
            &password_provider,
            &notifier,
            crate::InputMode::NoInput,
        )),
    );
    let (_, mut service, selected) = initialize.await.unwrap();
    assert_eq!(selected.len(), 1);
    assert!(selected[0].is_qualified_private_primary());
    let libraries = service.all_libraries().await.unwrap();
    let [primary] = libraries.as_slice() else {
        panic!("expected a single published library");
    };
    assert!(primary.is_qualified_private_primary());
    server.verify().await;
}

/// A saved session that works ends a wait for a code an earlier run
/// recorded. When iCloud is then too busy to open the library, at either
/// request that can refuse it, kei exits 6 without asking for a bug report.
#[tokio::test]
async fn a_busy_icloud_at_library_discovery_exits_6_after_the_code_wait_ends() {
    use wiremock::matchers::path_regex;
    use wiremock::{Mock, ResponseTemplate};

    for busy_path in ["/private/zones/list$", "/private/records/query$"] {
        let server = crate::start_wiremock_or_skip!(
            "a_busy_icloud_at_library_discovery_exits_6_after_the_code_wait_ends"
        );
        let directory = tempfile::tempdir().unwrap();
        let username = "busy@example.invalid";
        let base = server.uri();
        let data = synthetic_cloudkit_auth_account(&base, "synthetic-principal-a");
        tokio::fs::write(
            auth::session_file_path(directory.path(), username, "com"),
            br#"{"session_token":"fixture"}"#,
        )
        .await
        .unwrap();
        let session =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .unwrap();
        session.save_validation_cache(&data).await;
        drop(session);
        Mock::given(path_regex(busy_path))
            .respond_with(ResponseTemplate::new(503))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(path_regex("/zones/list$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"zones":[{"zoneID":{"zoneName":"PrimarySync","ownerRecordName":"_defaultOwner"}}]})))
            .mount(&server)
            .await;
        Mock::given(path_regex("/records/query$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"records":[{"fields":{"state":{"value":"FINISHED"}}}]}),
            ))
            .mount(&server)
            .await;

        let mut config = make_run_cycle_config();
        config.auth.username = username.to_owned();
        config.auth.cookie_directory = directory.path().to_owned();
        config.watch.interval = None;
        let password_provider: crate::password::PasswordProvider =
            std::sync::Arc::new(|| panic!("the saved session is enough"));
        crate::health::Health::load(directory.path())
            .await
            .record_code_wait("Run `kei login get-code`.")
            .await;
        let notifier = crate::notifications::Notifier::new(None)
            .with_health(crate::health::Health::load(directory.path()).await);
        let no_retries = crate::retry::RetryConfig {
            max_retries: 0,
            base_delay_secs: 0,
            max_delay_secs: 0,
        };

        let startup = crate::auth::endpoints::with_test_endpoint(
            &base,
            Box::pin(async {
                let signed_in = super::super::authenticate_initial_session(
                    &config,
                    &password_provider,
                    &notifier,
                    crate::InputMode::NoInput,
                )
                .await?;
                super::super::initialize_libraries(
                    signed_in,
                    no_retries,
                    &config,
                    &password_provider,
                    &notifier,
                    crate::InputMode::NoInput,
                )
                .await
                .map(|_| ())
            }),
        );
        let error = startup.await.unwrap_err();

        let class = crate::classify_exit_error(&error);
        assert_eq!(class.exit_code(), 6, "{busy_path}: {error:#}");
        assert!(!class.should_suggest_diagnostics());
        assert!(error.to_string().contains("Run kei again later"));
        let health: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.path().join("health.json")).unwrap())
                .unwrap();
        assert_eq!(health["consecutive_failures"], 0, "{health}");
        assert_eq!(health["last_error"], serde_json::Value::Null, "{health}");
    }
}

#[tokio::test]
async fn no_auth_method_found_recovers_once_then_terminates_without_acceptance_or_reset() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = crate::start_wiremock_or_skip!(
        "no_auth_method_found_recovers_once_then_terminates_without_acceptance_or_reset"
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let username = "cloudkit-auth-recovery@example.invalid";
    let mock_base = server.uri();
    let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");

    let session_path = auth::session_file_path(directory.path(), username, "com");
    tokio::fs::write(
        &session_path,
        serde_json::to_vec(&serde_json::json!({
            "session_token": "synthetic-session-token",
            "trust_token": "synthetic-trust-token",
            "client_id": "synthetic-client",
        }))
        .expect("session json"),
    )
    .await
    .expect("persisted session");

    // A fresh cache would let persisted authentication skip accountLogin.
    // Recovery must clear it, then replace it with the validated account.
    let stale_cache = auth::responses::ValidationCache {
        validated_at: crate::dates::now_unix_seconds(),
        account_data: synthetic_cloudkit_auth_account(&mock_base, "stale-cache-principal"),
    };
    let cache_path = auth::validation_cache_file_path(directory.path(), username, "com");
    tokio::fs::write(
        &cache_path,
        serde_json::to_vec(&stale_cache).expect("cache json"),
    )
    .await
    .expect("stale validation cache");

    let owner = crate::account::AccountOwner::authenticated(username, "com", &account_data)
        .expect("account owner");
    let db = core_state(directory.path(), username, &owner).await;
    db.set_kv("sync_token:PrimarySync", "seeded-cursor")
        .await
        .expect("seed cursor");
    db.set_kv("pending_sync_token:epoch:PrimarySync", "seeded-debt")
        .await
        .expect("seed debt");
    drop(db);
    let media = directory.path().join("seeded.jpg");
    tokio::fs::write(&media, b"synthetic seeded media")
        .await
        .expect("seed media");

    let mut session =
        auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
            .await
            .expect("initial session");

    let mut config = make_run_cycle_config();
    config.download.directory = directory.path().to_path_buf();
    config.auth.cookie_directory = directory.path().to_path_buf();
    config.auth.username = username.to_string();
    config.auth.domain = crate::types::Domain::Com;
    config.runtime.dry_run = false;
    let password_provider: crate::password::PasswordProvider =
        std::sync::Arc::new(|| panic!("persisted-session recovery must not request a password"));
    let notifier = crate::notifications::Notifier::new(None);

    let login_body = serde_json::to_value(&account_data).expect("login body");
    let unauthorized = serde_json::json!({
        "serverErrorCode": "AUTHENTICATION_FAILED",
        "reason": "no auth method found",
    });
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&login_body))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(
            "/database/1/com.apple.photos.cloud/production/private/records/query",
        ))
        .respond_with(ResponseTemplate::new(401).set_body_json(&unauthorized))
        .mount(&server)
        .await;

    let initial_data = auth::twofa::authenticate_with_token(
        &mut session,
        &auth::endpoints::Endpoints::for_test_base(&mock_base),
    )
    .await
    .expect("initial account login");
    let result = Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::initialize_libraries(
            auth::AuthResult {
                session,
                data: initial_data,
                requires_2fa: false,
            },
            crate::retry::RetryConfig {
                max_retries: 0,
                base_delay_secs: 0,
                max_delay_secs: 0,
            },
            &config,
            &password_provider,
            &notifier,
            crate::InputMode::NoInput,
        ),
    ))
    .await;

    let error = result.expect_err("a second CloudKit 401 must terminate initialization");
    assert!(
        error
            .downcast_ref::<crate::icloud::error::ICloudError>()
            .is_some_and(|error| matches!(
                error,
                crate::icloud::error::ICloudError::SessionExpired { status: 401 }
            )),
        "expected terminal SessionExpired(401), got: {error:#}"
    );

    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    let cloudkit_init = "/database/1/com.apple.photos.cloud/production/private/records/query";
    assert_eq!(
        paths,
        [
            "/setup/ws/1/accountLogin",
            cloudkit_init,
            "/setup/ws/1/validate",
            "/setup/ws/1/accountLogin",
            cloudkit_init,
        ],
        "expected exactly one recovery and no agreement request"
    );
    for request in &requests {
        let body = String::from_utf8_lossy(&request.body).to_ascii_lowercase();
        assert!(
            !body.contains("terms") && !body.contains("agreement") && !body.contains("accept"),
            "recovery must not send an agreement acceptance request"
        );
    }

    let recovered_cache: auth::responses::ValidationCache = serde_json::from_slice(
        &tokio::fs::read(&cache_path)
            .await
            .expect("recovered validation cache"),
    )
    .expect("cache json");
    assert!(
        recovered_cache.validated_at >= stale_cache.validated_at,
        "the recovered validation cache must not predate the stale cache"
    );
    assert_eq!(
        recovered_cache
            .account_data
            .ds_info
            .as_ref()
            .and_then(|info| info.dsid.as_deref()),
        Some("synthetic-principal-a"),
        "the successful persisted login must replace the stale cache"
    );

    let reopened = core_state(directory.path(), username, &owner).await;
    assert_eq!(
        reopened
            .get_kv("sync_token:PrimarySync")
            .await
            .expect("cursor")
            .as_deref(),
        Some("seeded-cursor")
    );
    assert_eq!(
        reopened
            .get_kv("pending_sync_token:epoch:PrimarySync")
            .await
            .expect("debt")
            .as_deref(),
        Some("seeded-debt")
    );
    assert_eq!(
        tokio::fs::read(&media).await.expect("media"),
        b"synthetic seeded media"
    );
}
