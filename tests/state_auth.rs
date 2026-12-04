//! State-management tests that require network credentials (live iCloud API).
//!
//! Exercises status, reset state, verify, import-existing, and automatic
//! retry against real iCloud data. Live tests are `#[ignore]`; shared helper tests
//! run offline without `--ignored`. Run the live tests with:
//!
//! ```sh
//! cargo test --all-features --test state_auth -- --ignored --test-threads=1
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::print_stderr,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::indexing_slicing,
    reason = "live assertions and shared helpers use panics, diagnostics, and bounded fixture casts and indexing"
)]

mod common;

use predicates::prelude::*;
use std::path::Path;
use std::time::Duration;
use tempfile::tempdir;

/// A first sync lists the whole library, whatever the date bounds; that
/// takes about six minutes on a 40k-record account.
const TIMEOUT_SYNC: u64 = 1800;
const TIMEOUT_CMD: u64 = 30;

// ── Command builders ──────────────────────────────────────────────────

fn sync_config(
    data_dir: &Path,
    dir: &Path,
    download_extra: &str,
    filters_extra: &str,
) -> std::path::PathBuf {
    let body = format!(
        "[download]\ndirectory = {}\n{download_extra}[filters]\n{filters_extra}",
        common::toml_string(&dir.to_string_lossy())
    );
    common::live_selection::write_live_config(data_dir, "state-auth-sync", &body)
}

fn import_config(data_dir: &Path, dir: &Path, download_extra: &str) -> std::path::PathBuf {
    let body = format!(
        "[download]\ndirectory = {}\n{download_extra}",
        common::toml_string(&dir.to_string_lossy())
    );
    common::live_selection::write_live_config(data_dir, "state-auth-import", &body)
}

fn sync_cmd(username: &str, password: &str, cookie_dir: &Path, dir: &Path) -> assert_cmd::Command {
    // data/live-selection.toml selects one bounded primary-library pass
    // with albums = ["none"] and unfiled = true. These state tests do not
    // need album passes or shared-library fixtures.
    let config_path = sync_config(cookie_dir, dir, "", "");
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir);
    cmd.args([
        "sync",
        "--password-file",
        &common::password_file(password),
        "--config",
        config_path.to_str().unwrap(),
        "--no-progress-bar",
    ]);
    cmd
}

fn status_cmd(username: &str, cookie_dir: &Path) -> assert_cmd::Command {
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir)
        .arg("status");
    cmd
}

fn reset_state_cmd(username: &str, cookie_dir: &Path) -> assert_cmd::Command {
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir)
        .args(["reset", "state"]);
    cmd
}

fn verify_cmd(username: &str, cookie_dir: &Path) -> assert_cmd::Command {
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir)
        .arg("verify");
    cmd
}

fn import_cmd(
    username: &str,
    password: &str,
    cookie_dir: &Path,
    dir: &Path,
) -> assert_cmd::Command {
    let config_path = import_config(cookie_dir, dir, "");
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir);
    cmd.args([
        "--config",
        config_path.to_str().unwrap(),
        "import-existing",
        "--password-file",
        &common::password_file(password),
    ]);
    cmd
}

/// Run ordinary sync with the same bounded primary-library selection to
/// exercise automatic retry state transitions.
fn recovery_sync_cmd(
    username: &str,
    password: &str,
    cookie_dir: &Path,
    dir: &Path,
) -> assert_cmd::Command {
    let config_path = sync_config(cookie_dir, dir, "", "");
    let mut cmd = common::cmd();
    cmd.env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir);
    cmd.args([
        "sync",
        "--password-file",
        &common::password_file(password),
        "--config",
        config_path.to_str().unwrap(),
        "--no-progress-bar",
        "--log-level",
        "info",
    ]);
    cmd
}

fn db_file_count(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext == "db")
        })
        .count()
}

// ══════════════════════════════════════════════════════════════════════════
//  STATUS
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn status_after_sync_shows_counts() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        status_cmd(&username, &cookie_dir)
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .success()
            .stdout(
                predicate::str::contains("State Database:")
                    .and(predicate::str::contains("Backup:"))
                    .and(predicate::str::contains("Saved:"))
                    .and(predicate::str::contains("Owed:"))
                    .and(predicate::str::contains("Failed:"))
                    .and(predicate::str::contains("Last sync started:")),
            );
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  RESET STATE
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn reset_state_starts_over_after_sync() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        assert!(
            db_file_count(cookie_dir.as_path()) > 0,
            "expected .db file after sync"
        );

        reset_state_cmd(&username, &cookie_dir)
            .arg("--yes")
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .success()
            .stdout(predicate::str::contains("State database reset"));

        // A fresh state file holds the saved files for the next sync to
        // take over (#1168).
        assert_eq!(
            db_file_count(cookie_dir.as_path()),
            1,
            "only the fresh state file should remain after reset-state"
        );
    });
}

#[test]
#[ignore]
fn reset_state_without_yes_does_not_delete() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let count_before = db_file_count(cookie_dir.as_path());
        assert!(count_before > 0, "expected .db file after sync");

        // Non-terminal stdin requires explicit --yes and must preserve state.
        reset_state_cmd(&username, &cookie_dir)
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .failure()
            .stderr(predicate::str::contains("--yes"))
            .stderr(predicate::str::contains("database was not changed"));

        assert_eq!(
            db_file_count(cookie_dir.as_path()),
            count_before,
            "DB should not be deleted without --yes"
        );
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  VERIFY
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn verify_after_sync_reports_results() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        verify_cmd(&username, &cookie_dir)
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .success()
            .stdout(
                predicate::str::contains("Verifying")
                    .and(predicate::str::contains("Results:"))
                    .and(predicate::str::contains("Present, not checksum-verified:")),
            );
    });
}

#[test]
#[ignore]
fn verify_checksums_after_sync() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        verify_cmd(&username, &cookie_dir)
            .arg("--checksums")
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .success()
            .stdout(predicate::str::contains("Checksum verified:"));
    });
}

#[test]
#[ignore]
fn verify_detects_missing_files() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(
            !files.is_empty(),
            "need files to delete for missing-file test"
        );
        for entry in files {
            let _ = std::fs::remove_file(&entry);
        }

        verify_cmd(&username, &cookie_dir)
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .failure()
            .stdout(
                predicate::str::contains("MISSING")
                    .and(predicate::str::contains("Missing:"))
                    .and(predicate::str::contains("Results:")),
            );
    });
}

#[test]
#[ignore]
fn verify_checksums_detects_corruption() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(!files.is_empty(), "need at least one file to corrupt");
        std::fs::write(&files[0], b"CORRUPTED DATA").expect("corrupt file");

        verify_cmd(&username, &cookie_dir)
            .arg("--checksums")
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .failure()
            .stdout(
                predicate::str::contains("DIFFERENT")
                    .and(predicate::str::contains("Different checksum:")),
            );
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  IMPORT-EXISTING
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn import_existing_with_nonexistent_directory_fails() {
    let (username, password, cookie_dir) = common::require_preauth();
    let config_path = import_config(
        &cookie_dir,
        Path::new("/nonexistent/path/that/does/not/exist"),
        "",
    );

    common::with_auth_retry(|| {
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args([
                "--config",
                config_path.to_str().unwrap(),
                "import-existing",
                "--password-file",
                &common::password_file(&password),
            ])
            .timeout(std::time::Duration::from_secs(60))
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "Could not open the download folder",
            ));
    });
}

#[test]
#[ignore]
fn import_existing_matches_synced_files() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(!files.is_empty(), "expected files from sync");

        // Import into another copy of the listed state, so the files are
        // found on disk rather than in the sync's records.
        let import_data = common::listed_data_dir(&username, &cookie_dir);
        import_cmd(&username, &password, &import_data, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success()
            .stdout(predicate::str::contains(format!(
                "Adopted {} existing local files.",
                files.len()
            )));

        status_cmd(&username, &import_data)
            .timeout(std::time::Duration::from_secs(TIMEOUT_CMD))
            .assert()
            .success()
            .stdout(predicate::str::contains(format!(
                "Saved:            {}",
                files.len()
            )));
    });
}

#[test]
#[ignore]
fn import_existing_empty_directory_reports_zero_matches() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        import_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success()
            .stdout(
                predicate::str::contains("Adopted 0 existing local files.")
                    .and(predicate::str::contains("Copies with no local file yet:")),
            );
    });
}

#[test]
#[ignore]
fn import_existing_custom_folder_structure() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        let config_path = sync_config(
            &cookie_dir,
            download_dir.path(),
            "folder_structure = \"%Y\"\n",
            "",
        );
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args([
                "sync",
                "--password-file",
                &common::password_file(&password),
                "--config",
                config_path.to_str().unwrap(),
                "--no-progress-bar",
            ])
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(!files.is_empty(), "expected files from sync");

        let import_data = common::listed_data_dir(&username, &cookie_dir);
        let import_config = import_config(
            &import_data,
            download_dir.path(),
            "folder_structure = \"%Y\"\n",
        );
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &import_data)
            .args([
                "--config",
                import_config.to_str().unwrap(),
                "import-existing",
                "--password-file",
                &common::password_file(&password),
            ])
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success()
            .stdout(predicate::str::contains(format!(
                "Adopted {} existing local files.",
                files.len()
            )));
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  AUTOMATIC RETRY THROUGH ORDINARY SYNC
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn normal_sync_after_successful_sync_does_not_download_again() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(!files.is_empty());
        let assertion = recovery_sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        let stderr = String::from_utf8_lossy(&assertion.get_output().stderr);
        assert_eq!(
            common::synced(&stderr, "downloaded"),
            Some(0),
            "ordinary sync must not redownload completed files: {stderr}"
        );
        assert_eq!(common::walkdir(download_dir.path()).len(), files.len());
    });
}

#[test]
#[ignore]
fn normal_sync_initializes_a_fresh_destination() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempfile::tempdir().expect("failed to create download dir");

        recovery_sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();
        assert!(!common::walkdir(download_dir.path()).is_empty());
        assert!(db_file_count(cookie_dir.as_path()) > 0);
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  DRY-RUN SIDE EFFECTS
// ══════════════════════════════════════════════════════════════════════════

/// Verify that --dry-run does NOT create a state DB or store sync tokens.
/// A dry run must be side-effect-free so that a subsequent real sync
/// still performs full enumeration and downloads all photos.
#[test]
#[ignore]
fn dry_run_does_not_create_state_db() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let isolated_cookies = tempfile::tempdir().expect("tempdir for isolated cookies");

        // Copy session/cookie files from shared cookie dir so we can auth
        // without contaminating the shared state DB. Skip .db files (state
        // databases) since we're testing that dry-run doesn't create one.
        for entry in std::fs::read_dir(&cookie_dir).expect("read cookie dir") {
            let entry = entry.expect("dir entry");
            let src = entry.path();
            if src.is_file()
                && !src
                    .extension()
                    .is_some_and(|ext| ext == "db" || ext == "db-wal" || ext == "db-shm")
            {
                let dest = isolated_cookies.path().join(entry.file_name());
                std::fs::copy(&src, &dest).expect("copy cookie file");
            }
        }

        let download_dir = tempfile::tempdir().expect("tempdir for downloads");

        // Run a dry-run sync
        sync_cmd(
            &username,
            &password,
            isolated_cookies.path(),
            download_dir.path(),
        )
        .args(["--dry-run"])
        .timeout(std::time::Duration::from_secs(TIMEOUT_SYNC))
        .assert()
        .success();

        // Verify no .db file was created
        let db_files: Vec<_> = std::fs::read_dir(isolated_cookies.path())
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext == "db")
            })
            .collect();

        assert!(
            db_files.is_empty(),
            "--dry-run should not create a state DB, found: {:?}",
            db_files.iter().map(|e| e.path()).collect::<Vec<_>>()
        );
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  RESET SYNC-TOKEN
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn reset_sync_token_forces_full_enumeration() {
    let (username, password, cookie_dir) = common::require_preauth();
    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");
        // First sync to populate sync tokens
        sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SYNC))
            .assert()
            .success();

        // Reset sync tokens. `--yes` is required under non-interactive use
        // (and in CI), since the next sync re-enumerates every asset and we
        // ship a confirmation prompt by default.
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args(["reset", "sync-token", "--yes"])
            .timeout(Duration::from_secs(10))
            .assert()
            .success()
            .stdout(predicate::str::contains("Library listing reset."));

        // Second sync should do full enumeration (no stored token)
        let output = sync_cmd(&username, &password, &cookie_dir, download_dir.path())
            .args(["--log-level", "debug"])
            .timeout(Duration::from_secs(TIMEOUT_SYNC))
            .output()
            .unwrap();
        assert!(output.status.success());
        let stderr = common::strip_ansi(&String::from_utf8_lossy(&output.stderr));
        assert!(
            stderr.contains("Listing the whole library"),
            "after reset, sync should list the whole library, stderr: {stderr}"
        );
        assert_eq!(
            common::synced(&stderr, "downloaded"),
            Some(0),
            "listing again must not download saved copies again: {stderr}"
        );
    });
}

// ══════════════════════════════════════════════════════════════════════════
//  CONFIG SHOW
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn config_show_after_sync() {
    let (username, _password, cookie_dir) = common::require_preauth();
    // config show doesn't need auth, just needs username resolution
    common::cmd()
        .env("ICLOUD_USERNAME", &username)
        .env("KEI_DATA_DIR", &cookie_dir)
        .args(["config", "show"])
        .timeout(Duration::from_secs(10))
        .assert()
        .success()
        .stdout(predicate::str::contains(&username))
        .stdout(predicate::str::contains("[auth]"));
}

// ══════════════════════════════════════════════════════════════════════════
//  LOGIN
// ══════════════════════════════════════════════════════════════════════════

#[test]
#[ignore]
fn login_with_existing_session() {
    let (username, password, cookie_dir) = common::require_preauth();
    common::with_auth_retry(|| {
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args([
                "login",
                "--password-file",
                &common::password_file(&password),
            ])
            .timeout(Duration::from_secs(60))
            .assert()
            .success();
    });
}
