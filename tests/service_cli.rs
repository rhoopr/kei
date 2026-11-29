//! CLI tests for the service surface that remains after v0.30.0.
//!
//! kei keeps `kei service run`, the long-running worker a supervisor starts.
//! `kei install`, `kei uninstall` and `kei service status` were removed: each
//! is refused with a pointer to `docs/background-sync.md`. `kei status` no
//! longer probes for a registered service, and `[watch].pid_file` is refused.
//!
//! These tests must hold on every target.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    reason = "service assertions and shared test helpers fail with panics and print failure diagnostics"
)]

mod common;

use predicates::prelude::*;
use std::time::Duration;
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(20);
const BACKGROUND_SYNC_URL: &str = "https://github.com/rhoopr/kei/blob/main/docs/background-sync.md";

fn cmd() -> assert_cmd::Command {
    let mut cmd = common::cmd();
    cmd.timeout(TIMEOUT);
    cmd
}

// ── Removed commands ────────────────────────────────────────────────────

#[test]
fn removed_service_commands_are_refused_with_the_background_sync_guide() {
    let home = TempDir::new().expect("tempdir");
    for (args, removed) in [
        (&["install"][..], "kei install"),
        (&["install", "--user"][..], "kei install"),
        (&["install", "--system"][..], "kei install"),
        (&["install", "--dry-run"][..], "kei install"),
        (&["install", "--user", "--dry-run"][..], "kei install"),
        (&["install", "--help"][..], "kei install"),
        (&["uninstall"][..], "kei uninstall"),
        (&["uninstall", "--purge"][..], "kei uninstall"),
        (&["service", "status"][..], "kei service status"),
    ] {
        let output = cmd()
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("xdg"))
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(
            stderr.contains(&format!("`{removed}` was removed in v0.30.0")),
            "{args:?}: {stderr}"
        );
        assert!(stderr.contains(BACKGROUND_SYNC_URL), "{args:?}: {stderr}");
        assert!(
            !stderr.contains("unrecognized subcommand"),
            "{args:?}: {stderr}"
        );
    }
    // Refusal happens while parsing: no config, state or log directory is created.
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}

// ── `kei service run` ───────────────────────────────────────────────────

#[test]
fn service_help_lists_only_run() {
    let assert = cmd().args(["service", "--help"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(stdout.contains("run"), "{stdout}");
    assert!(!stdout.contains("status"), "{stdout}");
    assert!(stdout.contains(BACKGROUND_SYNC_URL), "{stdout}");
}

#[test]
fn service_run_help_inherits_runtime_sync_flags() {
    // `kei service run` shares the reduced runtime SyncArgs. Durable
    // settings are TOML-only and should not be exposed here.
    cmd()
        .args(["service", "run", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--skip-created-before"))
        .stdout(predicate::str::contains("--recent").not())
        .stdout(predicate::str::contains("--download-dir").not())
        .stdout(predicate::str::contains("--threads").not());
}

#[test]
fn top_level_help_lists_service_run_but_not_install() {
    let assert = cmd().arg("--help").assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(stdout.contains("kei service run"), "{stdout}");
    assert!(!stdout.contains("install"), "{stdout}");
}

#[test]
fn service_run_refuses_a_pid_file_setting_naming_the_line() {
    let tmp = TempDir::new().expect("tempdir");
    let config = tmp.path().join("config.toml");
    let text = "config_version = 1\n[auth]\nusername = \"service-cli@example.invalid\"\n[watch]\npid_file = \"/run/kei.pid\"\n";
    std::fs::write(&config, text).unwrap();
    let output = cmd()
        .env("KEI_DATA_DIR", tmp.path().join("data"))
        .args(["service", "run", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("line 5"), "{stderr}");
    assert!(stderr.contains("Remove pid_file from [watch]"), "{stderr}");
    assert!(
        stderr.contains("Configuration was not changed."),
        "{stderr}"
    );
    assert_eq!(std::fs::read_to_string(&config).unwrap(), text);
    assert!(!tmp.path().join("data").exists());
}

#[test]
fn service_run_refuses_repair_truncated_pointing_to_reconcile() {
    // `--repair-truncated` is retired everywhere, so the refusal must not
    // tell the user to run it under `kei sync` instead.
    let tmp = TempDir::new().expect("tempdir");
    let config = tmp.path().join("config.toml");
    let text = "config_version = 1\n[auth]\nusername = \"service-cli@example.invalid\"\n";
    std::fs::write(&config, text).unwrap();
    let output = cmd()
        .env("KEI_DATA_DIR", tmp.path().join("data"))
        .args([
            "service",
            "run",
            "--repair-truncated",
            "--config",
            config.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("--confirm-damage"), "{stderr}");
    assert!(stderr.contains("reconcile --inspect-path"), "{stderr}");
    assert!(
        !stderr.contains("Run `kei sync --repair-truncated`"),
        "{stderr}"
    );
    assert!(!tmp.path().join("data").exists());
}

// ── `kei status` ────────────────────────────────────────────────────────

#[test]
fn status_no_longer_prints_a_service_line() {
    let tmp = TempDir::new().expect("tempdir");
    let assert = cmd()
        .env("ICLOUD_USERNAME", "service-cli@example.invalid")
        .env("KEI_DATA_DIR", tmp.path())
        .arg("status")
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    assert!(!stdout.contains("Service:"), "{stdout}");
    assert!(!stdout.contains("kei install"), "{stdout}");
    assert!(stdout.contains("No state database found"), "{stdout}");
}
