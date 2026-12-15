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

#[test]
fn test_login_subcommand() {
    let cli = Cli::try_parse_from(["kei", "login"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Login {
            subcommand: None,
            ..
        }
    ));
}

#[test]
fn test_login_get_code() {
    let cli = Cli::try_parse_from(["kei", "login", "get-code"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Login {
            subcommand: Some(LoginCommand::GetCode),
            ..
        }
    ));
}

#[test]
fn test_login_submit_code() {
    let cli = Cli::try_parse_from(["kei", "login", "submit-code", "123456"]).unwrap();
    match cli.command {
        Command::Login {
            subcommand: Some(LoginCommand::SubmitCode { code }),
            ..
        } => assert_eq!(code, Some(CodeInput::Given("123456".to_string()))),
        _ => panic!("Expected Login SubmitCode"),
    }
}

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

#[test]
fn test_login_submit_code_normalizes_separators() {
    assert_eq!(
        submit_code_input(&["kei", "login", "submit-code", "123-456"]),
        Some(CodeInput::Given("123456".to_string()))
    );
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
fn test_login_submit_code_rejects_malformed_code() {
    for bad in ["12345", "1234567", "abcdef", "12-34"] {
        assert!(
            Cli::try_parse_from(["kei", "login", "submit-code", bad]).is_err(),
            "{bad:?} should be rejected"
        );
    }
}

#[test]
fn test_password_set() {
    let cli = Cli::try_parse_from(["kei", "password", "set"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Password {
            action: PasswordAction::Set,
            ..
        }
    ));
}

#[test]
fn test_password_clear() {
    let cli = Cli::try_parse_from(["kei", "password", "clear"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Password {
            action: PasswordAction::Clear,
            ..
        }
    ));
}

#[test]
fn test_password_backend() {
    let cli = Cli::try_parse_from(["kei", "password", "backend"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Password {
            action: PasswordAction::Backend,
            ..
        }
    ));
}

#[test]
fn test_password_flag() {
    let mut args = base_args();
    args.extend(["--password", "secret123"]);
    let cli = parse(&args);
    let Command::Sync { password, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert_eq!(password.password.as_deref(), Some("secret123"));
}

#[test]
fn test_password_file_flag() {
    let _guard = scrub_auth_env();
    let mut args = base_args();
    args.extend(["--password-file", "/run/secrets/pw"]);
    let cli = parse(&args);
    let Command::Sync { password, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert_eq!(password.password_file.as_deref(), Some("/run/secrets/pw"));
}

#[test]
fn test_password_command_flag() {
    let _guard = scrub_auth_env();
    let mut args = base_args();
    args.extend(["--password-command", "op read 'op://vault/icloud/pw'"]);
    let cli = parse(&args);
    let Command::Sync { password, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert_eq!(
        password.password_command.as_deref(),
        Some("op read 'op://vault/icloud/pw'")
    );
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
fn test_empty_username_rejected() {
    assert_removed_global_option("--username", "");
}

#[test]
fn test_empty_password_rejected() {
    let mut args = base_args();
    args.extend(["--password", ""]);
    assert!(Cli::try_parse_from(&args).is_err());
}

#[test]
fn test_submit_code_rejects_non_digits() {
    assert!(Cli::try_parse_from(["kei", "login", "submit-code", "abcdef"]).is_err());
}

#[test]
fn test_submit_code_rejects_too_short() {
    assert!(Cli::try_parse_from(["kei", "login", "submit-code", "12345"]).is_err());
}

#[test]
fn test_submit_code_rejects_too_long() {
    assert!(Cli::try_parse_from(["kei", "login", "submit-code", "1234567"]).is_err());
}
