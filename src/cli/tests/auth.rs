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
fn test_password_conflicts_with_password_file() {
    let mut args = base_args();
    args.extend(["--password", "pw", "--password-file", "/tmp/pw.txt"]);
    assert!(Cli::try_parse_from(&args).is_err());
}

#[test]
fn test_password_conflicts_with_password_command() {
    let mut args = base_args();
    args.extend(["--password", "pw", "--password-command", "echo pw"]);
    assert!(Cli::try_parse_from(&args).is_err());
}

#[test]
fn test_password_file_conflicts_with_password_command() {
    let mut args = base_args();
    args.extend([
        "--password-file",
        "/tmp/pw",
        "--password-command",
        "echo pw",
    ]);
    assert!(Cli::try_parse_from(&args).is_err());
}

#[test]
fn test_save_password_flag() {
    let mut args = base_args();
    args.push("--save-password");
    let cli = parse(&args);
    let Command::Sync { sync, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert!(sync.save_password);
}

// ── Input validation ───────────────────────────────────────────

#[test]
fn test_empty_password_rejected() {
    let mut args = base_args();
    args.extend(["--password", ""]);
    assert!(Cli::try_parse_from(&args).is_err());
}
