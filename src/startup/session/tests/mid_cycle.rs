#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Signing in again when iCloud rejects the session during a cycle.

use super::*;

/// Mid-cycle expiry goes through the same `reauthenticate` path as the
/// startup test above: the stale validation cache is dropped, Apple
/// checks the saved session (`/validate`, then `/accountLogin`), no
/// password is read, and saved positions, owed work and media stay as
/// they were. The new session replaces the old one in place and holds
/// the account lock.
#[tokio::test]
async fn mid_cycle_expiry_recovers_through_the_startup_path_without_resetting_state() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = crate::start_wiremock_or_skip!(
        "mid_cycle_expiry_recovers_through_the_startup_path_without_resetting_state"
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let username = "mid-cycle-recovery@example.invalid";
    let mock_base = server.uri();
    let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");

    tokio::fs::write(
        auth::session_file_path(directory.path(), username, "com"),
        serde_json::to_vec(&serde_json::json!({
            "session_token": "synthetic-session-token",
            "trust_token": "synthetic-trust-token",
            "client_id": "synthetic-client",
        }))
        .expect("session json"),
    )
    .await
    .expect("persisted session");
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

    let owner =
        crate::state::db::account::AccountOwner::authenticated(username, "com", &account_data)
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
            .expect("cycle session");
    session.bind_principal(&account_data, None).unwrap();
    let principal = session.principal().map(str::to_owned);
    let generation = session.generation();
    let shared_session: auth::SharedSession =
        std::sync::Arc::new(tokio::sync::RwLock::new(session));

    let mut config = make_run_cycle_config();
    config.download.directory = directory.path().to_path_buf();
    config.auth.cookie_directory = directory.path().to_path_buf();
    config.auth.username = username.to_string();
    config.auth.domain = crate::types::Domain::Com;
    config.runtime.dry_run = false;
    let password_provider: crate::password::PasswordProvider =
        std::sync::Arc::new(|| panic!("persisted-session recovery must not request a password"));
    let notifier = crate::notifications::Notifier::new(None);

    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::to_value(&account_data).expect("login body")),
        )
        .mount(&server)
        .await;

    let mut attempts = 0;
    Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::recover_expired_cycle(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            &mut attempts,
            crate::InputMode::NoInput,
        ),
    ))
    .await
    .expect("mid-cycle recovery");
    assert_eq!(attempts, 1);

    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(
        paths,
        ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"],
        "mid-cycle recovery must take the same persisted-session path as startup"
    );
    let recovered_cache: auth::responses::ValidationCache = serde_json::from_slice(
        &tokio::fs::read(&cache_path)
            .await
            .expect("recovered validation cache"),
    )
    .expect("cache json");
    assert_eq!(
        recovered_cache
            .account_data
            .ds_info
            .as_ref()
            .and_then(|info| info.dsid.as_deref()),
        Some("synthetic-principal-a"),
    );

    let recovered = shared_session.read().await;
    assert_eq!(recovered.principal(), principal.as_deref());
    assert_eq!(recovered.generation(), generation);
    let lock_error =
        auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
            .await
            .expect_err("the recovered session must hold the account lock");
    assert!(
        lock_error
            .downcast_ref::<auth::error::AuthError>()
            .is_some_and(auth::error::AuthError::is_lock_contention)
    );
    drop(recovered);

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

/// When the saved session also fails mid-cycle, recovery strips the
/// session's routing state (keeping the trust token, so 2FA is usually
/// skipped) and signs in with the password, as startup does.
#[tokio::test]
async fn mid_cycle_expiry_falls_back_to_srp_after_stripping_routing_state() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = crate::start_wiremock_or_skip!(
        "mid_cycle_expiry_falls_back_to_srp_after_stripping_routing_state"
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let username = "mid-cycle-srp@example.invalid";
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

    let mut session =
        auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
            .await
            .expect("cycle session");
    session.bind_principal(&account_data, None).unwrap();
    let shared_session: auth::SharedSession =
        std::sync::Arc::new(tokio::sync::RwLock::new(session));

    let mut config = make_run_cycle_config();
    config.auth.cookie_directory = directory.path().to_path_buf();
    config.auth.username = username.to_string();
    config.auth.domain = crate::types::Domain::Com;
    config.runtime.dry_run = false;
    let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&password_requests);
    // No password: SRP stops before any network request, which is
    // enough to show recovery reached it.
    let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        None
    });
    let notifier = crate::notifications::Notifier::new(None);

    for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
            .mount(&server)
            .await;
    }

    let mut attempts = 0;
    let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::recover_expired_cycle(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            &mut attempts,
            crate::InputMode::NoInput,
        ),
    ))
    .await
    .expect_err("recovery without a password must fail");
    assert!(
        error
            .downcast_ref::<auth::error::AuthError>()
            .is_some_and(|error| matches!(error, auth::error::AuthError::FailedLogin(_))),
        "expected FailedLogin, got: {error:#}"
    );

    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(
        paths,
        ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"],
        "after stripping, the session token is gone, so only SRP remains"
    );
    assert_eq!(
        password_requests.load(Ordering::SeqCst),
        2,
        "the saved-session attempt and the attempt after stripping both reach SRP"
    );
    let stripped: std::collections::HashMap<String, String> =
        serde_json::from_slice(&tokio::fs::read(&session_path).await.expect("session"))
            .expect("session json");
    assert!(!stripped.contains_key("session_token"));
    assert_eq!(
        stripped.get("trust_token").map(String::as_str),
        Some("synthetic-trust-token")
    );
}

/// #1262: when the saved-session attempt already discarded the session
/// and signed in again from a clean state, its error stands. Sync must not
/// strip with the generation from before, which reported "reset while
/// idle", nor try the password a third time.
#[tokio::test]
async fn mid_cycle_reauth_after_a_clean_retry_reports_its_error() {
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server =
        crate::start_wiremock_or_skip!("mid_cycle_reauth_after_a_clean_retry_reports_its_error");
    let directory = tempfile::tempdir().expect("tempdir");
    let username = "mid-cycle-clean@example.invalid";
    let mock_base = server.uri();
    let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");
    tokio::fs::write(
        auth::session_file_path(directory.path(), username, "com"),
        serde_json::to_vec(&serde_json::json!({
            "session_token": "synthetic-session-token",
            "trust_token": "synthetic-trust-token",
            "client_id": "synthetic-client",
        }))
        .expect("session json"),
    )
    .await
    .expect("persisted session");

    let mut session =
        auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
            .await
            .expect("cycle session");
    session.bind_principal(&account_data, None).unwrap();
    let shared_session: auth::SharedSession =
        std::sync::Arc::new(tokio::sync::RwLock::new(session));

    let mut config = make_run_cycle_config();
    config.auth.cookie_directory = directory.path().to_path_buf();
    config.auth.username = username.to_string();
    config.auth.domain = crate::types::Domain::Com;
    config.runtime.dry_run = false;
    let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&password_requests);
    let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some(secrecy::SecretString::from("wrong-password"))
    });
    let notifier = crate::notifications::Notifier::new(None);

    for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
            .mount(&server)
            .await;
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/init"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "salt": b64.encode(b"salt1234"),
            "b": b64.encode([2u8]),
            "c": "challenge-token",
            "iteration": 1,
            "protocol": "s2k"
        })))
        .mount(&server)
        .await;
    // The saved trust token draws -20283; without it, the password is wrong.
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/complete"))
        .and(body_string_contains("synthetic-trust-token"))
        .respond_with(ResponseTemplate::new(401).set_body_string(
            r#"{"serviceErrors":[{"code":"-20283","message":"Check the account information you entered and try again."}]}"#,
        ))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/complete"))
        .respond_with(ResponseTemplate::new(401).set_body_string(
            r#"{"serviceErrors":[{"code":"-20101","message":"Your Apple Account or password was incorrect."}]}"#,
        ))
        .mount(&server)
        .await;

    let mut attempts = 0;
    let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::recover_expired_cycle(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            &mut attempts,
            crate::InputMode::NoInput,
        ),
    ))
    .await
    .expect_err("a wrong password must fail");

    assert!(
        matches!(
            error.downcast_ref::<auth::error::AuthError>(),
            Some(auth::error::AuthError::TerminalAppleAuth { .. })
        ),
        "expected the wrong-password error, got: {error:#}"
    );
    let requests = server.received_requests().await.expect("requests");
    let completes = requests
        .iter()
        .filter(|request| request.url.path() == "/appleauth/auth/signin/complete")
        .count();
    assert_eq!(
        completes, 2,
        "the stale attempt and one clean retry, no third"
    );
    assert_eq!(password_requests.load(Ordering::SeqCst), 1);
}

/// Writes a saved session with a session token and trust token, and
/// returns the cycle's shared session and a config pointing at it.
async fn saved_session_for_recovery(
    directory: &std::path::Path,
    username: &str,
    mock_base: &str,
) -> (
    auth::SharedSession,
    crate::config::Config,
    std::path::PathBuf,
) {
    let account_data = synthetic_cloudkit_auth_account(mock_base, "synthetic-principal-a");
    let session_path = auth::session_file_path(directory, username, "com");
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
    let mut session =
        auth::session::Session::new(directory, username, "https://www.icloud.com", None)
            .await
            .expect("cycle session");
    session.bind_principal(&account_data, None).unwrap();
    let shared_session: auth::SharedSession =
        std::sync::Arc::new(tokio::sync::RwLock::new(session));
    let mut config = make_run_cycle_config();
    config.auth.cookie_directory = directory.to_path_buf();
    config.auth.username = username.to_string();
    config.auth.domain = crate::types::Domain::Com;
    config.runtime.dry_run = false;
    (shared_session, config, session_path)
}

fn saved_session_token(session_path: &std::path::Path) -> Option<String> {
    let saved: std::collections::HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(session_path).expect("session"))
            .expect("session json");
    saved.get("session_token").cloned()
}

/// When Apple is busy at the check between watch-mode syncs, kei says
/// the check failed, not that a sign-in failed, and runs the sync with
/// the saved session.
#[tokio::test]
async fn watch_check_while_apple_is_busy_keeps_the_session_without_signing_in() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = crate::start_wiremock_or_skip!(
        "watch_check_while_apple_is_busy_keeps_the_session_without_signing_in"
    );
    let directory = tempfile::tempdir().expect("tempdir");
    let mock_base = server.uri();
    let (shared_session, config, session_path) =
        saved_session_for_recovery(directory.path(), "watch-busy@example.invalid", &mock_base)
            .await;
    let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&password_requests);
    let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some(secrecy::SecretString::from("password"))
    });
    let notifier = crate::notifications::Notifier::new(None);
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(503).set_body_string("{}"))
        .mount(&server)
        .await;
    let (capture, _guard) = crate::test_helpers::TracingCapture::install();

    Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::reacquire_session(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            crate::InputMode::NoInput,
        ),
    ))
    .await
    .expect("a busy Apple does not stop watch mode");

    assert!(
        capture.contains_event(|event| event.level == tracing::Level::WARN
            && event.message().is_some_and(
                |message| message.starts_with("Could not check the saved iCloud session")
            )
            && event
                .field("error")
                .is_some_and(|error| error.contains("busy"))),
        "{:?}",
        capture.events()
    );
    assert!(
        !capture.contains_event(|event| event
            .message()
            .is_some_and(|message| message.contains("Could not sign in again"))),
        "{:?}",
        capture.events()
    );
    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(paths, ["/setup/ws/1/validate"]);
    assert_eq!(password_requests.load(Ordering::SeqCst), 0);
    assert_eq!(
        saved_session_token(&session_path).as_deref(),
        Some("synthetic-session-token")
    );
}

/// A wrong password is rejected the same way on a second try, and each
/// try counts toward Apple's lockout. Recovery must send it once.
#[tokio::test]
async fn mid_cycle_reauth_sends_a_rejected_password_once() {
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = crate::start_wiremock_or_skip!("mid_cycle_reauth_sends_a_rejected_password_once");
    let directory = tempfile::tempdir().expect("tempdir");
    let mock_base = server.uri();
    let (shared_session, config, session_path) = saved_session_for_recovery(
        directory.path(),
        "rejected-password@example.invalid",
        &mock_base,
    )
    .await;
    let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&password_requests);
    let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some(secrecy::SecretString::from("old-password"))
    });
    let notifier = crate::notifications::Notifier::new(None);

    for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
            .mount(&server)
            .await;
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/init"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "salt": b64.encode(b"salt1234"),
            "b": b64.encode([2u8]),
            "c": "challenge-token",
            "iteration": 1,
            "protocol": "s2k"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/complete"))
        .respond_with(ResponseTemplate::new(401).set_body_string(
            r#"{"serviceErrors":[{"code":"-20101","message":"Your Apple Account or password was incorrect."}]}"#,
        ))
        .mount(&server)
        .await;

    let mut attempts = 0;
    let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::recover_expired_cycle(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            &mut attempts,
            crate::InputMode::NoInput,
        ),
    ))
    .await
    .expect_err("a wrong password must fail");

    assert!(
        matches!(
            error.downcast_ref::<auth::error::AuthError>(),
            Some(auth::error::AuthError::TerminalAppleAuth { .. })
        ),
        "expected the wrong-password error, got: {error:#}"
    );
    let requests = server.received_requests().await.expect("requests");
    let completes = requests
        .iter()
        .filter(|request| request.url.path() == "/appleauth/auth/signin/complete")
        .count();
    assert_eq!(completes, 1, "the rejected password is sent once");
    assert_eq!(password_requests.load(Ordering::SeqCst), 1);
    assert_eq!(
        saved_session_token(&session_path).as_deref(),
        Some("synthetic-session-token"),
        "the saved session is not stripped for a wrong password"
    );
}

/// When Apple's sign-in service is busy, recovery stops instead of
/// stripping the saved session and signing in with the password.
#[tokio::test]
async fn mid_cycle_reauth_stops_while_apple_is_busy() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let server = crate::start_wiremock_or_skip!("mid_cycle_reauth_stops_while_apple_is_busy");
    let directory = tempfile::tempdir().expect("tempdir");
    let mock_base = server.uri();
    let (shared_session, config, session_path) =
        saved_session_for_recovery(directory.path(), "busy@example.invalid", &mock_base).await;
    let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&password_requests);
    let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some(secrecy::SecretString::from("password"))
    });
    let notifier = crate::notifications::Notifier::new(None);

    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(503).set_body_string("{}"))
        .mount(&server)
        .await;

    let mut attempts = 0;
    let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
        &mock_base,
        super::super::recover_expired_cycle(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            &mut attempts,
            crate::InputMode::NoInput,
        ),
    ))
    .await
    .expect_err("a busy Apple must fail recovery");

    assert_eq!(
        classify_auth_error(&error),
        AuthErrorClass::AppleBusy,
        "got: {error:#}"
    );
    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(paths, ["/setup/ws/1/validate"], "no password sign-in");
    assert_eq!(password_requests.load(Ordering::SeqCst), 0);
    assert_eq!(
        saved_session_token(&session_path).as_deref(),
        Some("synthetic-session-token"),
        "the saved session is kept for the next attempt"
    );
}
