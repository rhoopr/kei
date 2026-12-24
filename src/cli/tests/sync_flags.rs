//! Sync flags and the values they accept.

use super::*;

#[test]
fn sync_repair_capture_timestamps_requires_metadata_refresh() {
    assert!(Cli::try_parse_from(["kei", "sync", "--repair-capture-timestamps"]).is_err());

    let Command::Sync { sync, .. } = Cli::try_parse_from([
        "kei",
        "sync",
        "--refresh-metadata",
        "--repair-capture-timestamps",
    ])
    .unwrap()
    .command
    else {
        panic!("expected Sync command");
    };
    assert!(sync.refresh_metadata);
    assert!(sync.repair_capture_timestamps);
}

#[test]
fn sync_refresh_metadata_rejects_non_download_modes() {
    for conflicting in ["--dry-run", "--only-print-filenames"] {
        let err = Cli::try_parse_from(["kei", "sync", "--refresh-metadata", conflicting])
            .expect_err(conflicting);
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{conflicting}: {err}"
        );
    }
}

#[test]
fn test_skip_created_after() {
    let mut args = base_args();
    args.extend(["--skip-created-after", "2025-06-01"]);
    let cli = parse(&args);
    let Command::Sync { sync, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert_eq!(sync.skip_created_after.as_deref(), Some("2025-06-01"));
}

#[test]
fn date_arguments_reject_relative_and_invalid_fixed_values_before_startup() {
    for command in [&["kei", "sync"][..], &["kei", "service", "run"][..]] {
        for flag in ["--skip-created-before", "--skip-created-after"] {
            for value in ["30d", "2025-02-30", "not-a-date"] {
                let args: Vec<_> = command.iter().copied().chain([flag, value]).collect();
                let err = Cli::try_parse_from(args).unwrap_err();
                assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
                let message = err.to_string();
                assert!(message.contains(flag), "{message}");
                assert!(message.contains("fixed date"), "{message}");
                assert!(
                    message.contains("remove") || message.contains("Remove"),
                    "{message}"
                );
            }
        }
    }
}

#[test]
fn date_arguments_preserve_fixed_date_and_datetime_text() {
    for (before, after) in [
        ("2024-01-01", "2025-06-01T14:30:00"),
        ("2024-01-01T14:30:00", "2025-06-01"),
    ] {
        let cli = parse(&[
            "kei",
            "sync",
            "--skip-created-before",
            before,
            "--skip-created-after",
            after,
        ]);
        let Command::Sync { sync, .. } = cli.command else {
            panic!("expected sync command");
        };
        assert_eq!(sync.skip_created_before.as_deref(), Some(before));
        assert_eq!(sync.skip_created_after.as_deref(), Some(after));
    }
}

// ── friendly_request() resolution ───────────────────────────────────
//
// The helper distils the `--friendly` / `--no-friendly` pair into the
// tristate `logging.rs` actually consumes. Tests here prove clap's
// `overrides_with` wiring matches the documented behaviour: last flag
// wins when both appear, neither set yields `None`.

#[test]
fn friendly_request_none_when_neither_flag() {
    for command in ["sync", "status"] {
        let cli = parse(&["kei", command]);
        assert_eq!(cli.friendly_request(), None, "{command}");
    }
}

#[test]
fn friendly_request_last_wins_no_friendly_after_friendly() {
    let cli = parse(&["kei", "sync", "--friendly", "--no-friendly"]);
    assert_eq!(
        cli.friendly_request(),
        Some(false),
        "--no-friendly after --friendly must win via overrides_with"
    );
}

#[test]
fn friendly_request_last_wins_friendly_after_no_friendly() {
    let cli = parse(&["kei", "sync", "--no-friendly", "--friendly"]);
    assert_eq!(
        cli.friendly_request(),
        Some(true),
        "--friendly after --no-friendly must win via overrides_with"
    );
}
