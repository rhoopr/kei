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
fn test_reset_sync_token() {
    let cli = Cli::try_parse_from(["kei", "reset", "sync-token"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Reset {
            what: ResetCommand::SyncToken { yes: false },
        }
    ));
}

// ── import-existing ───────────────────────────────────────────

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
