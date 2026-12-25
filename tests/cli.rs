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

/// A mistyped key, a missing quote and a password that is a number are all
/// refused without printing the password, by doctor and by sync.
#[test]
fn config_errors_never_print_the_password() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("invalid.toml");
    for (line, reason) in [
        (
            "pass = \"73190248\"",
            "line 3, column 1: unknown field `pass`",
        ),
        ("password = \"73190248", "line 3, column "),
        ("password = \"\"\"73190248\n", "line 3, column "),
        ("password = 73190248==", "line 3, column "),
        (
            "password = 73190248",
            "line 3, column 12: `password`: invalid type: integer, expected a string",
        ),
        (
            "domain = \"invalid-doctor@example.com\"",
            "`domain`: unknown variant, expected `com` or `cn`",
        ),
    ] {
        std::fs::write(
            &config,
            format!("[auth]\nusername = \"invalid-doctor@example.com\"\n{line}\n"),
        )
        .unwrap();
        for args in [&["doctor", "--json"][..], &["sync"][..]] {
            let output = common::cmd()
                .env_remove("ICLOUD_USERNAME")
                .env_remove("ICLOUD_PASSWORD")
                .args(args)
                .args(["--config", config.to_str().unwrap()])
                .timeout(std::time::Duration::from_secs(10))
                .assert()
                .failure()
                .get_output()
                .clone();
            let shown = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                !shown.contains("invalid-doctor@example.com") && !shown.contains("73190248"),
                "{args:?} must not quote the config file:\n{shown}"
            );
            assert!(shown.contains(reason), "{args:?} {line}:\n{shown}");
            if args[0] == "doctor" {
                let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert!(
                    report["checks"].as_array().unwrap().iter().any(|check| {
                        check["name"] == "config_parse" && check["status"] == "error"
                    }),
                    "doctor should keep config parse failures in the report: {report:#}"
                );
            }
        }
    }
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

// ── Numeric validation (rejection only — acceptance covered by unit tests)

#[test]
fn removed_sync_flag_error_includes_v020_migration_hint() {
    assert_removed_sync_flag_hint(&["sync", "--download-dir", "/photos"]);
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
        .code(1)
        .stderr(predicate::str::contains("exactly 6 digits"))
        .stderr(predicate::str::contains("98765").not());
    // `-` is not taken as the code itself: with nothing sent there is none.
    submit_code_cmd(&dir)
        .args(["login", "submit-code", "-"])
        .write_stdin("")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("No two-factor code was given"));
}

/// Release builds ignore the test hook that fakes a two-factor challenge: with
/// no session and no password each command stops for the missing password,
/// before any request to Apple. CI builds this target in release for every
/// archive.
#[cfg(not(debug_assertions))]
#[test]
fn release_two_factor_required_hook_is_ignored() {
    for args in [&["login"][..], &["sync"][..], &["service", "run"][..]] {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        // An empty password file keeps kei out of the system keyring.
        let config = common::write_toml_config(
            dir.path(),
            "release-hook",
            &format!(
                "[auth]\nusername = \"test@example.com\"\npassword_file = {}\n[download]\ndirectory = {}\n",
                common::toml_string(&common::password_file("")),
                common::toml_string(photos.to_str().unwrap()),
            ),
        );
        submit_code_cmd(&dir)
            .env("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS", "1")
            .arg("--config")
            .arg(&config)
            .args(args)
            .assert()
            .code(3)
            .stderr(predicate::str::contains("No password was available"))
            .stderr(predicate::str::contains("two-factor code").not());
    }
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

// ── Version flag ────────────────────────────────────────────────────────

#[test]
fn version_flag() {
    common::cmd()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

// ── exit codes ────────────────────────────────────────────────────────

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

// ── KEI_* env vars ────────────────────────────────────────────────────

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

// ── reset with no DB prints message ───────────────────────────────────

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

// ── --report-json removed from public sync CLI ───────────────────────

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
