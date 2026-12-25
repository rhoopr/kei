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
