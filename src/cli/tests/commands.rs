//! Subcommands other than sync and their flags.

use super::*;

#[test]
fn migrate_state_requires_explicit_source_and_ownership_confirmation() {
    assert!(Cli::try_parse_from(["kei", "migrate-state", "--legacy-db", "source.db"]).is_err());
    assert!(Cli::try_parse_from(["kei", "migrate-state", "--confirm-ownership"]).is_err());
    let cli = Cli::try_parse_from([
        "kei",
        "migrate-state",
        "--legacy-db",
        "source.db",
        "--confirm-ownership",
        "--code",
        "123456",
    ])
    .unwrap();
    match cli.command {
        Command::MigrateState(args) => {
            assert_eq!(args.legacy_db, PathBuf::from("source.db"));
            assert!(args.confirm_ownership);
            assert_eq!(args.code.as_deref(), Some("123456"));
        }
        _ => panic!("expected migration command"),
    }
}

/// `import-existing --recent` parses with any value, or none, so the
/// command can give its one "no longer supported" error, and stays out
/// of `--help`.
#[test]
fn import_recent_parses_any_value_and_is_hidden() {
    for args in [
        vec!["kei", "import-existing", "--recent", "100"],
        vec!["kei", "import-existing", "--recent", "30d"],
        vec!["kei", "import-existing", "--recent", "0"],
        vec!["kei", "import-existing", "--recent", "-5"],
        vec!["kei", "import-existing", "--recent"],
    ] {
        let cli = Cli::try_parse_from(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        let Command::ImportExisting(import) = cli.command else {
            panic!("expected import-existing for {args:?}");
        };
        assert!(import.recent.is_some(), "{args:?}");
    }
    let help = Cli::try_parse_from(["kei", "import-existing", "--help"])
        .unwrap_err()
        .to_string();
    assert!(!help.contains("--recent"), "{help}");
}

#[test]
fn test_config_flag_default() {
    let cli = parse(&base_args());
    assert_eq!(cli.config, None);
}

#[test]
fn test_config_flag_custom() {
    let mut args = base_args();
    args.extend(["--config", "/etc/kei.toml"]);
    let cli = parse(&args);
    assert_eq!(cli.config.as_deref(), Some("/etc/kei.toml"));
}

// ── Explicit subcommand required ──────────────────────────────

#[test]
fn test_no_subcommand_requires_command() {
    let _guard = scrub_auth_env();
    let err = Cli::try_parse_from(["kei"]).expect_err("missing command must fail");
    assert_eq!(
        err.kind(),
        clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    );
}

#[test]
fn test_list_albums() {
    let cli = Cli::try_parse_from(["kei", "list", "albums"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::List {
            what: ListCommand::Albums,
            ..
        }
    ));
}

#[test]
fn test_list_libraries() {
    let cli = Cli::try_parse_from(["kei", "list", "libraries"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::List {
            what: ListCommand::Libraries,
            ..
        }
    ));
}

#[test]
fn test_reset_state() {
    let cli = Cli::try_parse_from(["kei", "reset", "state", "--yes"]).unwrap();
    match cli.command {
        Command::Reset {
            what: ResetCommand::State { yes },
        } => assert!(yes),
        _ => panic!("Expected Reset State"),
    }
}

#[test]
fn service_run_still_parses_config_and_runtime_flags() {
    let cli = parse_cli_with_sources([
        "kei",
        "service",
        "run",
        "--config",
        "/etc/kei/config.toml",
        "--skip-created-before",
        "2025-01-01",
    ])
    .unwrap();
    assert_eq!(cli.config.as_deref(), Some("/etc/kei/config.toml"));
    let Command::Service {
        action: ServiceAction::Run(args),
    } = cli.command
    else {
        panic!("expected service run");
    };
    assert_eq!(args.sync.skip_created_before.as_deref(), Some("2025-01-01"));
}

#[test]
fn test_reset_sync_token() {
    let cli = Cli::try_parse_from(["kei", "reset", "sync-token"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::SyncToken { yes: false },
        }
    ));
}

#[test]
fn reset_leftovers_parses() {
    let cli = Cli::try_parse_from(["kei", "reset", "leftovers"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::Leftovers,
        }
    ));
}

#[test]
fn status_leftovers_flag_parses() {
    let cli = Cli::try_parse_from(["kei", "status", "--leftovers"]).unwrap();
    let Command::Status(args) = cli.command else {
        panic!("Expected Status command");
    };
    assert!(args.leftovers && !args.failed && !args.pending && !args.downloaded);
}

#[test]
fn test_reset_sync_token_with_yes() {
    let cli = Cli::try_parse_from(["kei", "reset", "sync-token", "--yes"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::SyncToken { yes: true },
        }
    ));
}

#[test]
fn test_reset_sync_token_with_short_y() {
    let cli = Cli::try_parse_from(["kei", "reset", "sync-token", "-y"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::SyncToken { yes: true },
        }
    ));
}

#[test]
fn test_reset_session() {
    let cli = Cli::try_parse_from(["kei", "reset", "session"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::Session { yes: false },
        }
    ));
}

#[test]
fn test_reset_session_with_yes() {
    let cli = Cli::try_parse_from(["kei", "reset", "session", "--yes"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::Session { yes: true },
        }
    ));
}

#[test]
fn test_reset_session_with_short_y() {
    let cli = Cli::try_parse_from(["kei", "reset", "session", "-y"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::Session { yes: true },
        }
    ));
}

#[test]
fn test_config_show() {
    let cli = Cli::try_parse_from(["kei", "config", "show"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Config {
            action: ConfigAction::Show,
        }
    ));
}

#[test]
fn test_config_setup() {
    let cli = Cli::try_parse_from(["kei", "config", "setup"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Config {
            action: ConfigAction::Setup { output: None },
        }
    ));
}

#[test]
fn test_config_setup_with_output() {
    let cli = Cli::try_parse_from(["kei", "config", "setup", "-o", "/tmp/config.toml"]).unwrap();
    match cli.command {
        Command::Config {
            action: ConfigAction::Setup { output },
        } => assert_eq!(output.as_deref(), Some("/tmp/config.toml")),
        _ => panic!("Expected Config Setup"),
    }
}

#[test]
fn test_sync_subcommand() {
    let cli = Cli::try_parse_from(["kei", "sync"]).unwrap();
    assert!(matches!(cli.command, Command::Sync { .. }));
}

#[test]
fn test_status_subcommand() {
    let cli = Cli::try_parse_from(["kei", "status"]).unwrap();
    assert!(matches!(cli.command, Command::Status(_)));
}

#[test]
fn test_status_with_failed_flag() {
    let cli = Cli::try_parse_from(["kei", "status", "--failed"]).unwrap();
    if let Command::Status(args) = cli.command {
        assert!(args.failed);
        assert!(!args.pending);
        assert!(!args.downloaded);
    } else {
        panic!("Expected Status command");
    }
}

#[test]
fn test_status_with_pending_flag() {
    let cli = Cli::try_parse_from(["kei", "status", "--pending"]).unwrap();
    if let Command::Status(args) = cli.command {
        assert!(!args.failed);
        assert!(args.pending);
        assert!(!args.downloaded);
    } else {
        panic!("Expected Status command");
    }
}

#[test]
fn test_status_with_downloaded_flag() {
    let cli = Cli::try_parse_from(["kei", "status", "--downloaded"]).unwrap();
    if let Command::Status(args) = cli.command {
        assert!(!args.failed);
        assert!(!args.pending);
        assert!(args.downloaded);
    } else {
        panic!("Expected Status command");
    }
}

#[test]
fn test_status_flags_combine() {
    let cli =
        Cli::try_parse_from(["kei", "status", "--failed", "--pending", "--downloaded"]).unwrap();
    if let Command::Status(args) = cli.command {
        assert!(args.failed);
        assert!(args.pending);
        assert!(args.downloaded);
    } else {
        panic!("Expected Status command");
    }
}

// ── import-existing ───────────────────────────────────────────

#[test]
fn test_import_existing_subcommand() {
    let cli = Cli::try_parse_from(["kei", "import-existing"]).unwrap();
    if let Command::ImportExisting(args) = cli.command {
        assert!(args.recent.is_none());
        assert!(!args.dry_run);
    } else {
        panic!("Expected ImportExisting command");
    }
}

#[test]
fn test_import_existing_library_flag_single() {
    let cli = Cli::try_parse_from(["kei", "import-existing", "--library", "SharedSync-ABCD1234"])
        .unwrap();
    if let Command::ImportExisting(args) = cli.command {
        assert_eq!(args.libraries, vec!["SharedSync-ABCD1234".to_string()]);
    } else {
        panic!("Expected ImportExisting command");
    }
}

/// Parity check with `kei sync --library`: import-existing's flag is also
/// repeatable and accepts mixed sentinels, zone names, and `!name`
/// exclusions in one invocation.
#[test]
fn test_import_existing_library_flag_repeatable_with_mixed_grammar() {
    let cli = Cli::try_parse_from([
        "kei",
        "import-existing",
        "--library",
        "primary",
        "--library",
        "SharedSync-ABCD1234",
        "--library",
        "!SharedSync-Photos",
    ])
    .unwrap();
    let Command::ImportExisting(args) = cli.command else {
        panic!("Expected ImportExisting command");
    };
    assert_eq!(
        args.libraries,
        vec![
            "primary".to_string(),
            "SharedSync-ABCD1234".to_string(),
            "!SharedSync-Photos".to_string(),
        ]
    );
}

fn parse_import(extra: &[&str]) -> ImportArgs {
    let mut args = vec!["kei", "import-existing"];
    args.extend(extra.iter().copied());
    let cli = Cli::try_parse_from(args).unwrap();
    match cli.command {
        Command::ImportExisting(a) => a,
        _ => panic!("Expected ImportExisting command"),
    }
}

#[test]
fn import_existing_force_empty_flag_parses_to_true() {
    let _guard = scrub_auth_env();
    unsafe {
        std::env::remove_var("KEI_FORCE_EMPTY");
    }
    let args = parse_import(&["--force-empty"]);
    assert!(args.force_empty);
}

#[test]
fn import_existing_force_empty_default_is_false() {
    let _guard = scrub_auth_env();
    unsafe {
        std::env::remove_var("KEI_FORCE_EMPTY");
    }
    let args = parse_import(&[]);
    assert!(!args.force_empty);
}

#[test]
fn import_existing_force_empty_env_var_parses_to_true() {
    let _guard = scrub_auth_env();
    unsafe {
        std::env::set_var("KEI_FORCE_EMPTY", "true");
    }
    let cli = Cli::try_parse_from(["kei", "import-existing"]).unwrap();
    unsafe {
        std::env::remove_var("KEI_FORCE_EMPTY");
    }
    match cli.command {
        Command::ImportExisting(args) => assert!(args.force_empty),
        _ => panic!("Expected ImportExisting command"),
    }
}

#[test]
fn test_list_albums_library_flag() {
    let cli = Cli::try_parse_from(["kei", "list", "--library", "all", "albums"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::List {
            ref libraries,
            what: ListCommand::Albums,
            ..
        } if libraries == &vec!["all".to_string()]
    ));
}

/// Parity check with `kei sync --library`: list's flag is also
/// repeatable. Pre-fix it was `Option<String>` and a second
/// `--library` silently won, so multi-value users had no way to
/// list across both primary and a specific shared library.
#[test]
fn test_list_albums_library_flag_repeatable() {
    let cli = Cli::try_parse_from([
        "kei",
        "list",
        "--library",
        "primary",
        "--library",
        "SharedSync-ABCD1234",
        "albums",
    ])
    .unwrap();
    match cli.command {
        Command::List {
            libraries,
            what: ListCommand::Albums,
            ..
        } => {
            assert_eq!(
                libraries,
                vec!["primary".to_string(), "SharedSync-ABCD1234".to_string()]
            );
        }
        other => panic!("expected Command::List, got {other:?}"),
    }
}

/// `--library` accepts the v0.13 `!name` exclusion sentinel.
#[test]
fn test_list_albums_library_flag_exclusion() {
    let cli = Cli::try_parse_from([
        "kei",
        "list",
        "--library",
        "all",
        "--library",
        "!SharedSync-ABCD1234",
        "albums",
    ])
    .unwrap();
    match cli.command {
        Command::List {
            libraries,
            what: ListCommand::Albums,
            ..
        } => {
            assert_eq!(
                libraries,
                vec!["all".to_string(), "!SharedSync-ABCD1234".to_string()]
            );
        }
        other => panic!("expected Command::List, got {other:?}"),
    }
}

/// `kei list libraries` also accepts the same flag grammar; the
/// flag is parsed regardless of subcommand and is ignored on the
/// libraries side (it's documented as albums-only).
#[test]
fn test_list_libraries_library_flag_repeatable() {
    let cli = Cli::try_parse_from([
        "kei",
        "list",
        "--library",
        "primary",
        "--library",
        "shared",
        "libraries",
    ])
    .unwrap();
    match cli.command {
        Command::List {
            libraries,
            what: ListCommand::Libraries,
            ..
        } => {
            assert_eq!(libraries, vec!["primary".to_string(), "shared".to_string()]);
        }
        other => panic!("expected Command::List, got {other:?}"),
    }
}

#[test]
fn test_verify_subcommand() {
    let cli = Cli::try_parse_from(["kei", "verify", "--checksums"]).unwrap();
    if let Command::Verify(args) = cli.command {
        assert!(args.checksums);
    } else {
        panic!("Expected Verify command");
    }
}

#[test]
fn test_reconcile_subcommand() {
    let cli = Cli::try_parse_from(["kei", "reconcile"]).unwrap();
    if let Command::Reconcile(args) = cli.command {
        assert!(!args.dry_run);
    } else {
        panic!("Expected Reconcile command");
    }
}

#[test]
fn test_reconcile_dry_run_flag() {
    let cli = Cli::try_parse_from(["kei", "reconcile", "--dry-run"]).unwrap();
    if let Command::Reconcile(args) = cli.command {
        assert!(args.dry_run);
    } else {
        panic!("Expected Reconcile command");
    }
}

#[test]
fn service_run_accepts_own_sync_flags() {
    Cli::try_parse_from([
        "kei",
        "service",
        "run",
        "--skip-created-before",
        "2025-01-01",
        "--dry-run",
    ])
    .expect("service run must accept its own sync flags");
}
