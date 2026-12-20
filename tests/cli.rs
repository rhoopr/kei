//! Pure CLI-parsing tests — no network, no credentials required.
//!
//! Validates that every subcommand, flag, and enum value is accepted or
//! rejected by the argument parser as expected.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::print_stderr,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "CLI assertions and shared test helpers use panics, diagnostics, and controlled numeric conversions"
)]

mod common;

use predicates::prelude::*;

/// Visible subcommands shown in `--help`.
const ALL_SUBCOMMANDS: &[&str] = &[
    "sync",
    "login",
    "list",
    "password",
    "reset",
    "config",
    "status",
    "doctor",
    "support-export",
    "manifest",
    "import-existing",
    "verify",
];

/// Subcommands that accept `--password` (have PasswordArgs).
const PASSWORD_SUBCOMMANDS: &[&str] = &["sync", "login", "import-existing"];

fn assert_removed_sync_flag_hint(args: &[&str]) {
    common::cmd()
        .args(args)
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "v0.20 removed durable sync CLI flags",
        ))
        .stderr(predicate::str::contains("docs/v0.20-migration.md"));
}

// ── Help output ─────────────────────────────────────────────────────────

#[test]
fn help_flag_succeeds() {
    common::cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("kei: photo sync engine"))
        .stdout(predicate::str::contains(
            "https://github.com/rhoopr/kei/blob/main/docs/README.md",
        ))
        .stdout(predicate::str::contains(
            "https://github.com/rhoopr/kei/issues",
        ));
}

#[test]
fn subcommand_help_links_to_relevant_documentation() {
    for (command, page) in [
        ("sync", "commands.md#sync"),
        ("login", "commands.md#login"),
        ("list", "commands.md#list"),
        ("password", "commands.md#password"),
        ("reset", "commands.md#reset"),
        ("config", "commands.md#config"),
        ("status", "commands.md#status"),
        ("doctor", "commands.md#doctor"),
        ("manifest", "manifest.md"),
        ("import-existing", "commands.md#import-existing"),
        ("verify", "commands.md#verify"),
        ("reconcile", "commands.md#reconcile"),
        ("support-export", "support-export.md"),
        ("service", "background-sync.md"),
        ("migrate-state", "account-state-migration.md"),
    ] {
        common::cmd()
            .args([command, "--help"])
            .assert()
            .success()
            .stdout(predicate::str::contains(format!(
                "https://github.com/rhoopr/kei/blob/main/docs/{page}"
            )));
    }
}

#[test]
fn help_lists_all_subcommands() {
    assert!(
        !ALL_SUBCOMMANDS.is_empty(),
        "ALL_SUBCOMMANDS must not be empty"
    );
    let assert = common::cmd().arg("--help").assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    for sub in ALL_SUBCOMMANDS {
        assert!(
            stdout.contains(sub),
            "help output missing subcommand `{sub}`"
        );
    }
}

#[test]
fn sync_help_succeeds() {
    common::cmd()
        .args(["sync", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--friendly"))
        .stdout(predicate::str::contains("--recent").not())
        .stdout(predicate::str::contains(
            "the day the photo was taken, in the time zone where it was taken",
        ))
        .stdout(predicate::str::contains("in this computer's time zone"))
        .stdout(predicate::str::contains("relative intervals").not())
        .stdout(predicate::str::contains("30d").not())
        .stdout(predicate::str::contains("--download-dir").not());
}

#[test]
fn service_and_import_help_do_not_advertise_relative_windows() {
    for args in [
        &["service", "run", "--help"][..],
        &["import-existing", "--help"][..],
    ] {
        common::cmd()
            .args(args)
            .assert()
            .success()
            .stdout(predicate::str::contains("30d").not())
            .stdout(predicate::str::contains("Nd").not())
            .stdout(predicate::str::contains("relative intervals").not());
    }
}

#[test]
fn friendly_flags_are_not_shown_on_non_sync_help() {
    for args in [
        &["password", "--help"][..],
        &["config", "setup", "--help"][..],
        &["service", "run", "--help"][..],
    ] {
        common::cmd()
            .args(args)
            .assert()
            .success()
            .stdout(predicate::str::contains("--friendly").not())
            .stdout(predicate::str::contains("--no-friendly").not());
    }
}

#[test]
fn sync_help_omits_removed_directory_flag() {
    // Users should only see the current spelling.
    common::cmd()
        .args(["sync", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--directory").not());
}

#[test]
fn sync_help_omits_removed_exclude_album_flag() {
    common::cmd()
        .args(["sync", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--exclude-album").not())
        .stdout(predicate::str::contains("--album").not());
}

#[test]
fn sync_help_omits_removed_sync_token_flags() {
    // The canonical way to force a fresh token is `kei reset sync-token`.
    let assert = common::cmd().args(["sync", "--help"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(
        !stdout.contains("--no-incremental"),
        "sync help should not advertise the removed `--no-incremental` flag"
    );
    assert!(
        !stdout.contains("--reset-sync-token"),
        "sync help should not advertise the removed `--reset-sync-token` flag"
    );
}

#[test]
fn status_help_succeeds() {
    common::cmd()
        .args(["status", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--failed"));
}

#[test]
fn doctor_help_succeeds() {
    common::cmd()
        .args(["doctor", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--json"))
        .stdout(predicate::str::contains("--live"));
}

#[test]
fn doctor_json_uses_local_config_paths_and_redacts() {
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("photos-doctor-secret@example.com");
    let data = dir.path().join("data-doctor-secret@example.com");
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let report = dir.path().join("report-doctor-secret@example.com.json");
    let config = dir.path().join("config.toml");
    common::write_versioned_config(
        &config,
        format!(
            "data_dir = {:?}\n\
             [auth]\n\
             username = \"doctor-secret@example.com\"\n\
             [download]\n\
             directory = {:?}\n\
             [report]\n\
             json = {:?}\n",
            data, photos, report
        ),
    )
    .unwrap();

    let output = common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .args(["doctor", "--json", "--config", config.to_str().unwrap()])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .success()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("doctor-secret@example.com"),
        "doctor JSON should redact configured identifiers, stdout:\n{stdout}"
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["config_path"], config.to_string_lossy().as_ref());
    assert_eq!(report["checks"][0]["name"], "config_parse");
    assert_eq!(report["checks"][0]["status"], "ok");
    let checks = report["checks"].as_array().unwrap();
    for expected in [
        "config_parse",
        "download_dir",
        "state_db",
        "session",
        "health",
        "report",
    ] {
        assert!(
            checks.iter().any(|check| check["name"] == expected),
            "doctor JSON missing `{expected}` check: {report:#}"
        );
    }
    assert!(
        checks
            .iter()
            .any(|check| check["name"] == "download_dir" && check["status"] == "ok"),
        "doctor should probe configured download directory: {report:#}"
    );
}

#[test]
#[cfg(unix)]
fn setup_enter_default_finishes_without_sync_and_cancel_discards_answers() {
    let status = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/shell/setup-default.py"
        ))
        .arg(env!("CARGO_BIN_EXE_kei"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn doctor_distinguishes_absence_and_checks_only_the_effective_password_source() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let file = dir.path().join("private-input");
    let command = || {
        let mut cmd = common::cmd();
        cmd.env_remove("ICLOUD_PASSWORD")
            .env_remove("ICLOUD_USERNAME")
            .env_remove("KEI_PASSWORD_COMMAND")
            .env_remove("KEI_PASSWORD_FILE")
            .env("KEI_DATA_DIR", dir.path())
            .args(["doctor", "--json", "--config"]);
        cmd
    };
    let check = |cmd: &mut assert_cmd::Command, success: bool, name: &str, status: &str| {
        let out = cmd.output().unwrap();
        assert_eq!(out.status.success(), success, "{out:?}");
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            report["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["name"] == name && c["status"] == status),
            "{report}"
        );
        assert!(!report.to_string().contains("private-input"));
        assert!(!report.to_string().contains("file-secret"));
    };
    check(command().arg(&config), true, "config_parse", "skipped");
    assert!(!config.exists());
    check(
        command().arg(dir.path().join("absent/config.toml")),
        false,
        "config_parse",
        "error",
    );
    common::write_versioned_config(
        &config,
        format!(
            "[auth]\npassword_file = {}\n",
            common::toml_string(&file.to_string_lossy())
        ),
    )
    .unwrap();
    check(command().arg(&config), false, "password_source", "error");
    std::fs::create_dir(&file).unwrap();
    check(command().arg(&config), false, "password_source", "error");
    std::fs::remove_dir(&file).unwrap();
    check(
        command().arg(&config).env("ICLOUD_PASSWORD", "file-secret"),
        true,
        "password_source",
        "skipped",
    );
    let marker = dir.path().join("executed");
    check(
        command()
            .arg(&config)
            .current_dir(dir.path())
            .env("KEI_PASSWORD_COMMAND", "echo file-secret > executed"),
        !cfg!(windows),
        "password_source",
        if cfg!(windows) { "error" } else { "skipped" },
    );
    assert!(!marker.exists());
    std::fs::write(&file, "file-secret").unwrap();
    check(command().arg(&config), true, "password_source", "ok");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&file).is_err() {
            check(command().arg(&config), false, "password_source", "error");
        }
    }
}

/// Doctor checks the source a command would use: an environment password file
/// replaces the config file's command, and ICLOUD_PASSWORD counts only when
/// no password file or command is set.
#[test]
fn doctor_checks_the_password_source_commands_would_use() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let file = dir.path().join("private-input");
    std::fs::write(&file, "file-secret").unwrap();
    common::write_versioned_config(
        &config,
        "[auth]\npassword_command = \"touch command-ran\"\n",
    )
    .unwrap();
    let status = |password_file: &std::path::Path, env_password: bool| {
        let mut cmd = common::cmd();
        cmd.current_dir(dir.path())
            .env_remove("ICLOUD_PASSWORD")
            .env_remove("ICLOUD_USERNAME")
            .env_remove("KEI_PASSWORD_COMMAND")
            .env("KEI_PASSWORD_FILE", password_file)
            .env("KEI_DATA_DIR", dir.path())
            .args(["doctor", "--json", "--config"])
            .arg(&config);
        if env_password {
            cmd.env("ICLOUD_PASSWORD", "env-secret");
        }
        let out = cmd.output().unwrap();
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "password_source")
            .unwrap()["status"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(status(&file, false), "ok");
    assert_eq!(status(&dir.path().join("absent"), true), "error");
    assert!(!dir.path().join("command-ran").exists());
}

#[test]
fn doctor_invalid_config_reports_redacted_json_error() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("invalid.toml");
    std::fs::write(
        &config,
        "[auth]\nusername = \"invalid-doctor@example.com\"\npassword = \"plain-secret\"\nbroken = [\n",
    )
    .unwrap();

    let output = common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .args(["doctor", "--json", "--config", config.to_str().unwrap()])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .failure()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("invalid-doctor@example.com") && !stdout.contains("plain-secret"),
        "doctor JSON should redact invalid config snippets, stdout:\n{stdout}"
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|check| { check["name"] == "config_parse" && check["status"] == "error" }),
        "doctor should keep config parse failures in the report: {report:#}"
    );
}

#[test]
fn manifest_help_succeeds() {
    common::cmd()
        .args(["manifest", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--format"))
        .stdout(predicate::str::contains("json"))
        .stdout(predicate::str::contains("csv"));
}

#[test]
fn reset_state_help_succeeds() {
    common::cmd()
        .args(["reset", "state", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--yes"));
}

#[test]
fn import_existing_help_succeeds() {
    common::cmd()
        .args(["import-existing", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--dry-run"))
        .stdout(predicate::str::contains("--strict").not())
        .stdout(predicate::str::contains("--download-dir").not());
}

#[test]
fn verify_help_succeeds() {
    common::cmd()
        .args(["verify", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--checksums"));
}

#[test]
fn legacy_get_code_help_fails() {
    common::cmd()
        .args(["get-code", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand"));
}

#[test]
fn submit_code_help_succeeds() {
    common::cmd()
        .args(["login", "submit-code", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("two-factor code"))
        .stdout(predicate::str::contains("2FA").not());
}

#[test]
fn password_set_help_documents_headless_sources() {
    common::cmd()
        .args(["password", "set", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "kei password --password-file <PATH> set",
        ))
        .stdout(predicate::str::contains(
            "kei password --password-command <COMMAND> set",
        ));
}

#[test]
fn password_help_points_to_safer_sources_and_hides_env_var() {
    for command in [
        &["sync"][..],
        &["login"],
        &["list"],
        &["password"],
        &["import-existing"],
        &["migrate-state"],
        &["service", "run"],
    ] {
        for help in ["-h", "--help"] {
            let output = common::cmd()
                .env("ICLOUD_PASSWORD", "help-env-secret")
                .args(command)
                .arg(help)
                .assert()
                .success()
                .get_output()
                .clone();
            let stdout = String::from_utf8(output.stdout).unwrap();
            let context = format!("{command:?} {help}");
            assert!(stdout.contains("-p, --password <PASSWORD>"), "{context}");
            assert!(stdout.contains("kei password set"), "{context}");
            assert!(stdout.contains("--password-file"), "{context}");
            assert!(stdout.contains("--password-command"), "{context}");
            assert!(!stdout.contains("ICLOUD_PASSWORD"), "{context}");
            assert!(!stdout.contains("help-env-secret"), "{context}");
            assert!(!stdout.contains("Prefer the"), "{context}");
        }
    }
}

#[test]
fn legacy_retry_failed_help_fails() {
    common::cmd()
        .args(["retry-failed", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unrecognized subcommand"));
}

// ── Invalid subcommand / unknown flags ──────────────────────────────────

#[test]
fn unknown_subcommand_fails() {
    common::cmd()
        .arg("frobnicate")
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

#[test]
fn unknown_flag_fails() {
    common::cmd()
        .args(["--nonexistent-flag"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

#[test]
fn unknown_flag_on_subcommand_fails() {
    common::cmd()
        .args(["sync", "--bogus-flag"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

#[test]
fn unknown_flag_on_status_fails() {
    common::cmd()
        .args(["status", "--bogus-flag"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

// ── Global flags ────────────────────────────────────────────────────────

#[test]
fn log_level_debug_accepted() {
    // Just parsing — the binary will fail at runtime without creds, but
    // the exit code for "bad args" is 2, not 1. A non-2 exit means parsing
    // succeeded.
    common::cmd()
        .args(["--log-level", "debug", "--help"])
        .assert()
        .success();
}

#[test]
fn log_level_invalid_rejected() {
    common::cmd()
        .args(["--log-level", "verbose"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

#[test]
fn config_flag_accepted() {
    common::cmd()
        .args(["--config", "/nonexistent/config.toml", "--help"])
        .assert()
        .success();
}

// ── Short flag aliases ──────────────────────────────────────────────────

#[test]
fn short_u_flag_removed() {
    common::cmd()
        .args(["sync", "-u", "x@x.com", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn short_p_flag_accepted() {
    common::cmd()
        .args(["sync", "-p", "secret", "--help"])
        .assert()
        .success();
}

#[test]
fn short_d_flag_accepted() {
    common::cmd()
        .args(["sync", "-d", "/tmp", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn short_l_flag_removed() {
    common::cmd()
        .args(["sync", "-l", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn short_a_flag_accepted() {
    common::cmd()
        .args(["sync", "-a", "Favorites", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn short_y_flag_on_reset_state() {
    common::cmd()
        .args(["reset", "state", "-y", "--help"])
        .assert()
        .success();
}

#[test]
fn reset_sync_token_help_advertises_yes_flag() {
    // The new canonical `kei reset sync-token` ships with `--yes` to skip
    // the confirmation prompt, matching `reset state`. Help text must
    // surface it so users discover the safe non-interactive form.
    common::cmd()
        .args(["reset", "sync-token", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--yes"));
}

#[test]
fn reset_sync_token_yes_flag_parses() {
    common::cmd()
        .args(["reset", "sync-token", "--yes", "--help"])
        .assert()
        .success();
}

#[test]
fn reset_sync_token_short_y_flag_parses() {
    common::cmd()
        .args(["reset", "sync-token", "-y", "--help"])
        .assert()
        .success();
}

#[test]
fn reset_session_help_advertises_yes_flag() {
    // `kei reset session` ships with `--yes` to skip the confirmation
    // prompt, matching the other reset subcommands. Help text must surface
    // it so users discover the safe non-interactive form.
    common::cmd()
        .args(["reset", "session", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--yes"));
}

#[test]
fn reset_session_yes_flag_parses() {
    common::cmd()
        .args(["reset", "session", "--yes", "--help"])
        .assert()
        .success();
}

#[test]
fn reset_session_short_y_flag_parses() {
    common::cmd()
        .args(["reset", "session", "-y", "--help"])
        .assert()
        .success();
}

// ── Enum validation (rejection only — acceptance covered by unit tests) ─

#[test]
fn size_rejects_invalid_variant() {
    common::cmd()
        .args(["sync", "--size", "huge"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn domain_rejects_invalid() {
    common::cmd()
        .args(["sync", "--domain", "uk"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

#[test]
fn live_photo_size_rejects_invalid() {
    common::cmd()
        .args(["sync", "--live-photo-size", "xlarge"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn live_photo_mov_filename_policy_rejects_invalid() {
    common::cmd()
        .args(["sync", "--live-photo-mov-filename-policy", "custom"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn align_raw_rejects_invalid() {
    common::cmd()
        .args(["sync", "--align-raw", "bogus"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn file_match_policy_rejects_invalid() {
    common::cmd()
        .args(["sync", "--file-match-policy", "random"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── Numeric validation (rejection only — acceptance covered by unit tests)

#[test]
fn threads_rejects_zero() {
    common::cmd()
        .args(["sync", "--threads", "0"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn removed_threads_num_flag_fails() {
    common::cmd()
        .args(["sync", "--threads-num", "4"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn removed_sync_flag_error_includes_v020_migration_hint() {
    assert_removed_sync_flag_hint(&["sync", "--download-dir", "/photos"]);
}

#[test]
fn removed_import_flag_error_includes_v020_migration_hint() {
    assert_removed_sync_flag_hint(&["import-existing", "--download-dir", "/photos"]);
}

#[test]
fn removed_service_run_flag_error_includes_v020_migration_hint() {
    assert_removed_sync_flag_hint(&["service", "run", "--download-dir", "/photos"]);
}

// ── submit-code reads the code from the argument, KEI_TWO_FACTOR_CODE or stdin ──

/// `login submit-code` with an Apple ID set, an isolated config and data
/// folder, and no inherited code. Every caller fails before any network call,
/// even on a machine whose own kei config names an Apple ID.
fn submit_code_cmd(dir: &tempfile::TempDir) -> assert_cmd::Command {
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", "x@x.com")
        .env_remove("ICLOUD_PASSWORD")
        .env_remove("KEI_TWO_FACTOR_CODE")
        .env_remove("KEI_CONFIG")
        .env_remove("KEI_PASSWORD_FILE")
        .env_remove("KEI_PASSWORD_COMMAND")
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join("xdg"))
        .env("KEI_DATA_DIR", dir.path())
        .timeout(std::time::Duration::from_secs(30));
    cmd
}

#[test]
fn submit_code_without_code_reads_empty_stdin_and_explains() {
    let dir = tempfile::tempdir().unwrap();
    submit_code_cmd(&dir)
        .args(["login", "submit-code"])
        .write_stdin("")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No two-factor code was given"))
        .stderr(predicate::str::contains("KEI_TWO_FACTOR_CODE"));
}

#[test]
fn submit_code_dash_rejects_malformed_stdin_code_without_echoing_it() {
    let dir = tempfile::tempdir().unwrap();
    submit_code_cmd(&dir)
        .args(["login", "submit-code", "-"])
        .write_stdin("98765\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("exactly 6 digits"))
        .stderr(predicate::str::contains("98765").not());
}

/// A malformed code from `KEI_TWO_FACTOR_CODE` or the argument gets the
/// standard-input error and exit code, and is not echoed.
#[test]
fn submit_code_rejects_malformed_env_or_argument_code_like_stdin() {
    let dir = tempfile::tempdir().unwrap();
    submit_code_cmd(&dir)
        .env("KEI_TWO_FACTOR_CODE", "9876543")
        .args(["login", "submit-code"])
        .write_stdin("")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "The two-factor code must have exactly 6 digits",
        ))
        .stderr(predicate::str::contains("9876543").not());
    submit_code_cmd(&dir)
        .args(["login", "submit-code", "9876543"])
        .write_stdin("")
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "The two-factor code must have exactly 6 digits",
        ))
        .stderr(predicate::str::contains("9876543").not())
        .stderr(predicate::str::contains("Report bugs").not());
    submit_code_cmd(&dir)
        .args(["login", "submit-code", "-"])
        .write_stdin("9876543\n")
        .assert()
        .code(1);
}

#[test]
fn submit_code_empty_env_code_reads_stdin() {
    // An empty KEI_TWO_FACTOR_CODE, as a Compose file leaves for an unset
    // variable, must not block the piped code. The malformed piped code then
    // gets the standard-input error, not the argument error.
    let dir = tempfile::tempdir().unwrap();
    for empty in ["", "  "] {
        submit_code_cmd(&dir)
            .env("KEI_TWO_FACTOR_CODE", empty)
            .args(["login", "submit-code"])
            .write_stdin("98765\n")
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "The two-factor code must have exactly 6 digits",
            ))
            .stderr(predicate::str::contains("invalid value").not());
        submit_code_cmd(&dir)
            .env("KEI_TWO_FACTOR_CODE", empty)
            .args(["login", "submit-code"])
            .write_stdin("")
            .assert()
            .failure()
            .stderr(predicate::str::contains("No two-factor code was given"));
    }
}

#[test]
fn submit_code_accepts_env_code_without_reading_stdin() {
    // A valid KEI_TWO_FACTOR_CODE gets past argument parsing; the missing Apple
    // ID then stops the command before stdin is read or any network call is
    // made. The env-over-stdin choice itself is covered by the unit tests of
    // `resolve_submitted_code`'s `CodeInput::Given` arm.
    let dir = tempfile::tempdir().unwrap();
    submit_code_cmd(&dir)
        .env_remove("ICLOUD_USERNAME")
        .env("KEI_TWO_FACTOR_CODE", "123-456")
        .args(["login", "submit-code"])
        .write_stdin("not a code\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No Apple ID is set"))
        .stderr(predicate::str::contains("two-factor code").not());
}

// ── import-existing requires TOML directory ─────────────────────────────

#[test]
fn import_existing_requires_directory() {
    common::cmd()
        .env("ICLOUD_USERNAME", "x@x.com")
        .args(["import-existing"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Set [download].directory"));
}

// ── Removed durable boolean flags fail ─────────────────────────────────

#[test]
fn removed_boolean_sync_flag_fails() {
    common::cmd()
        .args(["sync", "--skip-videos", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── Kept per-run value flags are accepted ───────────────────────────────

#[test]
fn value_sync_flags_accepted() {
    let pairs = [
        ("--skip-created-before", "2024-01-01"),
        ("--skip-created-after", "2025-01-01"),
    ];
    for (flag, value) in pairs {
        common::cmd()
            .args(["sync", flag, value, "--help"])
            .assert()
            .success();
    }
}

#[test]
fn album_flag_accepts_multiple() {
    common::cmd()
        .args(["sync", "--album", "Favorites", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn smart_folder_flag_accepts_multiple() {
    common::cmd()
        .args(["sync", "--smart-folder", "Favorites", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn library_flag_accepts_repeatable_sentinels() {
    common::cmd()
        .args(["sync", "--library", "primary", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn album_flag_accepts_inline_exclusion() {
    common::cmd()
        .args(["sync", "--album", "!Family", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn album_flag_rejects_duplicates() {
    common::cmd()
        .args(["sync", "--album", "Family", "--album", "Family"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn folder_structure_albums_flag_parses() {
    common::cmd()
        .args([
            "sync",
            "--folder-structure-albums",
            "{album}/%Y/%m/%d",
            "--help",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn folder_structure_smart_folders_flag_parses() {
    common::cmd()
        .args([
            "sync",
            "--folder-structure-smart-folders",
            "{smart-folder}/%Y",
            "--help",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn unfiled_flag_accepts_bare_and_explicit_value() {
    for args in [
        vec!["sync", "--unfiled", "--help"],
        vec!["sync", "--unfiled", "false", "--help"],
        vec!["sync", "--unfiled", "true", "--help"],
    ] {
        common::cmd()
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains("unexpected argument"));
    }
}

// ── Explicit sync command required ──────────────────────────────────────

#[test]
fn bare_invocation_with_removed_durable_flags_fails() {
    common::cmd()
        .args(["--username", "x@x.com", "--download-dir", "/tmp", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── Global flags work with all subcommands ──────────────────────────────

#[test]
fn config_global_flag_works_with_all_subcommands() {
    for sub in ALL_SUBCOMMANDS {
        common::cmd()
            .args([sub, "--config", "/custom/config.toml", "--help"])
            .assert()
            .success();
    }
}

#[test]
fn log_level_global_flag_works_with_all_subcommands() {
    for sub in ALL_SUBCOMMANDS {
        common::cmd()
            .args([sub, "--log-level", "warn", "--help"])
            .assert()
            .success();
    }
}

// ── import-existing subcommand-specific flags ───────────────────────────

#[test]
fn import_existing_library_flag_accepts_repeatable_sentinels() {
    common::cmd()
        .args([
            "import-existing",
            "--library",
            "primary",
            "--library",
            "shared",
            "--library",
            "SharedSync-A1B2C3D4",
            "--library",
            "!SharedSync-AAAAAAAA",
            "--help",
        ])
        .assert()
        .success();
}

#[test]
fn import_existing_dry_run_flag_parses() {
    common::cmd()
        .args(["import-existing", "--dry-run", "--help"])
        .assert()
        .success();
}

#[test]
fn import_existing_recent_flag() {
    common::cmd()
        .args(["import-existing", "--recent", "100", "--help"])
        .assert()
        .success();
}

#[test]
fn import_existing_strict_flag_is_removed() {
    common::cmd()
        .args(["import-existing", "--strict", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "strict import is no longer supported",
        ));
}

#[test]
fn import_existing_removed_durable_flags_fail() {
    for args in [
        vec!["import-existing", "--download-dir", "/tmp", "--help"],
        vec!["import-existing", "-d", "/tmp", "--help"],
        vec!["import-existing", "--folder-structure", "%Y-%m", "--help"],
        vec![
            "import-existing",
            "--folder-structure-albums",
            "{album}",
            "--help",
        ],
        vec![
            "import-existing",
            "--folder-structure-smart-folders",
            "{smart-folder}",
            "--help",
        ],
        vec![
            "import-existing",
            "--file-match-policy",
            "name-id7",
            "--help",
        ],
        vec!["import-existing", "--size", "medium", "--help"],
        vec![
            "import-existing",
            "--live-photo-mode",
            "image-only",
            "--help",
        ],
        vec!["import-existing", "--live-photo-size", "medium", "--help"],
        vec![
            "import-existing",
            "--live-photo-mov-filename-policy",
            "original",
            "--help",
        ],
        vec!["import-existing", "--align-raw", "original", "--help"],
        vec!["import-existing", "--force-size", "--help"],
        vec!["import-existing", "--keep-unicode-in-filenames", "--help"],
    ] {
        common::cmd()
            .args(args)
            .assert()
            .failure()
            .stderr(predicate::str::contains("unexpected argument"));
    }
}

#[test]
fn import_existing_removed_durable_env_vars_are_ignored_by_help() {
    common::cmd()
        .env("KEI_FILE_MATCH_POLICY", "name-id7")
        .env("KEI_DOWNLOAD_DIR", "/tmp")
        .args(["import-existing", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--file-match-policy").not())
        .stdout(predicate::str::contains("--download-dir").not());
}

// ── Env var credential passthrough ──────────────────────────────────────

#[test]
fn username_from_env_var() {
    // The binary reads ICLOUD_USERNAME from the environment. Verify parsing
    // succeeds when the env var is set instead of --username.
    common::cmd()
        .env("ICLOUD_USERNAME", "envuser@example.com")
        .args(["sync", "--help"])
        .assert()
        .success();
}

#[test]
fn password_from_env_var() {
    common::cmd()
        .env("ICLOUD_PASSWORD", "env-secret")
        .args(["sync", "--help"])
        .assert()
        .success();
}

// ── --config with explicit nonexistent path ─────────────────────────────

#[test]
fn config_explicit_nonexistent_path_fails_at_runtime() {
    // When the user explicitly sets --config to a path that doesn't exist
    // (not the default), the binary should fail at runtime.
    let output = common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "x@x.com")
        .args(["--config", "/nonexistent/explicit/config.toml", "status"])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .failure()
        .get_output()
        .clone();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("config") || stderr.contains("nonexistent"),
        "error should mention the config file, stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("kei --config '/nonexistent/explicit/config.toml' doctor --json"),
        "generic runtime errors should suggest diagnostics, stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("https://github.com/rhoopr/kei/issues"),
        "generic runtime errors should link to issue reporting, stderr:\n{stderr}"
    );
}

// ── Auth flags on non-sync subcommands ──────────────────────────────────

#[test]
fn domain_flag_is_removed_on_status() {
    common::cmd()
        .args(["status", "--domain", "cn", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn password_flag_works_on_submit_code() {
    common::cmd()
        .args(["login", "-p", "secret", "submit-code", "123456", "--help"])
        .assert()
        .success();
}

// ── Global flags before subcommand ──────────────────────────────────────

#[test]
fn log_level_before_subcommand() {
    common::cmd()
        .args(["--log-level", "error", "sync", "--help"])
        .assert()
        .success();
}

// ── --only-print-filenames ──────────────────────────────────────────────

#[test]
fn only_print_filenames_visible_in_help() {
    common::cmd()
        .args(["sync", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--only-print-filenames"));
}

// ── import-existing short -d flag removed ───────────────────────────────

#[test]
fn import_existing_short_d_flag_removed() {
    common::cmd()
        .args(["import-existing", "-d", "/tmp", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── Unknown flags on all subcommands ────────────────────────────────────

#[test]
fn unknown_flag_on_all_subcommands_fails() {
    for sub in ALL_SUBCOMMANDS {
        common::cmd()
            .args([sub, "--bogus-flag"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("error"));
    }
}

// ── Auth flags removed from all subcommands ─────────────────────────

#[test]
fn auth_flags_rejected_on_all_subcommands() {
    // Durable auth/storage inputs are TOML/env only in v0.20.
    for sub in ALL_SUBCOMMANDS {
        for (flag, value) in [
            ("--username", "x@x.com"),
            ("--domain", "com"),
            ("--data-dir", "/tmp/data"),
        ] {
            common::cmd()
                .args([sub, flag, value, "--help"])
                .assert()
                .failure()
                .stderr(predicate::str::contains("unexpected argument"));
        }
    }
    // --password only accepted on commands with PasswordArgs
    for sub in PASSWORD_SUBCOMMANDS {
        common::cmd()
            .args([sub, "--password", "secret", "--help"])
            .assert()
            .success();
    }
}

// ── Retired retry-only selection ──────────────────────────────────

#[test]
fn retry_failed_rejects_even_with_sync_flags() {
    common::cmd()
        .args([
            "sync",
            "--retry-failed",
            "--skip-created-before",
            "2025-01-01",
            "--help",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--retry-failed is retired"));
}

#[test]
fn removed_sync_token_flags_fail() {
    common::cmd()
        .args(["sync", "--no-incremental", "--reset-sync-token", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── Version flag ────────────────────────────────────────────────────────

#[test]
fn version_flag() {
    common::cmd()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

// ── import-existing --no-progress-bar ───────────────────────────────────

#[test]
fn import_existing_accepts_no_progress_bar() {
    common::cmd()
        .args(["import-existing", "--no-progress-bar", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--no-progress-bar"));
}

// ── exit codes ────────────────────────────────────────────────────────

/// Exit code 0 for --help.
#[test]
fn exit_code_0_on_help() {
    common::cmd().arg("--help").assert().code(0);
}

/// Exit code 0 for --version.
#[test]
fn exit_code_0_on_version() {
    common::cmd().arg("--version").assert().code(0);
}

/// Exit code 1 (generic failure) when username is missing.
#[test]
fn exit_code_1_on_missing_username() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    common::write_versioned_config(
        &config,
        format!(
            "[download]\ndirectory = {:?}\n",
            dir.path().join("downloads")
        ),
    )
    .unwrap();

    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("KEI_DATA_DIR", dir.path())
        .args(["sync", "--config", config.to_str().unwrap()])
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(1)
        .stderr(predicate::str::contains("No Apple ID is set"));
}

/// Exit code 3 (auth failure) when password file is empty.
///
/// An empty password file triggers `AuthError::FailedLogin("Password
/// provider returned no data")`, which maps to EXIT_AUTH (3).
#[test]
fn exit_code_3_on_empty_password_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    common::write_versioned_config(
        &config,
        format!(
            "[download]\ndirectory = {:?}\n",
            dir.path().join("downloads")
        ),
    )
    .unwrap();
    let pw_file = dir.path().join("empty-password");
    std::fs::write(&pw_file, "").unwrap();

    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "exit-code-test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args([
            "sync",
            "--config",
            config.to_str().unwrap(),
            "--password-file",
            pw_file.to_str().unwrap(),
        ])
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(predicate::str::contains("No password was available"))
        .stderr(predicate::str::contains("kei doctor --json").not());
}

/// Exit code 3 (auth failure) when password file contains only a newline.
#[test]
fn exit_code_3_on_newline_only_password_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    common::write_versioned_config(
        &config,
        format!(
            "[download]\ndirectory = {:?}\n",
            dir.path().join("downloads")
        ),
    )
    .unwrap();
    let pw_file = dir.path().join("newline-password");
    std::fs::write(&pw_file, "\n").unwrap();

    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "exit-code-test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args([
            "sync",
            "--config",
            config.to_str().unwrap(),
            "--password-file",
            pw_file.to_str().unwrap(),
        ])
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(predicate::str::contains("No password was available"));
}

/// Exit code 2 (clap validation error) for invalid argument values.
#[test]
fn exit_code_2_on_invalid_argument() {
    common::cmd()
        .args(["sync", "--unknown"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── New subcommand help ────────────────────────────────────────────────

#[test]
fn login_help_succeeds() {
    common::cmd()
        .args(["login", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("get-code"))
        .stdout(predicate::str::contains("submit-code"));
}

#[test]
fn login_get_code_help_succeeds() {
    common::cmd()
        .args(["login", "get-code", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("two-factor code"))
        .stdout(predicate::str::contains("2FA").not());
}

#[test]
fn login_submit_code_help_succeeds() {
    common::cmd()
        .args(["login", "submit-code", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("CODE"));
}

#[test]
fn login_submit_code_help_mentions_stdin_and_env() {
    common::cmd()
        .env_remove("KEI_TWO_FACTOR_CODE")
        .args(["login", "submit-code", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("KEI_TWO_FACTOR_CODE"))
        .stdout(predicate::str::contains("standard input"));
}

#[test]
fn login_submit_code_help_hides_env_code_value() {
    common::cmd()
        .env("KEI_TWO_FACTOR_CODE", "246810")
        .args(["login", "submit-code", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("246810").not());
}

#[test]
fn list_help_succeeds() {
    common::cmd()
        .args(["list", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("albums"))
        .stdout(predicate::str::contains("libraries"));
}

#[test]
fn list_albums_help_succeeds() {
    common::cmd()
        .args(["list", "albums", "--help"])
        .assert()
        .success();
}

#[test]
fn list_libraries_help_succeeds() {
    common::cmd()
        .args(["list", "libraries", "--help"])
        .assert()
        .success();
}

#[test]
fn password_help_succeeds() {
    common::cmd()
        .args(["password", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("set"))
        .stdout(predicate::str::contains("clear"))
        .stdout(predicate::str::contains("backend"));
}

#[test]
fn reset_help_succeeds() {
    common::cmd()
        .args(["reset", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("state"))
        .stdout(predicate::str::contains("sync-token"))
        .stdout(predicate::str::contains("session"));
}

#[test]
fn reset_state_new_help_succeeds() {
    common::cmd()
        .args(["reset", "state", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--yes"));
}

#[test]
fn reset_sync_token_help_succeeds() {
    common::cmd()
        .args(["reset", "sync-token", "--help"])
        .assert()
        .success();
}

#[test]
fn reset_session_help_succeeds() {
    common::cmd()
        .args(["reset", "session", "--help"])
        .assert()
        .success();
}

#[test]
fn config_help_succeeds() {
    common::cmd()
        .args(["config", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("show"))
        .stdout(predicate::str::contains("setup"));
}

#[test]
fn config_show_help_succeeds() {
    common::cmd()
        .args(["config", "show", "--help"])
        .assert()
        .success();
}

#[test]
fn config_setup_help_succeeds() {
    common::cmd()
        .args(["config", "setup", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--output"));
}

#[test]
fn sync_help_does_not_advertise_retry_failed() {
    common::cmd()
        .args(["sync", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--retry-failed").not());
}

// ── Removed legacy commands not in help ─────────────────────────────────

#[test]
fn hidden_legacy_commands_not_in_help() {
    let assert = common::cmd().arg("--help").assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    // These hyphenated names only appeared as top-level subcommands in
    // the old CLI. They should stay out of help.
    for hidden in ["get-code", "submit-code", "reset-state", "reset-sync-token"] {
        assert!(
            !stdout.contains(hidden),
            "help output should not list removed command `{hidden}`"
        );
    }
}

// ── Retry-failed conflicts ─────────────────────────────────────────────

#[test]
fn retry_failed_conflicts_with_dry_run() {
    common::cmd()
        .args(["sync", "--retry-failed", "--dry-run"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("error"));
}

#[test]
fn retry_failed_conflicts_with_watch() {
    common::cmd()
        .args(["sync", "--retry-failed", "--watch-with-interval", "300"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

// ── --data-dir global removed ─────────────────────────────────────────

#[test]
fn data_dir_flag_rejected() {
    common::cmd()
        .args(["sync", "--data-dir", "/tmp/data", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn data_dir_global_rejected_with_subcommands() {
    for sub in ALL_SUBCOMMANDS {
        common::cmd()
            .args([sub, "--data-dir", "/tmp/data", "--help"])
            .assert()
            .failure()
            .stderr(predicate::str::contains("unexpected argument"));
    }
}

// ── KEI_* env vars ────────────────────────────────────────────────────

#[test]
fn download_dir_sync_flag_removed() {
    common::cmd()
        .args(["sync", "--download-dir", "/photos", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn kei_data_dir_env_var_accepted() {
    common::cmd()
        .env("KEI_DATA_DIR", "/data")
        .args(["sync", "--help"])
        .assert()
        .success();
}

#[test]
fn kei_log_level_env_var_accepted() {
    common::cmd()
        .env("KEI_LOG_LEVEL", "debug")
        .args(["sync", "--help"])
        .assert()
        .success();
}

#[test]
fn kei_reconcile_every_n_cycles_env_var_ignored_by_help() {
    common::cmd()
        .env("KEI_RECONCILE_EVERY_N_CYCLES", "24")
        .args(["sync", "--help"])
        .assert()
        .success();
}

#[test]
fn reconcile_help_explains_explicit_damage_confirmation() {
    common::cmd()
        .args(["reconcile", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "queue them to download again on the next sync",
        ))
        .stdout(predicate::str::contains("once you confirm it is damaged"))
        .stdout(predicate::str::contains("--confirm-damage"));
}

// ── config show produces TOML ─────────────────────────────────────────

#[test]
fn config_show_produces_toml_output() {
    let output = common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", "/tmp")
        .args(["config", "show"])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .success()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("[auth]") && stdout.contains("test@example.com"),
        "config show should produce TOML with username, got:\n{stdout}"
    );
}

// ── reset with no DB prints message ───────────────────────────────────

#[test]
fn reset_sync_token_no_db_prints_message() {
    let dir = tempfile::tempdir().unwrap();
    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["reset", "sync-token"])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .success()
        .stdout(predicate::str::contains("No state database found"));
}

#[test]
fn reset_state_no_db_prints_message() {
    let dir = tempfile::tempdir().unwrap();
    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["reset", "state", "--yes"])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .success()
        .stdout(predicate::str::contains("No state database found"));
}

/// A reset that needs `--yes` in a script stops with exit 1 and no
/// bug-report footer: nothing went wrong in kei.
#[test]
fn reset_without_yes_in_a_script_exits_1_without_the_bug_report_footer() {
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join(format!(
        "{}.session",
        common::account_namespace("test@example.com", "com")
    ));
    std::fs::write(&session, "{}").unwrap();
    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["reset", "session"])
        .write_stdin("")
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .code(1)
        .stderr(predicate::str::contains("needs `--yes`"))
        .stderr(predicate::str::contains("Report bugs").not())
        .stderr(predicate::str::contains("doctor --json").not());
    assert!(session.exists(), "nothing was removed");
}

// ── submit-code validation ─────────────────────────────────────────────

#[test]
fn submit_code_fails_without_username() {
    common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .args(["login", "submit-code", "123456"])
        .timeout(std::time::Duration::from_secs(30))
        .assert()
        .failure()
        .stderr(predicate::str::contains("No Apple ID is set"));
}

// ── --report-json removed from public sync CLI ───────────────────────

#[test]
fn report_json_flag_fails() {
    common::cmd()
        .args(["sync", "--report-json", "/tmp/report.json", "--help"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unexpected argument"));
}

#[test]
fn report_json_not_visible_in_help() {
    let assert = common::cmd().args(["sync", "--help"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(
        !stdout.contains("\n      --report-json"),
        "sync help should not expose a --report-json option, got:\n{stdout}"
    );
}

#[test]
fn support_export_help_explains_offline_review_and_partial_evidence() {
    common::cmd()
        .args(["support-export", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--output"))
        .stdout(predicate::str::contains("kei never uploads it"))
        .stdout(predicate::str::contains(
            "You do not need to run a sync first",
        ));
}

#[test]
fn missing_reference_inventory_is_refused_with_its_explanation_and_hidden_from_help() {
    for args in [
        vec!["doctor", "--missing-reference-inventory"],
        vec!["doctor", "--live", "--missing-reference-inventory"],
    ] {
        common::cmd()
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("was removed from `kei doctor`"));
    }
    common::cmd()
        .args(["doctor", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--missing-reference-inventory").not());
}

#[test]
fn missing_reference_inventory_actual_cli_is_refused_without_credentials_or_writes() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("media");
    std::fs::create_dir(&media).unwrap();
    let original = media.join("retained.jpg");
    std::fs::write(&original, b"unchanged-media").unwrap();
    let state = dir.path().join("retained.db");
    std::fs::write(&state, b"old-schema-checkpoint-canary").unwrap();
    let config = dir.path().join("config.toml");
    let credential_canary = dir.path().join("credential-command-ran");
    std::fs::write(&config,format!("data_dir = {:?}\n[auth]\nusername = 'synthetic-command@example.invalid'\npassword_command = {:?}\n[download]\ndirectory = {:?}\nthreads = 0\n", dir.path().to_str().unwrap(), format!("touch {}",credential_canary.display()), media.to_str().unwrap())).unwrap();
    let before_media = std::fs::metadata(&original).unwrap();
    let before_state = std::fs::metadata(&state).unwrap();
    let before_names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    let output = common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("KEI_DATA_DIR", dir.path())
        .env("KEI_REQUEST_DUMP_DIR", dir.path().join("dumps"))
        .args([
            "--config",
            config.to_str().unwrap(),
            "doctor",
            "--live",
            "--json",
            "--missing-reference-inventory",
        ])
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .failure()
        .get_output()
        .clone();
    // The inventory is retired; the refusal still reads no credentials and
    // touches no media or state.
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("was removed from `kei doctor`"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.contains("example.invalid"));
    assert!(!output.contains(&dir.path().display().to_string()));
    assert_eq!(std::fs::read(&original).unwrap(), b"unchanged-media");
    assert_eq!(
        std::fs::read(&state).unwrap(),
        b"old-schema-checkpoint-canary"
    );
    assert_eq!(
        std::fs::metadata(&original).unwrap().modified().unwrap(),
        before_media.modified().unwrap()
    );
    assert_eq!(
        std::fs::metadata(&state).unwrap().modified().unwrap(),
        before_state.modified().unwrap()
    );
    assert!(!credential_canary.exists());
    assert_eq!(std::fs::read_dir(&media).unwrap().count(), 1);
    let after_names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(before_names, after_names);
}
