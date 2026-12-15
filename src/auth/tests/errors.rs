#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! How sign-in errors are classified, cleaned up and kept out of logs.

use super::*;

fn classify_auth_flow_error_for(err: AuthError) -> AuthFlowErrorClass {
    classify_auth_flow_error(&err.into())
}

fn is_retry_with_clean_auth(err: &SignInError) -> bool {
    matches!(err.failure(), SignInFailure::RetryWithCleanAuth(_))
}

#[test]
fn classify_auth_flow_error_detects_421_misdirected_request() {
    assert_eq!(
        classify_auth_flow_error_for(AuthError::ApiError {
            code: 421,
            message: "misdirected".into(),
        }),
        AuthFlowErrorClass::MisdirectedRequest
    );
}

#[test]
fn classify_auth_flow_error_detects_429_and_503_transients() {
    assert_eq!(
        classify_auth_flow_error_for(AuthError::ApiError {
            code: 429,
            message: "rate limited".into(),
        }),
        AuthFlowErrorClass::TransientAppleFailure
    );
    assert_eq!(
        classify_auth_flow_error_for(AuthError::ApiError {
            code: 503,
            message: "unavailable".into(),
        }),
        AuthFlowErrorClass::TransientAppleFailure
    );
}

#[test]
fn classify_auth_flow_error_treats_non_auth_errors_as_other() {
    let err = SignInError::other(anyhow::anyhow!("plain failure"));
    assert_eq!(classify_auth_flow_error(&err), AuthFlowErrorClass::Other);
}

#[test]
fn classify_auth_flow_error_detects_context_wrapped_auth_errors() {
    let misdirected = SignInError::from(AuthError::ApiError {
        code: 421,
        message: "misdirected".into(),
    })
    .context("validate token");
    assert_eq!(
        classify_auth_flow_error(&misdirected),
        AuthFlowErrorClass::MisdirectedRequest
    );

    let transient = SignInError::from(AuthError::ServiceError {
        code: "http_503".into(),
        message: "unavailable".into(),
    })
    .context("accountLogin");
    assert_eq!(
        classify_auth_flow_error(&transient),
        AuthFlowErrorClass::TransientAppleFailure
    );
}

/// The sign-in flow classifies its own typed failure. The downcast it
/// replaced could not see an `AuthError` that crossed a boxed-error
/// boundary, and treated Apple's 421 as an error that ends the sign-in
/// instead of resetting the connection pool.
#[test]
fn classify_auth_flow_error_reads_the_typed_failure_a_downcast_missed() {
    let misdirected = || AuthError::ApiError {
        code: 421,
        message: "misdirected".into(),
    };
    let boxed = anyhow::Error::from_boxed(Box::new(misdirected()));
    assert!(boxed.downcast_ref::<AuthError>().is_none());
    assert_eq!(
        classify_auth_flow_error_for(misdirected()),
        AuthFlowErrorClass::MisdirectedRequest
    );
}

/// A sign-in failure becomes the same `anyhow::Error` the sign-in returned
/// before the typed error existed, context included, so exit codes and
/// messages do not change.
#[tokio::test]
async fn sign_in_errors_convert_into_the_error_they_hold() {
    let typed = SignInError::from(AuthError::ApiError {
        code: 503,
        message: "unavailable".into(),
    })
    .context(APPLE_SIGN_IN_BUSY);
    let shown = (format!("{typed}"), format!("{typed:#}"));
    let converted = anyhow::Error::from(typed);
    assert_eq!((format!("{converted}"), format!("{converted:#}")), shown);
    assert!(matches!(
        converted.downcast_ref::<AuthError>(),
        Some(AuthError::ApiError { code: 503, .. })
    ));

    let other = SignInError::other(anyhow::anyhow!("root")).context("outer");
    assert_eq!(format!("{other:#}"), "outer: root");
    assert_eq!(format!("{:#}", anyhow::Error::from(other)), "outer: root");

    let cookies = tempfile::tempdir().expect("tempdir");
    let session = Session::new(
        cookies.path(),
        "convert@example.com",
        "https://example.com",
        None,
    )
    .await
    .expect("session");
    let retry = anyhow::Error::from(SignInError::from(RetryWithCleanAuth {
        removed_files: 1,
        generation: session.generation(),
    }));
    assert!(retry.is::<RetryWithCleanAuth>());
}

#[tokio::test]
async fn map_push_error_only_cleans_persisted_403() {
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "persisted@example.com";
    let files = session::persisted_auth_files(cookies.path(), apple_id, "com");
    tokio::fs::write(&files[1], b"stale")
        .await
        .expect("session file");
    let persisted = Session::new(cookies.path(), apple_id, "https://example.com", None)
        .await
        .expect("persisted session");

    let retry = map_push_error(
        &persisted,
        AuthError::ApiError {
            code: 403,
            message: "forbidden".into(),
        }
        .into(),
    )
    .await
    .expect("map persisted 403");

    assert!(is_retry_with_clean_auth(&retry));
    assert!(files.iter().all(|path| !path.exists()));
    drop(persisted);

    let clean = Session::new(cookies.path(), apple_id, "https://example.com", None)
        .await
        .expect("clean session");
    let forbidden = map_push_error(
        &clean,
        AuthError::ApiError {
            code: 403,
            message: "forbidden".into(),
        }
        .into(),
    )
    .await
    .expect("map clean 403");
    assert!(is_forbidden(&forbidden));

    let unavailable = map_push_error(
        &clean,
        AuthError::ApiError {
            code: 503,
            message: "unavailable".into(),
        }
        .into(),
    )
    .await
    .expect("map non-403");
    assert!(!is_retry_with_clean_auth(&unavailable));
}

/// The path from #1262: a saved session rejected with 421 by `/validate`
/// and `/accountLogin`, then a password sign-in. Apple's 421 bodies carry
/// a trust token; neither the WARN lines nor the final error may repeat
/// it.
#[tokio::test]
async fn rejected_session_421_bodies_stay_out_of_logs_and_errors() {
    const CANARY: &str = "CANARY-TRUST-1262";
    let server = crate::start_wiremock_or_skip!();
    let body = format!(
        r#"{{"success":false,"trustTokens":["{CANARY}"],"requestInfo":[{{"region":"{CANARY}"}}],"error":1}}"#
    );
    for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(421).set_body_string(body.clone()))
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/appleauth/auth/signin/init"))
        .respond_with(ResponseTemplate::new(400).set_body_string(body.clone()))
        .mount(&server)
        .await;
    let endpoints = Endpoints::for_test_base(&server.uri());
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "rejected-421@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"stale-token"}"#,
    )
    .await
    .expect("session file");
    let session = Session::new(cookies.path(), apple_id, &server.uri(), Some(5))
        .await
        .expect("session");
    let provider: crate::password::PasswordProvider =
        Arc::new(|| Some(SecretString::from("correct-password")));
    let (capture, _guard) = crate::test_helpers::TracingCapture::install();

    let err = authenticate_inner(
        session,
        &endpoints,
        apple_id,
        &provider,
        "com",
        None,
        None,
        crate::personality::Mode::Off,
        crate::InputMode::Interactive,
    )
    .await
    .expect_err("SRP init is rejected");

    let shown = format!("{err:#} | {err:?}");
    assert!(!shown.contains(CANARY), "{shown}");
    let events = capture.events();
    assert!(!format!("{events:?}").contains(CANARY), "{events:?}");
    assert!(
        capture.contains_event(|event| event.level == tracing::Level::WARN
            && event
                .field("error")
                .is_some_and(|error| error.contains("HTTP 421") && error.contains("error code 1"))),
        "{events:?}"
    );
}

#[test]
fn stale_state_srp_errors_exclude_wrong_password_and_apple_outages() {
    let stale = |error: AuthError| {
        classify_auth_flow_error_for(error) == AuthFlowErrorClass::StaleSessionState
    };
    assert!(stale(AuthError::service_error(
        "-20283",
        "Check the account information"
    )));
    assert!(stale(AuthError::ServiceError {
        code: "rscd_401".into(),
        message: String::new(),
    }));
    assert!(stale(AuthError::ApiError {
        code: 401,
        message: String::new(),
    }));
    assert!(!stale(AuthError::terminal_apple_auth(
        "-20101",
        "wrong password"
    )));
    assert!(!stale(AuthError::terminal_apple_auth("-20209", "locked")));
    assert!(!stale(AuthError::FailedLogin("wrong password".into())));
    // Apple has used 403 at signin/complete for rate limits.
    for code in [400, 403, 412, 429, 502] {
        assert!(!stale(AuthError::ApiError {
            code,
            message: String::new(),
        }));
    }
    assert!(!stale(AuthError::ServiceError {
        code: "http_503".into(),
        message: String::new(),
    }));
    assert!(!stale(AuthError::ServiceError {
        code: "unknown".into(),
        message: String::new(),
    }));
}

async fn mount_persisted_two_factor_push_forbidden(server: &wiremock::MockServer) {
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/validate"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/setup/ws/1/accountLogin"))
        .respond_with(ResponseTemplate::new(200).set_body_json(make_response(2, true, false, true)))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/appleauth/auth/verify/trusteddevice/securitycode"))
        .respond_with(ResponseTemplate::new(403))
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn get_code_maps_persisted_push_403_to_clean_retry() {
    let server = crate::start_wiremock_or_skip!();
    mount_persisted_two_factor_push_forbidden(&server).await;
    let endpoints = Endpoints::for_test_base(&server.uri());
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "get-code-retry@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"stale-token"}"#,
    )
    .await
    .expect("session file");
    let provider: crate::password::PasswordProvider =
        Arc::new(|| Some(SecretString::from("unused")));

    let err = send_2fa_push_inner(cookies.path(), apple_id, &provider, "com", &endpoints, None)
        .await
        .expect_err("persisted push 403");

    assert!(is_retry_with_clean_auth(&err));
}

#[tokio::test]
async fn interactive_login_maps_persisted_push_403_to_clean_retry() {
    let server = crate::start_wiremock_or_skip!();
    mount_persisted_two_factor_push_forbidden(&server).await;
    let endpoints = Endpoints::for_test_base(&server.uri());
    let cookies = tempfile::tempdir().expect("tempdir");
    let apple_id = "interactive-retry@example.com";
    tokio::fs::write(
        session_file_path(cookies.path(), apple_id, "com"),
        r#"{"session_token":"stale-token"}"#,
    )
    .await
    .expect("session file");
    let session = Session::new(cookies.path(), apple_id, &server.uri(), Some(5))
        .await
        .expect("session");
    let provider: crate::password::PasswordProvider =
        Arc::new(|| Some(SecretString::from("unused")));

    let err = authenticate_inner(
        session,
        &endpoints,
        apple_id,
        &provider,
        "com",
        None,
        None,
        crate::personality::Mode::Off,
        crate::InputMode::Interactive,
    )
    .await
    .expect_err("persisted push 403");

    assert!(is_retry_with_clean_auth(&err));
}

#[tokio::test]
async fn auth_result_debug_redacts_session_and_data() {
    let cookies = tempfile::tempdir().expect("tempdir");
    let session = Session::new(
        cookies.path(),
        "debug@example.com",
        "https://setup.icloud.com",
        None,
    )
    .await
    .expect("session");
    let result = AuthResult {
        session,
        data: make_response(2, false, true, true),
        requires_2fa: false,
    };

    let rendered = format!("{result:?}");
    assert!(rendered.contains("session: \"<redacted>\""));
    assert!(rendered.contains("data: \"<...>\""));
    assert!(!rendered.contains("debug@example.com"));
}
