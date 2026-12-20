#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use std::path::PathBuf;

use super::*;

#[test]
fn classify_exit_error_two_factor_required_uses_auth_failure() {
    let e: anyhow::Error = auth::error::AuthError::TwoFactorRequired.into();
    let c = classify_exit_error(&e);
    assert_eq!(c, ExitClassification::TwoFactor);
    assert_eq!(c.exit_code(), EXIT_AUTH);
    assert!(c.should_log());
}

#[test]
fn classify_cli_parse_exit_routes_help_to_stdout_success() {
    let parse_err = cli::parse_cli_with_sources(["kei", "--help"])
        .expect_err("help exits through ParseCliError");
    let e = anyhow::Error::from(parse_err);

    let c = classify_cli_parse_exit(&e).expect("parse error should classify");

    assert_eq!(c.code, 0);
    assert_eq!(c.stream, CliParseRenderStream::Stdout);
    assert!(c.rendered.contains("Usage:"));
}

#[test]
fn classify_cli_parse_exit_routes_invalid_args_to_stderr() {
    let parse_err = cli::parse_cli_with_sources(["kei", "--definitely-not-a-real-flag"])
        .expect_err("invalid arg exits through ParseCliError");
    let e = anyhow::Error::from(parse_err).context("while parsing startup args");

    let c = classify_cli_parse_exit(&e).expect("context-wrapped parse error should classify");

    assert_eq!(c.code, 2);
    assert_eq!(c.stream, CliParseRenderStream::Stderr);
    assert!(c.rendered.contains("definitely-not-a-real-flag"));
}

#[test]
fn classify_cli_parse_exit_ignores_non_parse_errors() {
    let e = anyhow::anyhow!("not a cli parse error");

    assert_eq!(classify_cli_parse_exit(&e), None);
}

#[test]
fn classify_exit_error_partial_sync_uses_exit_partial() {
    let e: anyhow::Error = PartialSyncError("2 failed downloads".into()).into();
    let c = classify_exit_error(&e);
    assert_eq!(c, ExitClassification::Partial);
    assert_eq!(c.exit_code(), EXIT_PARTIAL);
    assert_eq!(c.exit_code(), 5);
    assert!(c.should_log());
}

/// A one-shot run stopped by a signal exits 128 + the signal and is not
/// logged as an error; watch mode stops with success.
#[test]
fn classify_exit_error_stopped_one_shot_uses_128_plus_signal() {
    let e = shutdown::stop_result(false).unwrap_err();
    let c = classify_exit_error(&e);
    assert_eq!(c, ExitClassification::Stopped(130));
    assert_eq!(c.exit_code(), 130);
    assert!(!c.should_log());
    assert!(!c.should_suggest_diagnostics());
    assert!(shutdown::stop_result(true).is_ok());
}

/// A full data folder, another kei run holding the account lock (not a
/// sign-in problem, so not 3) and a missing `--yes` or malformed two-factor
/// code are not bugs in kei: exit 1 with no bug-report footer.
#[test]
fn classify_exit_error_needs_user_exits_1_without_the_bug_report_footer() {
    let errors: [anyhow::Error; 3] = [
        crate::disk_space::full::DataFolderFull {
            folder: PathBuf::from("/config"),
        }
        .into(),
        anyhow::Error::from(auth::error::AuthError::LockContention(
            "Another kei instance is running for this account".into(),
        ))
        .context("while opening the state"),
        anyhow::Error::from(NeedsUserError("needs `--yes`".into())).context("reset state"),
    ];
    for e in errors {
        let c = classify_exit_error(&e);
        assert_eq!(c, ExitClassification::NeedsUser, "{e:#}");
        assert_eq!(c.exit_code(), 1);
        assert!(c.should_log());
        assert!(!c.should_suggest_diagnostics());
    }
}

#[test]
fn classify_exit_error_auth_non_2fa_uses_exit_auth() {
    let e: anyhow::Error = auth::error::AuthError::FailedLogin("bad password".into()).into();
    let c = classify_exit_error(&e);
    assert_eq!(c, ExitClassification::Auth);
    assert_eq!(c.exit_code(), EXIT_AUTH);
    assert_eq!(c.exit_code(), 3);
    assert!(c.should_log());
}

#[test]
fn classify_exit_error_terminal_auth_uses_exit_terminal_auth() {
    let e: anyhow::Error = auth::error::AuthError::terminal_apple_auth(
        auth::error::APPLE_ACCOUNT_LOCKED_CODE,
        "Account locked",
    )
    .into();
    let c = classify_exit_error(&e);
    assert_eq!(c, ExitClassification::TerminalAuth);
    assert_eq!(c.exit_code(), EXIT_TERMINAL_AUTH);
    assert_eq!(c.exit_code(), 4);
    assert!(c.should_log());
}

#[test]
fn classify_exit_error_generic_uses_failure() {
    let e = anyhow::anyhow!("disk on fire");
    let c = classify_exit_error(&e);
    assert_eq!(c, ExitClassification::Other);
    assert_eq!(c.exit_code(), 1);
    assert!(c.should_log());
}

#[test]
fn classify_exit_error_walks_anyhow_context() {
    let e: anyhow::Error = anyhow::Error::from(auth::error::AuthError::TwoFactorRequired)
        .context("while validating session")
        .context("during startup");
    assert_eq!(
        classify_exit_error(&e),
        ExitClassification::TwoFactor,
        "context-wrapped 2FA-required must keep the documented auth exit code"
    );

    let e: anyhow::Error =
        anyhow::Error::from(PartialSyncError("3 failed".into())).context("after final retry pass");
    assert_eq!(classify_exit_error(&e), ExitClassification::Partial);

    let e: anyhow::Error = anyhow::Error::from(auth::error::AuthError::terminal_apple_auth(
        auth::error::APPLE_ACCOUNT_LOCKED_CODE,
        "Account locked",
    ))
    .context("while completing SRP login")
    .context("during startup");
    assert_eq!(classify_exit_error(&e), ExitClassification::TerminalAuth);
}

/// Apple's sign-in service answering HTTP 429 or 5xx after kei's retries
/// is not a sign-in the user has to fix, so it is not exit 3.
#[test]
fn classify_exit_error_busy_apple_sign_in_uses_exit_busy() {
    for error in [
        auth::error::AuthError::ApiError {
            code: 429,
            message: "Too Many Requests".into(),
        },
        auth::error::AuthError::ServiceError {
            code: "http_503".into(),
            message: "Service Unavailable".into(),
        },
    ] {
        let e = anyhow::Error::from(error).context("while signing in");
        let c = classify_exit_error(&e);
        assert_eq!(c, ExitClassification::Busy, "{e:#}");
        assert_eq!(c.exit_code(), 6);
        assert!(!c.should_suggest_diagnostics());
    }
    let refused = anyhow::Error::from(auth::error::AuthError::ApiError {
        code: 401,
        message: "Unauthorized".into(),
    });
    assert_eq!(classify_exit_error(&refused), ExitClassification::Auth);
}

#[test]
fn classify_exit_error_codes_are_distinct() {
    let codes = [
        ExitClassification::Partial.exit_code(),
        ExitClassification::Busy.exit_code(),
        ExitClassification::Auth.exit_code(),
        ExitClassification::TerminalAuth.exit_code(),
        ExitClassification::Other.exit_code(),
        ExitClassification::Stopped(130).exit_code(),
        // clap's usage-error code.
        2,
    ];
    let mut sorted: Vec<u8> = codes.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        codes.len(),
        "documented partial, auth, terminal-auth, generic, stop and usage exit codes must be distinct; got {codes:?}"
    );
}
