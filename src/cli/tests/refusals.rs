//! Removed and misplaced flags and commands, and the guidance kei prints for them.

use super::*;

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

// ── Global flags work with subcommands ────────────────────────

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
fn removed_flags_refuse_with_their_replacement() {
    let damage = "kei reconcile --inspect-path PATH";
    let doctor = "Run `kei doctor` without it";
    for (command, flag, guidance) in [
        (&["sync"][..], "--repair-truncated", damage),
        (&["sync", "--dry-run"][..], "--repair-truncated", damage),
        (&["service", "run"][..], "--repair-truncated", damage),
        (&["doctor"][..], "--missing-reference-inventory", doctor),
        (
            &["doctor", "--live", "--json"][..],
            "--missing-reference-inventory",
            doctor,
        ),
        (
            &["import-existing"][..],
            "--recent",
            "checks the whole selected library",
        ),
        (
            &["import-existing"][..],
            "--force-empty",
            "there is nothing to import",
        ),
    ] {
        for value in [&[][..], &["5"][..]] {
            let argv = [&["kei"], command, &[flag], value].concat();
            let error = parse_cli_with_sources(&argv).expect_err("removed flag must not parse");
            let rendered = error.rendered();
            assert!(
                rendered.starts_with(&format!(
                    "error: `{flag}` is no longer supported. Nothing was changed."
                )),
                "{argv:?}: {rendered}"
            );
            assert!(rendered.contains(guidance), "{argv:?}: {rendered}");
            assert!(
                rendered.contains("\n\nSee https://"),
                "{argv:?}: {rendered}"
            );
            // Clap suggests this one for --repair-truncated, and it rewrites
            // photos.
            assert!(
                !rendered.contains("--repair-capture-timestamps"),
                "{argv:?}: {rendered}"
            );
            assert_eq!(error.exit_code(), 2, "{argv:?}");
        }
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

// ── Clap-owned command boundary ────────────────────────────────
//
// Sync flags live on `kei sync`, not on the top-level `kei` command. clap
// should reject them before another subcommand can silently swallow them.
#[test]
fn top_level_rejects_each_sync_only_flag_before_status() {
    for flag in [
        &["--dry-run"][..],
        &["--no-progress-bar"],
        &["--skip-created-before", "2025-01-01"],
        &["--skip-created-after", "2025-12-31"],
        &["--only-print-filenames"],
        &["--save-password"],
        &["--refresh-metadata"],
        &["--repair-capture-timestamps"],
        &["--friendly"],
        &["--no-friendly"],
    ] {
        let argv: Vec<_> = ["kei"].iter().chain(flag).chain(&["status"]).collect();
        let err = Cli::try_parse_from(argv).expect_err(flag[0]);
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::UnknownArgument,
            "{flag:?}: {err}"
        );
        assert!(err.to_string().contains(flag[0]), "{flag:?}: {err}");
    }
}
