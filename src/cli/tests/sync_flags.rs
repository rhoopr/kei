//! Sync flags and the values they accept.

use super::*;

#[test]
fn test_sync_retry_failed_flag() {
    assert_removed_sync_flag(&["kei", "sync", "--retry-failed"]);
}

// ── Legacy subcommand compat ──────────────────────────────────
#[test]
fn test_max_download_attempts_cli_parse() {
    assert_removed_sync_flag(&["kei", "sync", "--max-download-attempts", "5"]);
}
#[test]
fn test_max_download_attempts_defaults_to_none() {
    assert_removed_sync_flag(&["kei", "sync", "--max-download-attempts", "5"]);
}

#[test]
fn sync_refresh_metadata_parses_to_struct_field() {
    let Command::Sync { sync, .. } = Cli::try_parse_from(["kei", "sync", "--refresh-metadata"])
        .unwrap()
        .command
    else {
        panic!("expected Sync command");
    };
    assert!(sync.refresh_metadata);
}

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
fn sync_repair_truncated_parses_to_struct_field() {
    let Command::Sync { sync, .. } = Cli::try_parse_from(["kei", "sync", "--repair-truncated"])
        .unwrap()
        .command
    else {
        panic!("expected Sync command");
    };
    assert!(sync.repair_truncated);
}

#[test]
fn sync_repair_truncated_rejects_non_download_modes() {
    for conflicting in ["--dry-run", "--only-print-filenames", "--refresh-metadata"] {
        assert!(
            Cli::try_parse_from(["kei", "sync", "--repair-truncated", conflicting]).is_err(),
            "{conflicting} must conflict with --repair-truncated"
        );
    }
}

// ── Sync args ─────────────────────────────────────────────────
#[test]
fn test_library_accepts_custom_value() {
    assert_removed_sync_flag(&["kei", "--library", "SharedSync-ABCD1234"]);
}
#[test]
fn test_library_repeatable_with_sentinels() {
    assert_removed_sync_flag(&["kei", "--library", "primary", "--library", "shared"]);
}
#[test]
fn test_bandwidth_limit_bare_bytes() {
    assert_removed_sync_option(&["--bandwidth-limit", "1024"]);
}
#[test]
fn test_bandwidth_limit_decimal_suffixes() {
    assert_removed_sync_option(&["--bandwidth-limit", "1.5M"]);
}

#[test]
fn test_bandwidth_limit_binary_suffix() {
    assert_removed_sync_option(&["--bandwidth-limit", "2Mi"]);
}

#[test]
fn test_max_retries_custom() {
    assert_removed_sync_option(&["--max-retries", "10"]);
}
#[test]
fn test_max_retries_zero_disables() {
    assert_removed_sync_option(&["--max-retries", "0"]);
}
#[test]
fn test_temp_suffix_custom() {
    assert_removed_sync_option(&["--temp-suffix", ".downloading"]);
}
#[test]
fn test_skip_videos_flag() {
    assert_removed_sync_option(&["--skip-videos"]);
}

#[test]
fn test_unfiled_flag_bare_true() {
    assert_removed_sync_option(&["--unfiled"]);
}
#[test]
fn test_unfiled_flag_explicit_false() {
    assert_removed_sync_option(&["--unfiled", "false"]);
}

#[test]
fn test_unfiled_flag_explicit_true() {
    assert_removed_sync_option(&["--unfiled", "true"]);
}

#[test]
fn test_skip_videos_explicit_false() {
    assert_removed_sync_option(&["--skip-videos", "false"]);
}
#[test]
fn test_skip_photos_flag() {
    assert_removed_sync_option(&["--skip-photos"]);
}
#[test]
fn test_force_size_flag() {
    assert_removed_sync_option(&["--force-size"]);
}
#[cfg(feature = "xmp")]
#[test]
fn test_set_exif_datetime_flag() {
    assert_removed_sync_option(&["--set-exif-datetime"]);
}
#[cfg(feature = "xmp")]
#[test]
fn test_embed_xmp_flag() {
    assert_removed_sync_option(&["--embed-xmp"]);
}
#[cfg(feature = "xmp")]
#[test]
fn test_embed_xmp_flag_explicit_false() {
    assert_removed_sync_option(&["--embed-xmp=false"]);
}
#[cfg(feature = "xmp")]
#[test]
fn test_xmp_sidecar_flag() {
    assert_removed_sync_option(&["--xmp-sidecar"]);
}

#[test]
fn test_no_progress_bar_flag() {
    let mut args = base_args();
    args.push("--no-progress-bar");
    let cli = parse(&args);
    let Command::Sync { sync, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert!(sync.no_progress_bar);
}
#[test]
fn test_no_progress_bar_rejects_value() {
    for value in ["true", "false"] {
        let flag = format!("--no-progress-bar={value}");

        let mut args = base_args();
        args.push("--no-progress-bar");
        args.push(value);
        assert!(Cli::try_parse_from(&args).is_err());

        assert!(Cli::try_parse_from(["kei", "sync", flag.as_str()]).is_err());
        assert!(Cli::try_parse_from(["kei", flag.as_str(), "sync"]).is_err());
    }
}
#[test]
fn test_keep_unicode_in_filenames_flag() {
    assert_removed_sync_option(&["--keep-unicode-in-filenames"]);
}
#[test]
fn test_notify_systemd_flag() {
    assert_removed_sync_option(&["--notify-systemd"]);
}
#[test]
fn test_pid_file_flag() {
    assert_removed_sync_option(&["--pid-file", "/tmp/kei.pid"]);
}
#[test]
fn test_reconcile_every_n_cycles_flag() {
    assert_removed_sync_option(&["--reconcile-every-n-cycles", "24"]);
}

// The flag and the TOML key are both removed; any value is refused.
#[test]
fn test_reconcile_every_n_cycles_rejects_zero() {
    assert_removed_sync_option(&["--reconcile-every-n-cycles", "0"]);
}
#[test]
fn test_notification_script_flag() {
    assert_removed_sync_option(&["--notification-script", "/tmp/notify.sh"]);
}
#[test]
fn test_report_json_flag() {
    assert_removed_sync_option(&["--report-json", "/tmp/run.json"]);
}

// ── Enum variants ──────────────────────────────────────────────
#[test]
fn test_size_all_variants() {
    assert_removed_sync_option(&["--size", "medium"]);
}
#[test]
fn test_live_photo_size_all_variants() {
    assert_removed_sync_option(&["--live-photo-size", "medium"]);
}
#[test]
fn test_live_photo_mov_filename_policy_all_variants() {
    assert_removed_sync_option(&["--live-photo-mov-filename-policy", "original"]);
}
#[test]
fn test_align_raw_all_variants() {
    assert_removed_sync_option(&["--align-raw", "prefer-original"]);
}

#[test]
fn test_align_raw_rejects_invalid() {
    let mut args = base_args();
    args.extend(["--align-raw", "bogus"]);
    assert!(Cli::try_parse_from(&args).is_err());
}
#[test]
fn test_file_match_policy_all_variants() {
    assert_removed_sync_option(&["--file-match-policy", "name-id7"]);
}

#[test]
fn test_log_level_all_variants() {
    for (input, expected) in [
        ("debug", LogLevel::Debug),
        ("info", LogLevel::Info),
        ("warn", LogLevel::Warn),
        ("error", LogLevel::Error),
    ] {
        let mut args = base_args();
        args.extend(["--log-level", input]);
        let cli = parse(&args);
        assert_eq!(cli.log_level, Some(expected), "log_level variant: {input}");
    }
}

// ── Optional value flags ───────────────────────────────────────
#[test]
fn test_folder_structure_custom() {
    assert_removed_sync_option(&["--folder-structure", "%Y-%m"]);
}
#[test]
fn test_download_dir_custom() {
    assert_removed_sync_option(&["--download-dir", "/photos"]);
}
#[test]
fn test_watch_with_interval() {
    assert_removed_sync_option(&["--watch-with-interval", "3600"]);
}
#[test]
fn test_watch_with_interval_rejects_below_minimum() {
    assert_removed_sync_option(&["--watch-with-interval", "59"]);
}
#[test]
fn test_watch_with_interval_rejects_above_maximum() {
    assert_removed_sync_option(&["--watch-with-interval", "86401"]);
}

#[test]
fn test_skip_created_before() {
    let mut args = base_args();
    args.extend(["--skip-created-before", "2024-01-01"]);
    let cli = parse(&args);
    let Command::Sync { sync, .. } = cli.command else {
        panic!("expected Sync command");
    };
    assert_eq!(sync.skip_created_before.as_deref(), Some("2024-01-01"));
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
    for value in ["2024-01-01", "2025-06-01T14:30:00"] {
        let cli = parse(&[
            "kei",
            "sync",
            "--skip-created-before",
            value,
            "--skip-created-after",
            value,
        ]);
        let Command::Sync { sync, .. } = cli.command else {
            panic!("expected sync command");
        };
        assert_eq!(sync.skip_created_before.as_deref(), Some(value));
        assert_eq!(sync.skip_created_after.as_deref(), Some(value));
    }
}
#[test]
fn test_albums_multiple() {
    assert_removed_sync_option(&["--album", "Favorites", "--album", "Vacation"]);
}
#[test]
fn test_album_all_accepted() {
    assert_removed_sync_flag(&["kei", "-a", "all"]);
}

#[test]
fn test_empty_download_dir_rejected() {
    assert_removed_sync_option(&["--download-dir", ""]);
}

#[test]
fn test_empty_album_rejected() {
    let mut args = base_args();
    args.extend(["--album", ""]);
    assert!(Cli::try_parse_from(&args).is_err());
}

#[test]
fn test_max_retries_rejects_above_100() {
    let mut args = base_args();
    args.extend(["--max-retries", "101"]);
    assert!(Cli::try_parse_from(&args).is_err());
}
#[test]
fn test_max_retries_accepts_100() {
    assert_removed_sync_option(&["--max-retries", "100"]);
}

// ── New filter flags ───────────────────────────────────────────
#[test]
fn test_live_photo_mode_all_variants() {
    assert_removed_sync_option(&["--live-photo-mode", "skip"]);
}

#[test]
fn test_filename_exclude_single() {
    assert_removed_sync_option(&["--filename-exclude", "*.AAE"]);
}
#[test]
fn test_filename_exclude_multiple() {
    assert_removed_sync_option(&["--filename-exclude", "*.AAE,Screenshot*"]);
}

#[test]
fn test_exclude_album_rejected() {
    let mut args = base_args();
    args.extend(["--exclude-album", "Hidden"]);
    assert!(Cli::try_parse_from(args).is_err());
}

// ── friendly_request() resolution ───────────────────────────────────
//
// The helper distils the `--friendly` / `--no-friendly` pair into the
// tristate `logging.rs` actually consumes. Tests here prove clap's
// `overrides_with` wiring matches the documented behaviour: last flag
// wins when both appear, neither set yields `None`.

#[test]
fn friendly_request_none_when_neither_flag() {
    let cli = parse(&["kei", "status"]);
    assert_eq!(cli.friendly_request(), None);
}

#[test]
fn friendly_request_some_true_with_friendly() {
    let cli = parse(&["kei", "sync", "--friendly"]);
    assert_eq!(cli.friendly_request(), Some(true));
}

#[test]
fn friendly_request_some_false_with_no_friendly() {
    let cli = parse(&["kei", "sync", "--no-friendly"]);
    assert_eq!(cli.friendly_request(), Some(false));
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
