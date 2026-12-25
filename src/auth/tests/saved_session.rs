#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Reusing a saved session, and signing in again when iCloud rejects it.

use super::*;

#[tokio::test]
async fn ordinary_auth_failure_does_not_retry() {
    let attempts = Arc::new(AtomicUsize::new(0));

    let err = retry_once_after_stale_auth(None, |expected_generation| {
        let attempts = Arc::clone(&attempts);
        async move {
            attempts.fetch_add(1, Ordering::SeqCst);
            assert_eq!(expected_generation, None);
            Err::<(), _>(
                AuthError::ApiError {
                    code: 403,
                    message: "forbidden".into(),
                }
                .into(),
            )
        }
    })
    .await
    .expect_err("clean failure");

    assert!(is_forbidden(&err));
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stale_auth_retry_surfaces_second_failure() {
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
    drop(session);
    let attempts = Arc::new(AtomicUsize::new(0));

    let err = retry_once_after_stale_auth(None, |expected_generation| {
        let attempts = Arc::clone(&attempts);
        async move {
            if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                assert_eq!(expected_generation, None);
                Err::<(), SignInError>(
                    RetryWithCleanAuth {
                        removed_files: 1,
                        generation,
                    }
                    .into(),
                )
            } else {
                assert_eq!(expected_generation, Some(generation));
                Err(AuthError::ApiError {
                    code: 403,
                    message: "still forbidden".into(),
                }
                .into())
            }
        }
    })
    .await
    .expect_err("second failure");

    assert!(is_forbidden(&err));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
}

/// The idle re-check uses the same saved-session steps. A busy Apple is
/// an error, not proof that the session expired: kei keeps the session
/// and does not start a sign-in.
#[tokio::test]
async fn idle_validation_reports_a_busy_apple_as_an_error() {
    for (validate_status, login_status, expected_paths) in [
        (503, 200, &["/setup/ws/1/validate"][..]),
        (
            401,
            429,
            &["/setup/ws/1/validate", "/setup/ws/1/accountLogin"][..],
        ),
    ] {
        let server = crate::start_wiremock_or_skip!();
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(validate_status).set_body_string("{}"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/accountLogin"))
            .respond_with(
                ResponseTemplate::new(login_status)
                    .set_body_json(make_response(2, false, true, true)),
            )
            .mount(&server)
            .await;
        let cookies = tempfile::tempdir().expect("tempdir");
        let apple_id = "busy-idle@example.com";
        tokio::fs::write(
            session_file_path(cookies.path(), apple_id, "com"),
            r#"{"session_token":"saved-token","trust_token":"saved-trust"}"#,
        )
        .await
        .expect("session file");
        let mut session = Session::new(cookies.path(), apple_id, "https://www.icloud.com", Some(5))
            .await
            .expect("session");

        let err =
            endpoints::with_test_endpoint(&server.uri(), validate_session(&mut session, "com"))
                .await
                .expect_err("a busy Apple is not an expired session");

        assert_eq!(
            classify_auth_flow_error(&err),
            AuthFlowErrorClass::TransientAppleFailure,
            "validate {validate_status}: {err:#}"
        );
        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(paths, expected_paths, "validate {validate_status}");
    }
}

/// The idle check recovers from a 421 at `/validate` through
/// `/accountLogin`, and makes no request without a saved session token.
#[tokio::test]
async fn idle_validation_uses_account_login_after_wrong_server_and_skips_missing_token() {
    let server = crate::start_wiremock_or_skip!();
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(421).set_body_string("{}"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_response(2, false, true, true)))
        .mount(&server)
        .await;
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "idle-421@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"saved-token","trust_token":"saved-trust"}"#,
    )
    .await
    .expect("session file");
    let mut session = Session::new(cookies.path(), apple_id, "https://www.icloud.com", Some(5))
        .await
        .expect("session");

    let valid = endpoints::with_test_endpoint(&server.uri(), validate_session(&mut session, "com"))
        .await
        .expect("idle check");

    assert!(valid, "accountLogin accepted the saved session");
    let requests = server.received_requests().await.expect("requests");
    let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
    assert_eq!(paths, ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"]);

    let no_token = tempfile::tempdir().expect("tempdir");
    let mut session = Session::new(
        no_token.path(),
        "idle-no-token@example.com",
        "https://www.icloud.com",
        Some(5),
    )
    .await
    .expect("session");
    let valid = endpoints::with_test_endpoint(&server.uri(), validate_session(&mut session, "com"))
        .await
        .expect("idle check");
    assert!(!valid, "no saved session token");
    assert_eq!(
        server.received_requests().await.expect("requests").len(),
        2,
        "no request without a saved session token"
    );
}

fn srp_init_body() -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    serde_json::json!({
        "salt": b64.encode(b"salt1234"),
        "b": b64.encode([2u8]),
        "c": "challenge-token",
        "iteration": 1,
        "protocol": "s2k"
    })
    .to_string()
}

/// Apple refuses a saved session (`refusal` from `/validate` and
/// `/accountLogin`) and then the password sign-in that still carries it.
/// `complete_error` is what Apple says to the password sign-in while the
/// stale trust token is sent. Returns the provider's call count.
async fn sign_in_after_rejected_saved_session(
    refusal: u16,
    complete_error: &str,
) -> (
    Result<AuthResult, SignInError>,
    usize,
    wiremock::MockServer,
    tempfile::TempDir,
) {
    use wiremock::matchers::body_string_contains;
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(refusal).set_body_string("refused"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .and(body_string_contains("stale-token"))
        .respond_with(ResponseTemplate::new(refusal).set_body_string("refused"))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_response(2, false, true, true)))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/init"))
        .respond_with(ResponseTemplate::new(200).set_body_string(srp_init_body()))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/complete"))
        .and(body_string_contains("stale-trust"))
        .respond_with(ResponseTemplate::new(401).set_body_string(complete_error.to_owned()))
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/complete"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("X-Apple-Session-Token", "fresh-token")
                .insert_header("X-Apple-TwoSV-Trust-Token", "fresh-trust"),
        )
        .mount(&server)
        .await;

    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "stale-session@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"stale-token","trust_token":"stale-trust"}"#,
    )
    .await
    .expect("session file");
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some(SecretString::from("correct-password"))
    });
    let result = sign_in(&server, cookies.path(), &provider).await;
    (result, calls.load(Ordering::SeqCst), server, cookies)
}

async fn sign_in(
    server: &wiremock::MockServer,
    cookies: &Path,
    provider: &crate::password::PasswordProvider,
) -> Result<AuthResult, SignInError> {
    endpoints::with_test_endpoint(
        &server.uri(),
        authenticate_with_modes(
            cookies,
            "stale-session@example.com",
            provider,
            "com",
            None,
            Some(5),
            None,
            crate::personality::Mode::Off,
            crate::InputMode::Interactive,
            None,
            AuthPersistence::Writable,
        ),
    )
    .await
}

async fn complete_requests(server: &wiremock::MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.url.path() == "/appleauth/auth/signin/complete")
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .collect()
}

/// #1262: a correct password failed with -20283 while kei still sent the
/// rejected session's cookies and trust token. kei discards the saved
/// session and signs in once more from a clean state, asking for the
/// password only once.
#[tokio::test]
#[tracing_test::traced_test]
async fn stale_saved_session_retries_password_sign_in_from_clean_state() {
    if crate::test_helpers::skip_if_loopback_bind_blocked(
        "stale_saved_session_retries_password_sign_in_from_clean_state",
    ) {
        return;
    }
    let (result, password_calls, server, cookies) = sign_in_after_rejected_saved_session(
        421,
        r#"{"serviceErrors":[{"code":"-20283","message":"Check the account information you entered and try again."}]}"#,
    )
    .await;

    let result = result.expect("the clean retry signs in");
    assert!(
        logs_contain("iCloud rejected the saved session; signing in again from scratch"),
        "the retry says why it signs in again"
    );
    assert!(!result.requires_2fa);
    drop(result);
    assert_eq!(password_calls, 1, "the retry reuses the password");
    let completes = complete_requests(&server).await;
    assert_eq!(completes.len(), 2, "{completes:?}");
    assert!(completes[0].contains("stale-trust"));
    assert!(
        !completes[1].contains("stale-trust"),
        "the retry must not send the old trust token: {}",
        completes[1]
    );

    // The saved session now holds only the new sign-in.
    let saved = tokio::fs::read_to_string(session_file_path(
        cookies.path(),
        "stale-session@example.com",
        "com",
    ))
    .await
    .expect("new saved session");
    assert!(
        saved.contains("fresh-token") && saved.contains("fresh-trust"),
        "{saved}"
    );
    assert!(!saved.contains("stale-"), "{saved}");

    // Signing in again uses the saved session: no password, no sign-in.
    let asked = Arc::new(AtomicBool::new(false));
    let asked_by = Arc::clone(&asked);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        asked_by.store(true, Ordering::SeqCst);
        None
    });
    sign_in(&server, cookies.path(), &provider)
        .await
        .expect("the saved session is reused");
    assert!(!asked.load(Ordering::SeqCst));
    assert_eq!(complete_requests(&server).await.len(), 2);
}

/// #1303: kei used the password without saying that iCloud had refused the
/// saved session, unless the refusal was a 421, which has its own warning.
#[tokio::test]
async fn a_password_sign_in_says_once_why_the_saved_session_is_not_used() {
    if crate::test_helpers::skip_if_loopback_bind_blocked(
        "a_password_sign_in_says_once_why_the_saved_session_is_not_used",
    ) {
        return;
    }
    for (refusal, line) in [
        (
            401,
            "iCloud no longer accepts the saved session; signing in with your password",
        ),
        (
            421,
            "iCloud sent the sign-in to the wrong server (HTTP 421); signing in with your \
             password instead",
        ),
        // A success status with a body kei cannot read: iCloud refused nothing.
        (
            200,
            "Could not use the saved session; signing in with your password",
        ),
    ] {
        let (capture, _guard) = crate::test_helpers::TracingCapture::install();
        let _ = sign_in_after_rejected_saved_session(refusal, "{}").await;
        let said: Vec<_> = capture
            .events()
            .iter()
            .filter_map(|event| Some((event.level, event.message()?.to_owned())))
            .filter(|(_, message)| message.contains("signing in with your password"))
            .collect();
        // The friendly display shows nothing below WARN.
        assert_eq!(said, [(tracing::Level::WARN, line.to_owned())], "{refusal}");
    }
}

/// A wrong password is not retried: the saved session and its trust
/// token stay, and Apple sees one password attempt.
#[tokio::test]
async fn wrong_password_after_rejected_saved_session_is_not_retried() {
    if crate::test_helpers::skip_if_loopback_bind_blocked(
        "wrong_password_after_rejected_saved_session_is_not_retried",
    ) {
        return;
    }
    let (result, password_calls, server, cookies) = sign_in_after_rejected_saved_session(
        421,
        r#"{"serviceErrors":[{"code":"-20101","message":"Your Apple Account or password was incorrect."}]}"#,
    )
    .await;

    let err = result.expect_err("wrong password");
    assert!(
        matches!(err.auth_error(), Some(AuthError::TerminalAppleAuth { .. })),
        "{err:#}"
    );
    assert_eq!(password_calls, 1);
    assert_eq!(complete_requests(&server).await.len(), 1);
    let session = tokio::fs::read_to_string(session_file_path(
        cookies.path(),
        "stale-session@example.com",
        "com",
    ))
    .await
    .expect("saved session is kept");
    assert!(session.contains("stale-trust"), "{session}");
}

/// HTTP 429 on the saved-session check means Apple is rate limiting. A
/// password sign-in would add to the limit, so kei stops as busy, whether
/// `/validate` or `/accountLogin` sends it.
#[tokio::test]
async fn rate_limited_saved_session_check_does_not_sign_in_with_the_password() {
    if crate::test_helpers::skip_if_loopback_bind_blocked(
        "rate_limited_saved_session_check_does_not_sign_in_with_the_password",
    ) {
        return;
    }
    for (validate_status, expected_paths) in [
        (429, &["/setup/ws/1/validate"][..]),
        (
            401,
            &["/setup/ws/1/validate", "/setup/ws/1/accountLogin"][..],
        ),
    ] {
        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(validate_status).set_body_string("{}"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/accountLogin"))
            .respond_with(ResponseTemplate::new(429).set_body_string("{}"))
            .mount(&server)
            .await;
        let cookies = tempfile::tempdir().expect("tempdir");
        tokio::fs::write(
            session_file_path(cookies.path(), "stale-session@example.com", "com"),
            r#"{"session_token":"saved-token","trust_token":"saved-trust"}"#,
        )
        .await
        .expect("session file");
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let provider: crate::password::PasswordProvider = Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(SecretString::from("password"))
        });

        let err = sign_in(&server, cookies.path(), &provider)
            .await
            .expect_err("a rate limit must stop sign-in");

        assert_eq!(
            classify_auth_flow_error(&err),
            AuthFlowErrorClass::TransientAppleFailure,
            "validate {validate_status}: {err:#}"
        );
        assert!(format!("{err:#}").contains(APPLE_SIGN_IN_BUSY), "{err:#}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "validate {validate_status}"
        );
        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(paths, expected_paths, "validate {validate_status}");
    }
}

/// A dry run signs in with a read-only session, which must never delete
/// the saved session, even when Apple's answer points at it.
#[tokio::test]
async fn read_only_session_keeps_saved_files_on_stale_sign_in_error() {
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "read-only@example.com";
    let file = session_file_path(cookies.path(), apple_id, "com");
    tokio::fs::write(&file, r#"{"session_token":"t","trust_token":"trust"}"#)
        .await
        .expect("session file");
    let session = Session::new_read_only(cookies.path(), apple_id, "https://example.com", None)
        .await
        .expect("session");
    assert!(session.loaded_persisted_auth());
    assert!(!session.can_discard_persisted_auth());

    let error = SignInError::from(AuthError::service_error("-20283", "Check"));
    let mapped = map_srp_error(&session, error).await.expect("no discard");
    assert!(!matches!(
        mapped.failure(),
        SignInFailure::RetryWithCleanAuth(_)
    ));
    assert!(file.exists());
}

#[tokio::test]
async fn live_validate_success_uses_existing_session_even_with_hsa_flags() {
    let server = crate::start_wiremock_or_skip!();
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_response(2, true, false, true)))
        .expect(1)
        .mount(&server)
        .await;

    let cookies = tempfile::tempdir().expect("tempdir");
    let mut session = Session::new(
        cookies.path(),
        "validated@example.com",
        &server.uri(),
        Some(5),
    )
    .await
    .expect("session");
    session
        .session_data
        .insert("session_token".into(), "valid-token".into());

    let password_called = Arc::new(AtomicBool::new(false));
    let called_for_provider = Arc::clone(&password_called);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        called_for_provider.store(true, Ordering::SeqCst);
        Some(SecretString::from("should-not-be-read"))
    });
    let endpoints = Endpoints::for_test_base(&server.uri());

    let result = authenticate_inner(
        session,
        &endpoints,
        "validated@example.com",
        &provider,
        "com",
        None,
        None,
        crate::personality::Mode::Off,
        crate::InputMode::Interactive,
    )
    .await
    .expect("live validate success should authenticate the persisted session");

    assert!(
        !result.requires_2fa,
        "successful /validate proves the existing session is usable"
    );
    assert!(
        !password_called.load(Ordering::SeqCst),
        "valid existing session must not fall through to SRP"
    );
    let cached = result
        .session
        .load_validation_cache(responses::VALIDATION_CACHE_GRACE_SECS)
        .await
        .expect("validate success should refresh the cache");
    assert!(
        check_requires_2fa(&cached),
        "regression guard must cover HSA flags that would otherwise demand 2FA"
    );
}

#[tokio::test]
async fn recently_validated_requires_session_token_and_fresh_cache() {
    let cookies = tempfile::tempdir().expect("tempdir");
    let mut session = Session::new(
        cookies.path(),
        "cached@example.com",
        "https://setup.icloud.com",
        None,
    )
    .await
    .expect("session");

    session
        .save_validation_cache(&make_response(2, false, true, true))
        .await;
    assert!(
        cached_validation(&session).await.is_none(),
        "cache without a session token must not authenticate an empty session"
    );

    session
        .session_data
        .insert("session_token".into(), "token".into());
    assert!(
        cached_validation(&session).await.is_some(),
        "fresh validation cache should suppress idle re-validation"
    );
}
