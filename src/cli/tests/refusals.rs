//! Removed and misplaced flags and commands, and the guidance kei prints for them.

use super::*;

#[test]
fn command_context_uses_clap_subcommand_metadata() {
    let command = <Cli as clap::CommandFactory>::command();
    for subcommand in command.get_subcommands() {
        let subcommand_name = subcommand.get_name();
        let argv = [
            OsString::from("kei"),
            OsString::from(subcommand_name),
            OsString::from("--download-dir"),
            OsString::from("/photos"),
        ];
        assert_eq!(
            command_context_from_argv(&argv),
            Some(subcommand_name),
            "subcommand `{subcommand_name}` should be discovered from clap metadata"
        );
    }
}

#[test]
fn removed_sync_surface_hint_stays_on_sync_like_commands() {
    for argv in [
        &["kei", "--download-dir", "/photos"][..],
        &["kei", "sync", "--download-dir", "/photos"][..],
        &["kei", "import-existing", "--download-dir", "/photos"][..],
        &["kei", "service", "run", "--download-dir", "/photos"][..],
    ] {
        let err = parse_cli_with_sources(argv).expect_err("removed flag must fail");
        assert!(
            err.rendered()
                .contains("v0.20 removed durable sync CLI flags"),
            "sync-like command should include migration hint: {}",
            err.rendered()
        );
    }
}

#[test]
fn removed_sync_surface_hint_skips_other_metadata_commands() {
    for argv in [
        &["kei", "doctor", "--download-dir", "/photos"][..],
        &["kei", "manifest", "--download-dir", "/photos"][..],
        &["kei", "install", "--download-dir", "/photos"][..],
        &["kei", "service", "status", "--download-dir", "/photos"][..],
    ] {
        let err = parse_cli_with_sources(argv).expect_err("removed flag must fail");
        assert!(
            !err.rendered()
                .contains("v0.20 removed durable sync CLI flags"),
            "non-sync command should not include migration hint: {}",
            err.rendered()
        );
    }
}

#[test]
fn retired_sync_counts_fail_with_supported_fixed_date_guidance() {
    for command in [vec!["sync"], vec!["service", "run"]] {
        for (flag, value) in [
            ("--recent", "100"),
            ("--recent", "30d"),
            ("--recent-scope", "global"),
        ] {
            let mut args = vec!["kei"];
            args.extend(command.iter().copied());
            args.extend([flag, value]);
            let error = parse_cli_with_sources(args).unwrap_err();
            assert_eq!(error.exit_code(), 2);
            assert!(
                error
                    .rendered()
                    .contains("count selection is no longer supported")
            );
            assert!(error.rendered().contains("--skip-created-before"));
            assert!(!error.rendered().contains("recent = 100"));
        }
    }
}

#[test]
fn test_username_global_removed() {
    assert_removed_global_option("--username", "test@example.com");
}

#[test]
fn test_domain_global_removed() {
    assert_removed_global_option("--domain", "cn");
}

#[test]
fn test_data_dir_global_removed() {
    assert_removed_global_option("--data-dir", "/config");
}

#[test]
fn test_no_subcommand_with_sync_flag_rejected() {
    assert_removed_sync_option(&["--download-dir", "/photos"]);
}

#[test]
fn removed_service_commands_refuse_with_background_sync_guidance() {
    for (argv, removed) in [
        (&["kei", "install"][..], "kei install"),
        (
            &["kei", "install", "--user", "--dry-run"][..],
            "kei install",
        ),
        (&["kei", "install", "--system"][..], "kei install"),
        (&["kei", "install", "--user", "--system"][..], "kei install"),
        (&["kei", "install", "--help"][..], "kei install"),
        (
            &["kei", "--config", "/tmp/kei.toml", "install"][..],
            "kei install",
        ),
        (&["kei", "uninstall"][..], "kei uninstall"),
        (&["kei", "uninstall", "--purge"][..], "kei uninstall"),
        (&["kei", "service", "status"][..], "kei service status"),
        (
            &["kei", "--log-level", "debug", "service", "status"][..],
            "kei service status",
        ),
    ] {
        let err = parse_cli_with_sources(argv).expect_err("removed command must not parse");
        let rendered = err.rendered();
        assert!(
            rendered.starts_with(&format!(
                "error: `{removed}` was removed in v0.30.0. Nothing was changed."
            )),
            "{argv:?}: {rendered}"
        );
        assert!(
            rendered.contains(crate::upgrade_hints::BACKGROUND_SYNC_URL),
            "{argv:?}: {rendered}"
        );
        assert!(
            !rendered.contains("unrecognized subcommand"),
            "{argv:?}: {rendered}"
        );
        assert_eq!(err.exit_code(), 2, "{argv:?}");
        assert!(err.use_stderr(), "{argv:?}");
    }
}

#[test]
fn removed_service_command_guidance_names_each_supervisor_step() {
    let install = parse_cli_with_sources(["kei", "install"]).unwrap_err();
    assert!(install.rendered().contains("sc.exe delete com.rhoopr.kei"));
    assert!(install.rendered().contains("kei service run --config"));
    let uninstall = parse_cli_with_sources(["kei", "uninstall", "--purge"]).unwrap_err();
    assert!(uninstall.rendered().contains("kei uninstall --purge"));
    let status = parse_cli_with_sources(["kei", "service", "status"]).unwrap_err();
    assert!(status.rendered().contains("systemctl --user status kei"));
}

#[test]
fn unrelated_unknown_subcommands_keep_clap_error() {
    for argv in [
        &["kei", "instal"][..],
        &["kei", "list", "status"][..],
        &["kei", "service", "install"][..],
    ] {
        let err = parse_cli_with_sources(argv).expect_err("unknown subcommand");
        assert!(
            err.rendered().contains("unrecognized subcommand"),
            "{argv:?}: {}",
            err.rendered()
        );
        assert!(!err.rendered().contains("background-sync"), "{argv:?}");
        assert_eq!(err.exit_code(), 2);
    }
}

#[test]
fn test_save_password_top_level_before_subcommand_is_rejected() {
    let err = Cli::try_parse_from(["kei", "--save-password", "sync"]).unwrap_err();
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}

// ── Global flags work with subcommands ────────────────────────

#[test]
fn test_config_global_before_subcommand() {
    let cli = Cli::try_parse_from(["kei", "--config", "/custom/config.toml", "status"]).unwrap();
    assert_eq!(cli.config.as_deref(), Some("/custom/config.toml"));
    assert!(matches!(cli.command, Command::Status(_)));
}

#[test]
fn test_username_global_before_subcommand_removed() {
    let err = Cli::try_parse_from(["kei", "--username", "test@example.com", "sync"])
        .expect_err("removed global option must fail to parse");
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}

#[test]
fn import_existing_strict_flag_has_removal_guidance() {
    for argv in [
        &["kei", "import-existing", "--strict"][..],
        &["kei", "import-existing", "--dry-run", "--strict"][..],
    ] {
        let error = parse_cli_with_sources(argv.iter().copied())
            .expect_err("removed --strict must refuse before startup");
        assert!(
            error
                .rendered
                .contains("strict import is no longer supported"),
            "{}",
            error.rendered
        );
        assert!(error.rendered.contains("[import]"), "{}", error.rendered);
    }
}

#[test]
fn strict_outside_import_existing_gets_no_import_guidance() {
    for argv in [&["kei", "sync", "--strict"][..], &["kei", "--strict"][..]] {
        let error = parse_cli_with_sources(argv.iter().copied())
            .expect_err("--strict is not a sync or global flag");
        assert!(
            !error.rendered.contains("strict import"),
            "{}",
            error.rendered
        );
    }
}

#[test]
fn import_existing_removed_durable_flags_fail() {
    for (flag, value) in [
        ("--download-dir", Some("/tmp")),
        ("-d", Some("/tmp")),
        ("--folder-structure", Some("%Y/%m")),
        ("--folder-structure-albums", Some("{album}")),
        ("--folder-structure-smart-folders", Some("{smart-folder}")),
        ("--file-match-policy", Some("name-id7")),
        ("--size", Some("medium")),
        ("--live-photo-mode", Some("image-only")),
        ("--live-photo-size", Some("medium")),
        ("--live-photo-mov-filename-policy", Some("original")),
        ("--align-raw", Some("original")),
        ("--force-size", None),
        ("--keep-unicode-in-filenames", None),
    ] {
        let mut argv = vec!["kei", "import-existing", flag];
        if let Some(value) = value {
            argv.push(value);
        }
        let err = Cli::try_parse_from(argv).expect_err("removed flag must fail");
        assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
    }
}

// ── Clap-owned command boundary ────────────────────────────────
//
// Sync flags live on `kei sync`, not on the top-level `kei` command. clap
// should reject them before another subcommand can silently swallow them.
#[test]
fn top_level_rejects_skip_videos_before_status() {
    let err = Cli::try_parse_from(["kei", "--skip-videos=true", "status"]).unwrap_err();
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}
#[test]
fn top_level_rejects_skip_photos_before_list_albums() {
    let err = Cli::try_parse_from(["kei", "--skip-photos=true", "list", "albums"]).unwrap_err();
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}
#[test]
fn top_level_rejects_live_photo_mode_before_reset_state() {
    let err = Cli::try_parse_from([
        "kei",
        "--live-photo-mode",
        "skip",
        "reset",
        "state",
        "--yes",
    ])
    .unwrap_err();
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}

#[test]
fn top_level_rejects_value_flag_before_verify() {
    let err = Cli::try_parse_from(["kei", "--download-dir", "/photos", "verify"])
        .expect_err("parse must reject");
    let err = err.to_string();
    assert!(err.contains("--download-dir"), "got: {err}");
}

#[test]
fn top_level_rejects_threads_before_reconcile() {
    let err =
        Cli::try_parse_from(["kei", "--threads", "4", "reconcile"]).expect_err("parse must reject");
    let err = err.to_string();
    assert!(err.contains("--threads"), "got: {err}");
}

#[test]
fn top_level_rejects_dry_run_before_status() {
    let err = Cli::try_parse_from(["kei", "--dry-run", "status"]).expect_err("parse must reject");
    let err = err.to_string();
    assert!(err.contains("--dry-run"), "got: {err}");
}

#[test]
fn top_level_rejects_album_before_password_set() {
    let err = Cli::try_parse_from(["kei", "--album", "Vacation", "password", "set"])
        .expect_err("parse must reject");
    let err = err.to_string();
    assert!(err.contains("--album"), "got: {err}");
}

#[test]
fn removed_auth_only_flag_is_rejected() {
    let err = Cli::try_parse_from(["kei", "--auth-only", "status"])
        .expect_err("parse must reject removed flag")
        .to_string();
    assert!(err.contains("--auth-only"), "got: {err}");
}
#[test]
fn top_level_rejects_first_offending_sync_flag() {
    let err = Cli::try_parse_from([
        "kei",
        "--dry-run",
        "--only-print-filenames",
        "--recent",
        "100",
        "status",
    ])
    .expect_err("parse must reject")
    .to_string();
    assert!(err.contains("--dry-run"), "got: {err}");
}

#[test]
fn sync_subcommand_accepts_sync_flags() {
    Cli::try_parse_from([
        "kei",
        "sync",
        "--friendly",
        "--skip-created-before",
        "2025-01-01",
    ])
    .expect("explicit sync subcommand with kept sync flags must parse");
}
#[test]
fn top_level_sync_flag_before_sync_subcommand_is_rejected() {
    let err = Cli::try_parse_from(["kei", "--friendly", "--recent", "100", "sync"])
        .expect_err("top-level sync flags must not parse before subcommand");
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}
#[test]
fn retry_failed_with_sync_flag_has_migration_guidance() {
    let error = parse_cli_with_sources([
        "kei",
        "sync",
        "--retry-failed",
        "--skip-created-before",
        "2025-01-01",
    ])
    .expect_err("retired retry-only selection must refuse before startup");
    assert!(error.rendered.contains("--retry-failed is retired"));
    assert!(error.rendered.contains("Run `kei sync`"));
}

#[test]
fn kept_global_flags_parse_before_non_sync_subcommand() {
    Cli::try_parse_from(["kei", "--log-level", "debug", "status"])
        .expect("global flags must parse with any subcommand");
}

#[test]
fn status_with_no_top_level_flags_parses() {
    Cli::try_parse_from(["kei", "status"]).expect("plain `kei status` must parse");
}

#[test]
fn service_run_rejects_friendly_flag() {
    let err = Cli::try_parse_from(["kei", "service", "run", "--friendly"])
        .expect_err("service run does not expose friendly mode")
        .to_string();
    assert!(err.contains("--friendly"), "got: {err}");
}

#[test]
fn service_status_rejects_sync_flags() {
    let err = Cli::try_parse_from(["kei", "--download-dir", "/photos", "service", "status"])
        .expect_err("parse must reject sync flags with service status")
        .to_string();
    assert!(err.contains("--download-dir"), "got: {err}");
}

#[test]
fn top_level_rejects_each_sync_only_flag_before_status() {
    let cases: &[(&str, &[&str])] = &[
        ("skip_videos", &["--skip-videos=true"]),
        ("skip_photos", &["--skip-photos=true"]),
        ("unfiled", &["--unfiled=true"]),
        ("force_size", &["--force-size=true"]),
        ("no_progress_bar", &["--no-progress-bar"]),
        ("keep_unicode", &["--keep-unicode-in-filenames=true"]),
        ("notify_systemd", &["--notify-systemd=true"]),
        ("dry_run", &["--dry-run"]),
        ("friendly", &["--friendly"]),
        ("no_friendly", &["--no-friendly"]),
        ("only_print_filenames", &["--only-print-filenames"]),
        ("save_password", &["--save-password"]),
        ("retry_failed", &["--retry-failed"]),
        ("download_dir", &["--download-dir", "/photos"]),
        ("album", &["--album", "Vacation"]),
        ("smart_folder", &["--smart-folder", "Favorites"]),
        ("filename_exclude", &["--filename-exclude", "*.AAE"]),
        ("library", &["--library", "primary"]),
        ("size", &["--size", "original"]),
        ("live_photo_size", &["--live-photo-size", "original"]),
        ("recent", &["--recent", "100"]),
        ("threads", &["--threads", "4"]),
        ("bandwidth_limit", &["--bandwidth-limit", "10M"]),
        ("live_photo_mode", &["--live-photo-mode", "skip"]),
        ("folder_structure", &["--folder-structure", "%Y/%m"]),
        (
            "folder_structure_albums",
            &["--folder-structure-albums", "{album}"],
        ),
        (
            "folder_structure_smart_folders",
            &["--folder-structure-smart-folders", "{smart-folder}"],
        ),
        ("watch_with_interval", &["--watch-with-interval", "3600"]),
        (
            "live_photo_mov_filename_policy",
            &["--live-photo-mov-filename-policy", "original"],
        ),
        ("align_raw", &["--align-raw", "original"]),
        (
            "file_match_policy",
            &["--file-match-policy", "name-size-dedup-with-suffix"],
        ),
        (
            "skip_created_before",
            &["--skip-created-before", "2025-01-01"],
        ),
        (
            "skip_created_after",
            &["--skip-created-after", "2025-12-31"],
        ),
        ("max_retries", &["--max-retries", "3"]),
        ("temp_suffix", &["--temp-suffix", ".part"]),
        ("pid_file", &["--pid-file", "/tmp/kei.pid"]),
        (
            "reconcile_every_n_cycles",
            &["--reconcile-every-n-cycles", "24"],
        ),
        (
            "notification_script",
            &["--notification-script", "/tmp/notify.sh"],
        ),
        ("report_json", &["--report-json", "/tmp/report.json"]),
        ("http_port", &["--http-port", "9090"]),
        ("http_bind", &["--http-bind", "127.0.0.1"]),
        ("max_download_attempts", &["--max-download-attempts", "5"]),
    ];
    for (name, args) in cases {
        let mut argv: Vec<&str> = vec!["kei"];
        argv.extend_from_slice(args);
        argv.push("status");
        let result = Cli::try_parse_from(&argv);
        assert!(
            result.is_err(),
            "clap must reject sync-only flag `{name}` ({args:?}) before status; got {result:?}"
        );
    }
}
