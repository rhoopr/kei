//! Sign-in subcommands, two-factor codes and password sources.

use super::*;

// ── Global args ───────────────────────────────────────────────

#[test]
fn an_explicit_password_source_wins_over_the_environment_password() {
    for (flag, value) in [
        ("--password-file", "/tmp/pw"),
        ("--password-command", "pass show icloud"),
    ] {
        let mut cli = parse(&["kei", "login", flag, value]);
        let command = &mut cli.command;
        command.inject_env_password(Some("from-env".into()));
        let Command::Login { password, .. } = command else {
            panic!("expected login");
        };
        assert_eq!(password.password, None, "{flag}");
    }
    let mut cli = parse(&["kei", "login"]);
    let command = &mut cli.command;
    command.inject_env_password(Some("from-env".into()));
    let Command::Login { password, .. } = command else {
        panic!("expected login");
    };
    assert_eq!(password.password.as_deref(), Some("from-env"));
}

// ── New subcommands ───────────────────────────────────────────

fn submit_code_input(args: &[&str]) -> Option<CodeInput> {
    let cli = Cli::try_parse_from(args).unwrap();
    match cli.command {
        Command::Login {
            subcommand: Some(LoginCommand::SubmitCode { code }),
            ..
        } => code,
        _ => panic!("Expected Login SubmitCode"),
    }
}

/// The argument is kept as given; `login submit-code` checks it when it reads
/// it, so a malformed code is not echoed in a parse error.
#[test]
fn test_login_submit_code_keeps_the_code_as_given() {
    for code in ["123-456", "12345", "9876543"] {
        assert_eq!(
            submit_code_input(&["kei", "login", "submit-code", code]),
            Some(CodeInput::Given(code.to_string()))
        );
    }
}

#[test]
fn test_login_submit_code_dash_reads_stdin() {
    assert_eq!(
        submit_code_input(&["kei", "login", "submit-code", "-"]),
        Some(CodeInput::Stdin)
    );
}

#[test]
fn test_login_submit_code_blank_reads_stdin() {
    for blank in ["", "  "] {
        assert_eq!(
            submit_code_input(&["kei", "login", "submit-code", blank]),
            Some(CodeInput::Stdin),
            "{blank:?} should read standard input"
        );
    }
}

#[test]
fn password_sources_conflict_with_each_other() {
    let password = ["--password", "pw"];
    let file = ["--password-file", "/tmp/pw.txt"];
    let command = ["--password-command", "echo pw"];
    for (first, second) in [(password, file), (password, command), (file, command)] {
        let mut args = base_args();
        args.extend(first);
        args.extend(second);
        let err = Cli::try_parse_from(&args).unwrap_err();
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{args:?}: {err}"
        );
    }
}

#[test]
fn save_password_flag_can_save_the_environment_password() {
    let _guard = scrub_auth_env();
    let mut args = base_args();
    args.push("--save-password");
    let mut cli = parse(&args);
    cli.command.inject_env_password(Some("from-env".into()));
    let Command::Sync { sync, password, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert!(sync.save_password);
    assert_eq!(password.password.as_deref(), Some("from-env"));
}

// ── Input validation ───────────────────────────────────────────

#[test]
fn test_empty_password_rejected() {
    let mut args = base_args();
    args.extend(["--password", ""]);
    let err = Cli::try_parse_from(&args).unwrap_err();
    assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
    assert!(err.to_string().contains("value must not be empty"), "{err}");
}
