#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! How sign-in errors are classified and when kei signs in again or waits for a code.

use super::*;
use crate::auth::error::SignInError;

fn classify_auth_error_for(err: auth::error::AuthError) -> AuthErrorClass {
    classify_auth_error(&err.into())
}

#[test]
fn classify_auth_error_detects_two_factor_required() {
    assert_eq!(
        classify_auth_error_for(auth::error::AuthError::TwoFactorRequired),
        AuthErrorClass::TwoFactorRequired
    );
}

#[test]
fn classify_auth_error_detects_lock_contention() {
    assert_eq!(
        classify_auth_error_for(auth::error::AuthError::LockContention(
            "session.lock".into()
        )),
        AuthErrorClass::LockContention
    );
}

#[test]
fn classify_auth_error_detects_session_reset() {
    assert_eq!(
        classify_auth_error_for(auth::error::AuthError::SessionReset),
        AuthErrorClass::SessionReset
    );
}

#[test]
fn classify_auth_error_treats_failed_login_and_plain_anyhow_as_other() {
    assert_eq!(
        classify_auth_error_for(auth::error::AuthError::FailedLogin("bad password".into())),
        AuthErrorClass::Other
    );

    let err = SignInError::other(anyhow::anyhow!("plain failure"));
    assert_eq!(classify_auth_error(&err), AuthErrorClass::Other);
}

#[test]
fn classify_auth_error_detects_errors_another_sign_in_cannot_fix() {
    for code in ["-20101", "-20209"] {
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::TerminalAppleAuth {
                code: code.into(),
                message: "rejected".into(),
            }),
            AuthErrorClass::NeedsUser,
            "{code}"
        );
    }
    assert_eq!(
        classify_auth_error_for(auth::error::AuthError::FidoNotSupported { key_names: vec![] }),
        AuthErrorClass::NeedsUser
    );
    for busy in [
        auth::error::AuthError::ApiError {
            code: 429,
            message: "slow down".into(),
        },
        auth::error::AuthError::ServiceError {
            code: "http_503".into(),
            message: "unavailable".into(),
        },
    ] {
        assert_eq!(classify_auth_error_for(busy), AuthErrorClass::AppleBusy);
    }
    let wrapped = SignInError::from(auth::error::AuthError::ApiError {
        code: 503,
        message: "unavailable".into(),
    })
    .context("Apple's sign-in service is busy or down");
    assert_eq!(classify_auth_error(&wrapped), AuthErrorClass::AppleBusy);
    // A 421 means the wrong server, not a busy one: recovery may still
    // strip routing state and sign in again.
    assert_eq!(
        classify_auth_error_for(auth::error::AuthError::ServiceError {
            code: "http_421".into(),
            message: "wrong server".into(),
        }),
        AuthErrorClass::Other
    );
}

#[test]
fn classify_auth_error_detects_context_wrapped_auth_errors() {
    let two_factor =
        SignInError::from(auth::error::AuthError::TwoFactorRequired).context("initial auth");
    assert_eq!(
        classify_auth_error(&two_factor),
        AuthErrorClass::TwoFactorRequired
    );

    let lock = SignInError::from(auth::error::AuthError::LockContention(
        "session.lock".into(),
    ))
    .context("watch idle reacquire");
    assert_eq!(classify_auth_error(&lock), AuthErrorClass::LockContention);
}

/// Session recovery classifies the sign-in's own typed failure. The
/// downcast it replaced could not see an `AuthError` that crossed a
/// boxed-error boundary: a wrong password then looked like an error a
/// password sign-in might fix, and kei tried the password again, which
/// counts toward Apple's lockout.
#[test]
fn classify_auth_error_reads_the_typed_failure_a_downcast_missed() {
    let wrong_password = || auth::error::AuthError::TerminalAppleAuth {
        code: auth::error::APPLE_INVALID_CREDENTIALS_CODE.into(),
        message: "rejected".into(),
    };
    let boxed = anyhow::Error::from_boxed(Box::new(wrong_password()));
    assert!(boxed.downcast_ref::<auth::error::AuthError>().is_none());
    assert_eq!(
        classify_auth_error_for(wrong_password()),
        AuthErrorClass::NeedsUser
    );
}

// ── should_retry_session_init ──────────────────────────────────────
//
// The init retry guard allows exactly one SRP re-auth on a session-error,
// then bails. This prevents infinite loops under Docker restart policies.

#[test]
fn should_retry_session_init_true_on_first_421() {
    let err: anyhow::Error = crate::icloud::error::ICloudError::MisdirectedRequest.into();
    assert!(should_retry_session_init(&err, false));
}

#[test]
fn should_retry_session_init_false_on_second_421() {
    let err: anyhow::Error = crate::icloud::error::ICloudError::MisdirectedRequest.into();
    assert!(!should_retry_session_init(&err, true));
}

#[test]
fn should_retry_session_init_false_for_non_session_error() {
    let err: anyhow::Error = crate::icloud::error::ICloudError::Connection("timeout".into()).into();
    assert!(!should_retry_session_init(&err, false));
}

#[test]
fn should_retry_session_init_true_for_first_401() {
    let err: anyhow::Error =
        crate::icloud::error::ICloudError::SessionExpired { status: 401 }.into();
    assert!(should_retry_session_init(&err, false));
}

/// Startup and the cycle use one classifier, so a raw CloudKit status
/// from discovery is handled the same way as the typed errors.
#[test]
fn should_retry_session_init_agrees_with_the_cycle_on_raw_statuses() {
    for status in [401, 403, 421, 429, 500, 503] {
        let err = anyhow::Error::new(crate::icloud::photos::session::HttpStatusError {
            status,
            url: "https://example.invalid/zones/list".into(),
            retry_after: None,
            body: None,
        });
        assert_eq!(
            should_retry_session_init(&err, false),
            matches!(status, 401 | 403 | 421),
            "HTTP {status}"
        );
        assert!(!should_retry_session_init(&err, true), "HTTP {status}");
    }
}

#[tokio::test]
async fn clear_validation_cache_for_reauth_preserves_routing_state() {
    let tempdir = tempfile::tempdir().expect("tempdir");
    let username = "reauth@example.com";
    let session_path = auth::session_file_path(tempdir.path(), username, "com");
    let session_json = br#"{
  "session_token": "tok_abc",
  "trust_token": "trust_xyz",
  "client_id": "client-1",
  "ckdatabasews_url": "https://old.example.test"
}"#;
    tokio::fs::write(&session_path, session_json)
        .await
        .expect("write session metadata");
    let cache_path = auth::validation_cache_file_path(tempdir.path(), username, "com");
    tokio::fs::write(&cache_path, br#"{"validated_at":1}"#)
        .await
        .expect("write validation cache");

    clear_validation_cache_for_reauth(tempdir.path(), username, "com").await;

    assert!(
        !cache_path.exists(),
        "stale validation cache must be removed before retrying auth"
    );
    let session_after = tokio::fs::read(&session_path)
        .await
        .expect("session metadata should remain readable");
    assert_eq!(
        session_after, session_json,
        "lenient recovery must preserve session_token so accountLogin can run before SRP"
    );
}

#[test]
fn session_error_reauth_tries_persisted_session_before_stripping() {
    let source = include_str!("../../session.rs");
    let (_, tail) = source
        .split_once("async fn reauthenticate(")
        .expect("reauth helper should exist");
    let (body, _) = tail
        .split_once("async fn after_two_factor_required")
        .expect("next helper should delimit reauth helper body");

    let clear_cache = body
        .find("clear_validation_cache_for_reauth")
        .expect("session-error reauth must clear cache before retrying auth");
    let lenient_auth = body
        .find("match authenticate_sync_session(")
        .expect("session-error reauth must try persisted-session auth");
    let strip = body
        .find("auth::strip_session_routing_state")
        .expect("session-error reauth must keep forced-SRP fallback");

    assert!(
        clear_cache < lenient_auth && lenient_auth < strip,
        "session-error recovery must try accountLogin-capable auth before stripping session_token"
    );
}

#[test]
fn take_pending_auth_returns_value_once() {
    let mut pending = Some("auth");

    assert_eq!(take_pending_auth(&mut pending).unwrap(), "auth");
    assert!(pending.is_none());
}

#[test]
fn take_pending_auth_empty_state_returns_error() {
    let mut pending: Option<&str> = None;

    let err = take_pending_auth(&mut pending).unwrap_err();

    assert!(
        err.to_string()
            .contains("internal auth retry state missing before attempt"),
        "unexpected error: {err}"
    );
}

// `should_wait_for_2fa` decides whether the reauth-time 2FA
// branch parks the loop on a code prompt or surfaces the error. In
// one-shot mode there is no operator at the keyboard; the error MUST
// bubble up so cron / systemd / CI exits non-zero.

/// A 2FA-required error in one-shot (`is_watch_mode = false`)
/// MUST NOT cause the helper to return `true`. The caller will then
/// surface the error to the user instead of blocking forever on a
/// 2FA prompt that no one is watching.
#[test]
fn run_sync_2fa_required_in_one_shot_returns_error() {
    let err: SignInError = auth::error::AuthError::TwoFactorRequired.into();
    assert!(
        !should_wait_for_2fa(false, &err),
        "one-shot + 2FA-required must surface the error, not park on a prompt"
    );
}

/// In watch mode the same error is recoverable;
/// the helper returns `true` so the loop can park.
#[test]
fn run_sync_2fa_required_in_watch_mode_waits() {
    let err: SignInError = auth::error::AuthError::TwoFactorRequired.into();
    assert!(
        should_wait_for_2fa(true, &err),
        "watch + 2FA-required must wait on a code"
    );
}

/// Negative control: any non-2FA error MUST surface in both modes.
/// Otherwise the loop could silently swallow a real failure (e.g.
/// `FailedLogin`) by treating it as "wait for a code that won't come".
#[test]
fn run_sync_non_2fa_error_never_waits() {
    let err: SignInError = auth::error::AuthError::FailedLogin("bad password".into()).into();
    assert!(
        !should_wait_for_2fa(false, &err),
        "one-shot + non-2FA must surface"
    );
    assert!(
        !should_wait_for_2fa(true, &err),
        "watch + non-2FA must surface; do not park on a code that will never arrive"
    );
}

/// Negative control: a non-AuthError (e.g. an arbitrary anyhow error
/// with no downcast target) MUST NOT be treated as 2FA. Without this
/// guard the predicate could mis-park on transport errors.
#[test]
fn run_sync_non_auth_error_never_waits() {
    let err = SignInError::other(anyhow::anyhow!("network unreachable"));
    assert!(!should_wait_for_2fa(false, &err));
    assert!(!should_wait_for_2fa(true, &err));
}
