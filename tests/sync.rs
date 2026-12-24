#![allow(
    clippy::string_slice,
    reason = "test assertions on known-ASCII filenames"
)]
//! Sync tests with behavioral assertions (live iCloud API).
//!
//! Uses the bounded selection in `data/live-selection.toml`. No named album
//! or particular media format is required. Exact content lives in fixture tests.
//!
//! Live tests are `#[ignore]` and require iCloud credentials. Shared helper
//! tests and tests against `common/fake_icloud.rs` run offline without
//! `--ignored`. Run the live tests with:
//!
//! ```sh
//! cargo test --all-features --test sync -- --ignored --test-threads=1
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
#[allow(
    clippy::indexing_slicing,
    reason = "the fake iCloud indexes JSON and bytes it built itself"
)]
#[path = "common/fake_icloud.rs"]
mod fake_icloud;

use predicates::prelude::*;
use std::time::Duration;
use tempfile::tempdir;

use fake_icloud::{Fixture, photo};

/// A first sync lists the whole library, whatever the date bounds; that
/// takes about six minutes on a 40k-record account.
const TIMEOUT_SECS: u64 = 1800;
const TIMEOUT_META: u64 = 90;

#[derive(Debug, Default)]
struct SyncToml<'a> {
    download: &'a str,
    filters: &'a str,
    photos: &'a str,
    metadata: &'a str,
    watch: &'a str,
    server: &'a str,
    report: &'a str,
}

/// Build a sync command with the shared bounded primary-library selection.
fn library_cmd(
    username: &str,
    password: &str,
    cookie_dir: &std::path::Path,
    download_dir: &std::path::Path,
) -> assert_cmd::Command {
    library_cmd_with_toml(
        username,
        password,
        cookie_dir,
        download_dir,
        SyncToml::default(),
    )
}

fn library_cmd_with_toml(
    username: &str,
    password: &str,
    cookie_dir: &std::path::Path,
    download_dir: &std::path::Path,
    toml: SyncToml<'_>,
) -> assert_cmd::Command {
    let config_path = library_config(cookie_dir, download_dir, toml);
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

fn library_config(
    data_dir: &std::path::Path,
    download_dir: &std::path::Path,
    toml: SyncToml<'_>,
) -> std::path::PathBuf {
    let mut body = format!(
        "[download]\ndirectory = {}\n{}[filters]\n",
        common::toml_string(&download_dir.to_string_lossy()),
        toml.download,
    );
    body.push_str(toml.filters);
    for (section, content) in [
        ("photos", toml.photos),
        ("metadata", toml.metadata),
        ("watch", toml.watch),
        ("server", toml.server),
        ("report", toml.report),
    ] {
        if !content.is_empty() {
            body.push_str(&format!("[{section}]\n{content}"));
        }
    }
    common::live_selection::write_live_config(data_dir, "sync-live", &body)
}

fn config_for_download_dir(
    data_dir: &std::path::Path,
    download_dir: &std::path::Path,
) -> std::path::PathBuf {
    let body = format!(
        "[download]\ndirectory = {}\n",
        common::toml_string(&download_dir.to_string_lossy())
    );
    common::live_selection::write_live_config(data_dir, "sync-live", &body)
}

// ── Metadata (no downloads) ─────────────────────────────────────────────

#[test]
#[ignore]
fn list_albums_prints_album_names() {
    let (username, _password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args(["list", "albums"])
            .timeout(Duration::from_secs(TIMEOUT_META))
            .assert()
            .success()
            .stdout(predicate::str::contains("Library:"));
    });
}

#[test]
#[ignore]
fn list_libraries_prints_output() {
    let (username, _password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args(["list", "libraries"])
            .timeout(Duration::from_secs(TIMEOUT_META))
            .assert()
            .success()
            .stdout(predicate::str::contains("Libraries:"))
            .stdout(predicate::str::contains("  PrimarySync"));
    });
}

// ── Core download ───────────────────────────────────────────────────────

/// Downloads the bounded primary-library selection without format assumptions.
#[test]
#[ignore]
fn sync_bounded_library_downloads_media() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");

        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(!files.is_empty(), "bounded selection downloaded no media");

        // All files should be non-empty
        for f in &files {
            let size = std::fs::metadata(f).unwrap().len();
            assert!(size > 0, "file should be non-empty: {}", f.display());
        }
    });
}

/// Dry-run should list assets but not write any files to disk.
#[test]
#[ignore]
fn sync_dry_run_downloads_nothing() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");

        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .args(["--dry-run"])
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        assert!(
            files.is_empty(),
            "dry-run should download nothing, found: {files:?}"
        );
    });
}

// ── Misc flags ──────────────────────────────────────────────────────────

/// --only-print-filenames emits at least one filename to stdout and
/// writes nothing to disk.
#[test]
#[ignore]
fn sync_only_print_filenames_emits_names_without_downloading() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");

        // --dry-run makes the test state-independent: kei emits a
        // filename for every album member regardless of what the state
        // DB already considers downloaded.
        let out = library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .args(["--only-print-filenames", "--dry-run"])
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success()
            .get_output()
            .clone();

        let stdout = String::from_utf8_lossy(&out.stdout);
        let non_log_lines: Vec<&str> = stdout
            .lines()
            .filter(|l| {
                !l.is_empty()
                    && !l.contains("INFO ")
                    && !l.contains("WARN ")
                    && !l.contains("ERROR ")
            })
            .collect();
        assert!(
            !non_log_lines.is_empty(),
            "--only-print-filenames must emit at least one filename, stdout was:\n{stdout}"
        );

        let files = common::walkdir(download_dir.path());
        assert!(
            files.is_empty(),
            "--only-print-filenames must not write files, found: {files:?}"
        );
    });
}

/// Append `toml` to the config of an offline `fixture`.
fn add_config(fixture: &Fixture, toml: &str) {
    let mut config = std::fs::read_to_string(&fixture.config).unwrap();
    config.push_str(toml);
    std::fs::write(&fixture.config, config).unwrap();
}

/// A successful sync runs `[notifications].script` with `KEI_EVENT` set to
/// `sync_complete`, and waits for it before exiting. kei runs no script on
/// Windows.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_notification_script_fires_event() {
    // An empty library, because only builds with `__test_kill_points` can
    // download from the local server.
    let fixture = Fixture::new(vec![], false).await;
    tokio::task::spawn_blocking(move || {
        let folder = fixture.config.parent().unwrap();
        let (script, marker) = (folder.join("notify.sh"), folder.join("notified.txt"));
        std::fs::write(
            &script,
            format!("echo \"$KEI_EVENT\" >> '{}'\n", marker.display()),
        )
        .unwrap();
        add_config(
            &fixture,
            &format!(
                "[notifications]\nscript = {}\n",
                common::toml_string(script.to_str().unwrap())
            ),
        );
        fixture.sync();

        let mut events: Vec<String> = std::fs::read_to_string(&marker)
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        // Scripts run side by side, so either can write first.
        events.sort();
        assert_eq!(events, ["sync_complete", "sync_started"]);
    })
    .await
    .unwrap();
}

// ── Error paths ─────────────────────────────────────────────────────────

/// `[filters].albums` and `[filters].libraries` reach a real sync: a name
/// that matches nothing stops it with exit code 1, and nothing is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_nonexistent_album_or_library_fails() {
    let fixture = Fixture::new(vec![photo("one", "IMG_0001.JPG", "metadata.jpg")], false).await;
    tokio::task::spawn_blocking(move || {
        for (filters, problem) in [
            (
                "albums = [\"Nope\"]\nunfiled = false\n",
                "Album \"Nope\" not found",
            ),
            (
                "libraries = [\"SharedSync-MISSING\"]\n",
                "`SharedSync-MISSING` in [filters].libraries did not match any iCloud Photos library",
            ),
        ] {
            fixture.write_config();
            add_config(&fixture, &format!("[filters]\n{filters}"));
            fixture.refresh_validation();
            let output = fixture.command_for(&["sync"]).output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{filters}{stderr}");
            assert!(stderr.contains(problem), "{filters}{stderr}");
            assert!(fixture.files().is_empty(), "{filters}{:?}", fixture.files());
            assert_eq!(fixture.media_requests(), 0, "{filters}");
        }
    })
    .await
    .unwrap();
}

// ── New subcommand tests ───────────────────────────────────────────────

#[test]
fn sync_retry_failed_refuses_before_startup() {
    let root = tempdir().unwrap();
    let config = root.path().join("config.toml");
    std::fs::write(&config, b"private config must not be read or rewritten").unwrap();
    common::cmd()
        .env("KEI_DATA_DIR", root.path())
        .args([
            "sync",
            "--retry-failed",
            "--config",
            config.to_str().unwrap(),
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("--retry-failed is retired"));
    assert_eq!(
        std::fs::read(&config).unwrap(),
        b"private config must not be read or rewritten"
    );
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
}

/// The library's position is saved with each listed page, so a second run
/// reads only the changes since and downloads nothing.
#[test]
#[ignore]
fn sync_bounded_second_run_keeps_position_and_downloads_nothing() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");

        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();

        let first_count = common::walkdir(download_dir.path()).len();
        assert!(first_count > 0, "first sync should download files");

        let position = || {
            let db = common::state_db(&cookie_dir).expect("sync state");
            rusqlite::Connection::open(db)
                .unwrap()
                .query_row(
                    "SELECT position FROM zones WHERE zone = 'PrimarySync' AND listed = 1",
                    [],
                    |row| row.get::<_, Option<String>>(0),
                )
                .unwrap()
        };
        assert!(position().is_some(), "a listed library keeps its position");

        let output = library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .output()
            .unwrap();
        let stderr = common::strip_ansi(&String::from_utf8_lossy(&output.stderr));
        assert!(output.status.success(), "{stderr}");
        assert!(
            !stderr.contains("Listing the whole library"),
            "a second run must not list from the start: {stderr}"
        );
        assert_eq!(common::synced(&stderr, "downloaded"), Some(0), "{stderr}");
        assert!(position().is_some());
        assert_eq!(common::walkdir(download_dir.path()).len(), first_count);
    });
}

// ── Watch mode, report JSON, multi-album ────────────────────────────────

/// Verify `--watch-with-interval` drives multiple sync cycles within one run.
///
/// Runs at the minimum allowed interval (60 s, enforced by the CLI parser),
/// streams stderr line-by-line on a background thread, and exits as soon as
/// the second `Waiting before next cycle` marker is observed. Total wall
/// time is bounded by a hard 150 s deadline so a stuck watch loop fails the
/// test rather than hanging the suite.
///
/// Earlier revisions used `thread::sleep(135s)` then matched on a captured
/// stderr blob; that pattern silently regressed if the interval was honored
/// but the marker text changed (or vice versa) and burned the full window
/// even on success. The streaming reader catches both without adding cost.
#[test]
#[ignore]
fn sync_watch_runs_multiple_cycles() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::sync::mpsc;
        use std::thread;
        use std::time::Instant;

        let download_dir = tempdir().expect("tempdir");
        let config_path = library_config(
            &cookie_dir,
            download_dir.path(),
            SyncToml {
                watch: "interval = 60\n",
                // Watch mode starts the HTTP health/metrics server. Do not
                // compete for the production default 9090 during the live
                // suite; a locally running kei service or another smoke test
                // may legitimately own it.
                server: "bind = \"127.0.0.1\"\nport = 0\n",
                ..SyncToml::default()
            },
        );
        let bin = env!("CARGO_BIN_EXE_kei");
        let mut child = Command::new(bin)
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .args([
                "sync",
                "--password-file",
                &common::password_file(&password),
                "--config",
                config_path.to_str().unwrap(),
                "--no-progress-bar",
                "--log-level",
                "info",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn kei");

        // Stream stderr on a worker so the test can react as soon as the
        // second cycle marker appears, instead of waiting for a fixed sleep.
        let stderr = child.stderr.take().expect("piped stderr");
        let (tx, rx) = mpsc::channel::<String>();
        let reader_handle = thread::spawn(move || {
            let mut buffered = BufReader::new(stderr);
            let mut accum = String::new();
            let mut line = String::new();
            loop {
                line.clear();
                match buffered.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        accum.push_str(&line);
                        // Best effort: send each line. Drop on send failure
                        // (test thread already exited, e.g. assertion fired).
                        let _ = tx.send(line.clone());
                    }
                    Err(_) => break,
                }
            }
            accum
        });

        // Watch the channel for 2 marker hits. The first cycle lists the
        // whole library on fresh state, then one 60 s wait and a quiet cycle.
        let deadline = Instant::now() + Duration::from_secs(TIMEOUT_SECS + 150);
        let mut markers = 0_usize;
        let mut snippet = String::new();
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(remaining) {
                Ok(line) => {
                    snippet.push_str(&line);
                    if common::strip_ansi(&line).contains("Waiting before next cycle") {
                        markers += 1;
                        if markers >= 2 {
                            break;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }

        let _ = child.kill();
        let _ = child.wait();
        // The reader thread will see EOF after kill and join cleanly.
        let full_stderr = reader_handle.join().unwrap_or_default();

        assert!(
            markers >= 2,
            "watch should drive at least 2 cycles, got {markers}. \
             snippet: {}\n--- full stderr (first 2000 chars) ---\n{}",
            common::strip_ansi(&snippet)
                .chars()
                .take(800)
                .collect::<String>(),
            common::strip_ansi(&full_stderr)
                .chars()
                .take(2000)
                .collect::<String>()
        );
    });
}

// ── Download integrity ──────────────────────────────────────────────────

/// Data-sacred invariant: if the user (or `rm -rf` accident) deletes a synced
/// file, `kei reconcile` owes it again and the next sync restores the same
/// bytes at the same path. Sync itself never treats a missing file as a
/// deletion to mirror.
#[test]
#[ignore]
fn sync_recovers_deleted_file_after_reconcile() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");

        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();

        let before = common::walkdir(download_dir.path());
        assert!(!before.is_empty(), "expected media after first sync");

        // Select any media format, retain its exact bytes, then delete it.
        let victim = before.first().expect("at least one media file").clone();
        let original_bytes = std::fs::read(&victim).unwrap();
        std::fs::remove_file(&victim).expect("delete victim");

        let config = library_config(&cookie_dir, download_dir.path(), SyncToml::default());
        common::cmd()
            .env("ICLOUD_USERNAME", &username)
            .env("KEI_DATA_DIR", &cookie_dir)
            .arg("reconcile")
            .arg("--config")
            .arg(&config)
            .timeout(Duration::from_secs(TIMEOUT_META))
            .assert()
            .success()
            .stdout(predicate::str::contains("MISSING:"))
            .stdout(predicate::str::contains(
                "1 missing files will be downloaded again by the next sync",
            ));

        let assert = library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();
        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            victim.exists(),
            "deleted file should be downloaded again: {}\n--- post-sync walkdir ---\n{:#?}\n--- kei stderr ---\n{stderr}",
            victim.display(),
            common::walkdir(download_dir.path()),
        );
        assert_eq!(std::fs::read(&victim).unwrap(), original_bytes);
        assert_eq!(common::synced(&stderr, "downloaded"), Some(1), "{stderr}");
    });
}

/// A shorter copy may be a local edit. Ordinary sync preserves it; explicit
/// fingerprint confirmation repairs the selected path with its original bytes.
#[test]
#[ignore]
fn sync_truncated_file_does_not_cause_data_loss() {
    let (username, password, cookie_dir) = common::require_preauth();

    common::with_auth_retry(|| {
        let download_dir = tempdir().expect("tempdir");

        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();

        let files = common::walkdir(download_dir.path());
        let victim = files.first().expect("media file").clone();
        let original_bytes = std::fs::read(&victim).unwrap();
        assert!(!original_bytes.is_empty());

        // Truncate to zero bytes -- simulates a crashed write leaving an empty file.
        std::fs::File::create(&victim)
            .expect("truncate")
            .set_len(0)
            .expect("set_len 0");
        assert_eq!(std::fs::metadata(&victim).unwrap().len(), 0);

        // Ordinary sync leaves the shorter file alone: it may be a local edit.
        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();
        assert_eq!(std::fs::metadata(&victim).unwrap().len(), 0);
        let config = library_config(&cookie_dir, download_dir.path(), SyncToml::default());
        let inspect = || {
            let mut cmd = common::cmd();
            cmd.env("ICLOUD_USERNAME", &username)
                .env("KEI_DATA_DIR", &cookie_dir)
                .arg("reconcile")
                .arg("--config")
                .arg(&config)
                .arg("--inspect-path")
                .arg(&victim);
            cmd
        };
        let output = inspect().assert().success();
        let token = std::str::from_utf8(&output.get_output().stdout)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("Fingerprint: "))
            .expect("inspection prints a fingerprint");
        inspect()
            .args(["--confirm-damage", token])
            .assert()
            .success();
        library_cmd(&username, &password, &cookie_dir, download_dir.path())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .assert()
            .success();
        assert_eq!(std::fs::read(&victim).unwrap(), original_bytes);
    });
}

// ── Bad credentials (LAST -- hits auth from scratch, burns rate limit) ──

#[test]
#[ignore]
fn zz_bad_credentials_fails() {
    let cookie_dir = tempdir().expect("tempdir");
    let download_dir = tempdir().expect("tempdir");
    let config_path = config_for_download_dir(cookie_dir.path(), download_dir.path());

    let output = common::cmd()
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env("ICLOUD_USERNAME", "nonexistent-xyz@icloud.com")
        .env("KEI_DATA_DIR", cookie_dir.path())
        .args([
            "sync",
            "--password-file",
            &common::password_file("wrong-password"),
            "--config",
            config_path.to_str().unwrap(),
            "--no-progress-bar",
        ])
        .timeout(Duration::from_secs(60))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    // Apple answers an account that does not exist with its code -20283, which
    // an old saved session can cause too, so kei does not call the password
    // wrong. It names a wrong password with -20101, or refuses the sign-in
    // with a bare HTTP 401.
    let rejected = match output.status.code() {
        Some(4) => stderr.contains("needs your attention (-20101)"),
        Some(3) => {
            stderr.contains("Apple sign-in failed (-20283)")
                || stderr.contains("Apple rejected the Apple ID or password.")
        }
        _ => false,
    };
    assert!(rejected, "{:?}\n{stderr}", output.status);
}

// ── Helpers ─────────────────────────────────────────────────────────────
