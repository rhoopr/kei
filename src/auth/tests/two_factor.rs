#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Two-factor prompts, push codes and new code requests.

use super::*;

#[tokio::test]
async fn two_factor_required_carries_session_generation() {
    let cookies = tempfile::tempdir().expect("tempdir");
    let session = Session::new(
        cookies.path(),
        "generation@example.com",
        "https://example.com",
        None,
    )
    .await
    .expect("session");
    let generation = session.generation();
    let error =
        SignInError::from(AuthError::TwoFactorRequiredAt(generation)).context("while syncing");

    assert_eq!(two_factor_generation(&error), Some(generation));
    assert!(
        error
            .auth_error()
            .is_some_and(AuthError::is_two_factor_required)
    );
    assert_eq!(
        classify_auth_flow_error(&error),
        AuthFlowErrorClass::TwoFactorAtGeneration(generation)
    );
    assert_eq!(
        format!("{error:#}"),
        "while syncing: iCloud needs a two-factor code to sign in."
    );
}

#[tokio::test]
#[tracing_test::traced_test]
async fn new_code_request_reports_failure_without_claiming_a_code_was_sent() {
    let server = crate::start_wiremock_or_skip!();
    Mock::given(method("PUT"))
        .and(path("/appleauth/auth/verify/trusteddevice/securitycode"))
        .respond_with(ResponseTemplate::new(400))
        .mount(&server)
        .await;
    let cookies = tempfile::tempdir().expect("tempdir");
    let mut session = Session::new(cookies.path(), "push@example.com", &server.uri(), Some(5))
        .await
        .expect("session");
    let endpoints = Endpoints::for_test_base(&server.uri());

    request_new_code(&mut session, &endpoints, "client-id", "com").await;

    assert!(logs_contain(
        "Could not ask Apple to send a two-factor code to your devices"
    ));
    assert!(!logs_contain("Asked Apple for a new two-factor code"));
}

#[tokio::test]
#[tracing_test::traced_test]
async fn new_code_request_reports_success() {
    let server = crate::start_wiremock_or_skip!();
    Mock::given(method("PUT"))
        .and(path("/appleauth/auth/verify/trusteddevice/securitycode"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    let cookies = tempfile::tempdir().expect("tempdir");
    let mut session = Session::new(cookies.path(), "push@example.com", &server.uri(), Some(5))
        .await
        .expect("session");
    let endpoints = Endpoints::for_test_base(&server.uri());

    request_new_code(&mut session, &endpoints, "client-id", "com").await;

    assert!(logs_contain("Asked Apple for a new two-factor code"));
    assert!(!logs_contain("Could not ask Apple"));
}

#[test]
fn test_requires_2fa_wrong_hsa_version() {
    let resp = make_response(1, true, false, true);
    assert!(!check_requires_2fa(&resp));
}

#[test]
fn test_requires_2fa_no_qualifying_device() {
    let resp = make_response(2, true, false, false);
    assert!(!check_requires_2fa(&resp));
}

#[test]
fn test_requires_2fa_no_ds_info() {
    let resp = AccountLoginResponse {
        ds_info: None,
        webservices: None,
        hsa_challenge_required: true,
        hsa_trusted_browser: false,
        domain_to_use: None,
        has_error: false,
        service_errors: Vec::new(),
        i_cdp_enabled: false,
    };
    assert!(!check_requires_2fa(&resp));
}

#[test]
fn test_requires_2fa_untrusted_no_challenge() {
    // Not trusted + no explicit challenge = still requires 2FA
    let resp = make_response(2, false, false, true);
    assert!(check_requires_2fa(&resp));
}

#[test]
fn test_requires_2fa_challenged_and_trusted() {
    // Both challenged and trusted — still requires 2FA because the
    // challenge flag alone is sufficient
    let resp = make_response(2, true, true, true);
    assert!(check_requires_2fa(&resp));
}

/// A reply with an error or an open two-factor challenge never counts as
/// signed in, and a security-key challenge is recognized.
#[test]
fn sample_replies_are_read_as_errors_two_factor_and_security_keys() {
    for (body, error, two_factor, security_key) in [
        (
            r#"{"dsInfo": {"hsaVersion": 2, "hasICloudQualifyingDevice": true}, "hsaTrustedBrowser": true}"#,
            false,
            false,
            false,
        ),
        (
            r#"{"dsInfo": {"hsaVersion": 2, "hasICloudQualifyingDevice": true}}"#,
            false,
            true,
            false,
        ),
        (
            r#"{"dsInfo": {"hsaVersion": 2, "hasICloudQualifyingDevice": true}, "hsaChallengeRequired": true, "hsaTrustedBrowser": true}"#,
            false,
            true,
            false,
        ),
        (r#"{"hasError": true}"#, true, false, false),
        (r#"{"service_errors": [{}]}"#, true, false, false),
        (r#"{"fsaChallenge": {}}"#, false, false, true),
        (r#"{"keyNames": ["key"]}"#, false, false, true),
        ("[]", false, false, false),
    ] {
        let login: AccountLoginResponse = serde_json::from_str(body).unwrap();
        let challenge: TwoFactorChallenge = serde_json::from_str(body).unwrap();
        assert_eq!(login.check_errors().is_err(), error, "{body}");
        assert_eq!(check_requires_2fa(&login), two_factor, "{body}");
        assert_eq!(challenge.requires_fido(), security_key, "{body}");
    }
}

#[tokio::test]
async fn send_2fa_push_treats_fresh_validation_cache_as_authenticated() {
    let server = crate::start_wiremock_or_skip!();
    let endpoints = Endpoints::for_test_base(&server.uri());
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "cached-get-code@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"valid-token"}"#,
    )
    .await
    .expect("session file");
    let cache = responses::ValidationCache {
        validated_at: crate::dates::now_unix_seconds(),
        account_data: make_response(2, true, false, true),
    };
    let cache_json = serde_json::to_vec(&cache).expect("cache json");
    tokio::fs::write(
        validation_cache_file_path(cookies.path(), apple_id, "com"),
        cache_json,
    )
    .await
    .expect("validation cache");

    let password_called = Arc::new(AtomicBool::new(false));
    let called_for_provider = Arc::clone(&password_called);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        called_for_provider.store(true, Ordering::SeqCst);
        Some(SecretString::from("should-not-be-read"))
    });

    let err = send_2fa_push_inner(cookies.path(), apple_id, &provider, "com", &endpoints, None)
        .await
        .expect_err("validated session should not need a 2FA push");

    assert!(
        err.to_string().contains("already signed in"),
        "unexpected error: {err:#}"
    );
    assert!(
        !password_called.load(Ordering::SeqCst),
        "fresh validation cache must not fall through to SRP"
    );
}

#[tokio::test]
async fn send_2fa_push_treats_live_validate_success_as_authenticated() {
    let server = crate::start_wiremock_or_skip!();
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_response(2, true, false, true)))
        .expect(1)
        .mount(&server)
        .await;

    let endpoints = Endpoints::for_test_base(&server.uri());
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "live-get-code@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"valid-token"}"#,
    )
    .await
    .expect("session file");

    let password_called = Arc::new(AtomicBool::new(false));
    let called_for_provider = Arc::clone(&password_called);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        called_for_provider.store(true, Ordering::SeqCst);
        Some(SecretString::from("should-not-be-read"))
    });

    let err = send_2fa_push_inner(cookies.path(), apple_id, &provider, "com", &endpoints, None)
        .await
        .expect_err("validated session should not need a 2FA push");

    assert!(
        err.to_string().contains("already signed in"),
        "unexpected error: {err:#}"
    );
    assert!(
        !password_called.load(Ordering::SeqCst),
        "valid existing session must not fall through to SRP"
    );

    let session = Session::new(cookies.path(), apple_id, &server.uri(), Some(5))
        .await
        .expect("session");
    let cached = session
        .load_validation_cache(responses::VALIDATION_CACHE_GRACE_SECS)
        .await
        .expect("validate success should refresh the cache");
    assert!(
        check_requires_2fa(&cached),
        "regression guard must cover HSA flags that would otherwise demand 2FA"
    );
}

/// `kei login get-code` follows the same sequence as sync: when Apple is
/// busy at `/accountLogin`, it stops instead of signing in with the
/// password.
#[tokio::test]
async fn get_code_stops_while_apple_is_busy() {
    let server = crate::start_wiremock_or_skip!();
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .respond_with(ResponseTemplate::new(503).set_body_string("{}"))
        .mount(&server)
        .await;
    let endpoints = Endpoints::for_test_base(&server.uri());
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "busy-get-code@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"saved-token","trust_token":"saved-trust"}"#,
    )
    .await
    .expect("session file");
    let password_called = Arc::new(AtomicBool::new(false));
    let called_for_provider = Arc::clone(&password_called);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        called_for_provider.store(true, Ordering::SeqCst);
        Some(SecretString::from("password"))
    });

    let err = send_2fa_push_inner(cookies.path(), apple_id, &provider, "com", &endpoints, None)
        .await
        .expect_err("a busy Apple must stop get-code");

    assert_eq!(
        classify_auth_flow_error(&err),
        AuthFlowErrorClass::TransientAppleFailure,
        "{err:#}"
    );
    assert!(!password_called.load(Ordering::SeqCst));
    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(paths, ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"]);
}
