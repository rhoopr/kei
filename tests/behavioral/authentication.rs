//! Credential sources, session reset, and foreground or service two-factor behavior.

use super::{clean_cmd, sanitize_username, write_fake_two_factor_config};
use crate::common;
use predicates::prelude::{PredicateBooleanExt, predicate};
#[cfg(debug_assertions)]
use std::time::Duration;

#[test]
fn auth_retry_detects_cloudkit_401_as_stale_session() {
    let msg = "import scan aborted: fetcher returned error: HTTP 401 for https://p121-ckdatabasews.icloud.com/database/1/com.apple.photos.cloud/production/private/records/query";
    assert!(
        common::is_retryable_auth_failure(msg),
        "CloudKit 401 should refresh auth and retry the live command"
    );
}

#[test]
fn password_set_headless_accepts_password_file() {
    let dir = tempfile::tempdir().unwrap();
    let password_file = dir.path().join("icloud-password");
    let data_dir = dir.path().join("data");
    let secret = "file-source-secret";
    std::fs::write(&password_file, format!("{secret}\n")).unwrap();

    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", &data_dir)
        .args([
            "password",
            "--password-file",
            password_file.to_str().unwrap(),
            "set",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Password stored in"))
        .stdout(predicate::str::contains(secret).not())
        .stderr(predicate::str::contains(secret).not());
}

#[test]
fn password_set_headless_without_source_fails_before_prompt() {
    let dir = tempfile::tempdir().unwrap();

    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["password", "set"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "not running in an interactive terminal",
        ))
        .stderr(predicate::str::contains(
            "password --password-file <PATH> set",
        ))
        .stderr(predicate::str::contains(
            "password --password-command <COMMAND> set",
        ));
}

/// Every command that reads a password refuses the same config file, before
/// it signs in or writes anything. Commands that never read one still run.
#[test]
fn commands_that_read_a_password_refuse_the_same_sources() {
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let legacy = dir.path().join("legacy.db");
    std::fs::write(&legacy, b"").unwrap();
    let data = dir.path().join("data");
    let config = dir.path().join("config.toml");
    let marker = dir.path().join("command-ran");
    let command = || {
        let mut cmd = clean_cmd();
        cmd.current_dir(dir.path())
            .env("KEI_DATA_DIR", &data)
            .env_remove("KEI_PASSWORD_FILE")
            .env_remove("KEI_PASSWORD_COMMAND")
            .arg("--config")
            .arg(&config);
        cmd
    };
    let legacy_arg = legacy.to_str().unwrap();
    let reading_commands: [&[&str]; 6] = [
        &["sync"],
        &["login"],
        &["list", "albums"],
        &["import-existing"],
        &[
            "migrate-state",
            "--legacy-db",
            legacy_arg,
            "--confirm-ownership",
        ],
        &["password", "set"],
    ];
    for (auth, refusal) in [
        ("password = \"plaintext\"\n", "`[auth].password`"),
        (
            "password_file = \"absent\"\npassword_command = \"touch command-ran\"\n",
            "Pick one password source",
        ),
    ] {
        common::write_versioned_config(
            &config,
            format!(
                "[auth]\nusername = \"fixture@example.invalid\"\n{auth}\n[download]\ndirectory = {}\n",
                common::toml_string(&photos.to_string_lossy())
            ),
        )
        .unwrap();
        for args in reading_commands {
            command()
                .args(args)
                .assert()
                .failure()
                .stderr(predicate::str::contains(refusal));
        }
        assert!(!marker.exists());
        // A failed sync or import records the failure for `kei support`;
        // nothing else, such as a lock, session or state file, is written.
        for entry in std::fs::read_dir(&data).into_iter().flatten() {
            let name = entry.unwrap().file_name();
            assert!(
                name.to_string_lossy().contains(".support"),
                "a refused command wrote {name:?}"
            );
        }
        command().args(["password", "backend"]).assert().success();
    }
}

/// `password set` stores a password given directly, in place of the config
/// file's password source.
#[test]
fn password_set_stores_a_direct_password_over_the_config_source() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    common::write_versioned_config(
        &config,
        "[auth]\nusername = \"fixture@example.invalid\"\npassword_file = \"absent-password-file\"\n",
    )
    .unwrap();
    clean_cmd()
        .current_dir(dir.path())
        .env("KEI_DATA_DIR", dir.path().join("data"))
        .env("ICLOUD_PASSWORD", "direct-secret")
        .env_remove("KEI_PASSWORD_FILE")
        .env_remove("KEI_PASSWORD_COMMAND")
        .arg("--config")
        .arg(&config)
        .args(["password", "set"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Password stored in"))
        .stdout(predicate::str::contains("direct-secret").not())
        .stderr(predicate::str::contains("direct-secret").not());
}

/// A password file on the command line is used in place of the config file's
/// password command, not after it.
#[cfg(unix)]
#[test]
fn password_file_argument_replaces_the_config_password_command() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    let password_file = dir.path().join("icloud-password");
    std::fs::write(&password_file, "file-source-secret\n").unwrap();
    common::write_versioned_config(
        &config,
        "[auth]\nusername = \"fixture@example.invalid\"\npassword_command = \"touch command-ran\"\n",
    )
    .unwrap();
    clean_cmd()
        .current_dir(dir.path())
        .env("KEI_DATA_DIR", dir.path().join("data"))
        .env_remove("KEI_PASSWORD_FILE")
        .env_remove("KEI_PASSWORD_COMMAND")
        .arg("--config")
        .arg(&config)
        .args(["password", "--password-file"])
        .arg(&password_file)
        .arg("set")
        .assert()
        .success()
        .stdout(predicate::str::contains("Password stored in"));
    assert!(!dir.path().join("command-ran").exists());
}

#[cfg(unix)]
#[test]
fn password_set_recovery_distinguishes_implicit_and_explicit_absent_config() {
    let dir = tempfile::tempdir().unwrap();
    let explicit = dir.path().join("chosen.toml");
    let command = || {
        let mut cmd = clean_cmd();
        cmd.env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path().join(".config"))
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("KEI_DATA_DIR", dir.path().join("data"))
            .env_remove("KEI_PASSWORD_FILE")
            .env_remove("KEI_PASSWORD_COMMAND")
            .args(["password", "set"]);
        cmd
    };
    command()
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`kei password --password-file <PATH> set`",
        ));
    command()
        .arg("--config")
        .arg(&explicit)
        .assert()
        .failure()
        .stderr(predicate::str::contains(format!(
            "`kei --config '{}' password --password-file <PATH> set`",
            explicit.display()
        )));
    assert!(!explicit.exists());
    assert!(!dir.path().join(".config/kei").exists());
}

#[cfg(debug_assertions)]
fn assert_foreground_two_factor_failure(command: &str) {
    let dir = tempfile::tempdir().unwrap();
    let config_path = write_fake_two_factor_config(dir.path(), "test@example.com");
    let custom = dir.path().join("account's backup.toml");
    std::fs::rename(config_path, &custom).unwrap();
    let quoted = custom
        .to_string_lossy()
        .replace('\'', if cfg!(windows) { "''" } else { "'\\''" });

    clean_cmd()
        .env("KEI_DATA_DIR", dir.path().join("data"))
        .env("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS", "1")
        .args([command, "--config", custom.to_str().unwrap()])
        .assert()
        .code(3)
        .stderr(predicate::str::contains(format!(
            "kei --config '{quoted}' login get-code"
        )))
        .stderr(predicate::str::contains(format!(
            "kei --config '{quoted}' login submit-code <CODE>"
        )));
}

#[cfg(debug_assertions)]
#[test]
fn login_two_factor_required_exits_with_auth_code() {
    assert_foreground_two_factor_failure("login");
}

#[cfg(debug_assertions)]
#[test]
fn one_shot_sync_two_factor_required_exits_with_auth_code() {
    assert_foreground_two_factor_failure("sync");
}

/// A one-time sync that needs a code sends `2fa_required` and waits for the
/// script before it exits. The script closes the stderr it shares with kei,
/// so the test does not wait for it, and sleeps first, so a kei that exits
/// without waiting leaves no marker.
#[cfg(all(debug_assertions, unix))]
#[test]
fn one_shot_sync_two_factor_required_runs_notification_script_before_exit() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let config_path = write_fake_two_factor_config(dir.path(), "test@example.com");
    let script = dir.path().join("notify.sh");
    let marker = dir.path().join("notified");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexec 2>/dev/null\nsleep 1\nprintf '%s' \"$KEI_EVENT\" > '{}'\n",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = std::fs::read_to_string(&config_path).unwrap();
    config.push_str(&format!(
        "\n[notifications]\nscript = {}\n",
        common::toml_string(&script.to_string_lossy())
    ));
    std::fs::write(&config_path, config).unwrap();

    clean_cmd()
        .env("KEI_DATA_DIR", dir.path().join("data"))
        .env("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS", "1")
        .args(["sync", "--config", config_path.to_str().unwrap()])
        .assert()
        .code(3);
    assert_eq!(
        std::fs::read_to_string(&marker).unwrap_or_default(),
        "2fa_required"
    );
}

/// A one-time sync that needs a code records it in `health.json` before it
/// exits, keeping the last healthy sync an earlier run recorded.
#[cfg(debug_assertions)]
#[test]
fn one_shot_sync_two_factor_required_records_it_in_health() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = write_fake_two_factor_config(dir.path(), "test@example.com");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(
        data_dir.join("health.json"),
        r#"{"last_sync_at":"2026-12-01T03:00:00Z","last_success_at":"2026-12-01T03:00:00Z","consecutive_failures":0,"last_error":null}"#,
    )
    .unwrap();

    clean_cmd()
        .env("KEI_DATA_DIR", &data_dir)
        .env("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS", "1")
        .args(["sync", "--config", config_path.to_str().unwrap()])
        .assert()
        .code(3);

    let health: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data_dir.join("health.json")).unwrap()).unwrap();
    assert_eq!(health["consecutive_failures"], 1, "{health}");
    // The commands name the config this run used.
    let last_error = health["last_error"].as_str().unwrap();
    assert!(
        last_error.starts_with("iCloud needs a two-factor code. Run `kei --config "),
        "{last_error}"
    );
    assert!(
        last_error.contains(config_path.to_str().unwrap()),
        "{last_error}"
    );
    assert!(last_error.contains("login submit-code"), "{last_error}");
    assert_eq!(health["last_success_at"], "2026-12-01T03:00:00Z");
}

#[cfg(debug_assertions)]
#[test]
fn service_two_factor_required_keeps_waiting_for_submitted_code() {
    let dir = tempfile::tempdir().unwrap();
    let username = "test@example.com";
    let config_path = write_fake_two_factor_config(dir.path(), username);
    let port = serve_on_a_free_port(&config_path);
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::write(
        data_dir.join(format!("{}.session", sanitize_username(username))),
        "{}\n",
    )
    .unwrap();

    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_kei"))
        .env_remove("ICLOUD_USERNAME")
        .env_remove("ICLOUD_PASSWORD")
        .env_remove("KEI_CONFIG")
        .env("KEI_DATA_DIR", &data_dir)
        .env("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS", "1")
        .args(["service", "run", "--config", config_path.to_str().unwrap()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    std::thread::sleep(Duration::from_secs(1));
    if let Some(status) = child.try_wait().unwrap() {
        let output = child.wait_with_output().unwrap();
        panic!(
            "service exited instead of waiting for 2FA: {status}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    let health = std::fs::read_to_string(data_dir.join("health.json")).unwrap_or_default();
    let healthz = http_get(port, "/healthz");

    // A stop ends the wait at once, as after signing in (#1300).
    #[cfg(unix)]
    {
        let stopping = std::time::Instant::now();
        // SAFETY: `kill` only sends a signal to the child this test spawned.
        let sent = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        assert_eq!(sent, 0);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(
                stopping.elapsed() < Duration::from_secs(10),
                "a stop did not end the wait for a code"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(
            status.code(),
            Some(0),
            "a requested stop in watch mode exits 0"
        );
    }
    #[cfg(not(unix))]
    child.kill().unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        healthz.starts_with("HTTP/1.1 503"),
        "/healthz must answer, and report the wait, before kei is signed in:\n{healthz}"
    );
    assert!(
        healthz.contains("iCloud needs a two-factor code"),
        "{healthz}"
    );
    assert!(
        health.contains("iCloud needs a two-factor code"),
        "a service waiting for a code must say so in health.json: {health}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Waiting for a two-factor code"),
        "service did not enter durable 2FA wait:\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
}

/// Point `config_path`'s HTTP server at a free port on the loopback.
#[cfg(debug_assertions)]
fn serve_on_a_free_port(config_path: &std::path::Path) -> u16 {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut config = std::fs::read_to_string(config_path).unwrap();
    config.push_str(&format!(
        "\n[server]\nbind = \"127.0.0.1\"\nport = {port}\n"
    ));
    std::fs::write(config_path, config).unwrap();
    port
}

/// The raw response to `GET path` on the loopback, or what went wrong.
#[cfg(debug_assertions)]
fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
        return format!("nothing listens on port {port}");
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
}

/// Release must ignore the synthetic hook and follow real missing-credential
/// handling, including service mode. Fresh state has no token or password, so
/// these commands fail before any Apple authentication request.
#[cfg(not(debug_assertions))]
#[test]
fn release_two_factor_required_hook_is_ignored() {
    for args in [&["login"][..], &["sync"][..], &["service", "run"][..]] {
        let dir = tempfile::tempdir().unwrap();
        let username = "test@example.com";
        let config_path = write_fake_two_factor_config(dir.path(), username);
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        std::fs::write(
            data_dir.join(format!("{}.session", sanitize_username(username))),
            "{}\n",
        )
        .unwrap();

        clean_cmd()
            .env("KEI_DATA_DIR", &data_dir)
            .env("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS", "1")
            .args(args)
            .args(["--config", config_path.to_str().unwrap()])
            .assert()
            .code(3)
            .stderr(predicate::str::contains("No password was available"))
            .stderr(predicate::str::contains("Offline 2FA-required test seam").not())
            .stderr(predicate::str::contains("kei login get-code").not())
            .stderr(predicate::str::contains("kei login submit-code <CODE>").not())
            .stderr(predicate::str::contains("Waiting for a two-factor code").not());
    }
}

/// `password backend` against a fresh cookie dir prints the credential
/// backend name. The backend choice is platform-dependent (OS keyring
/// when available, encrypted file fallback), so we only assert the
/// output is non-empty and exit is clean.
#[test]
fn password_backend_prints_backend_name() {
    let dir = tempfile::tempdir().unwrap();
    let out = clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["password", "backend"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.trim().is_empty(),
        "password backend must print the backend name, got empty stdout"
    );
}

/// `password clear` against a cookie dir with no stored credential
/// surfaces a clear error rather than silently succeeding. Locks in the
/// "not idempotent" contract so nobody changes the behaviour without
/// noticing the operator-visible impact.
#[test]
fn password_clear_on_empty_store_errors() {
    let dir = tempfile::tempdir().unwrap();
    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["password", "clear"])
        .assert()
        .failure()
        .stderr(
            predicate::str::contains("No stored password").or(predicate::str::contains(
                "remove the stored password everywhere",
            )
            .and(predicate::str::contains("encrypted-file: absent"))),
        );
}

#[test]
#[cfg(target_os = "linux")]
fn password_clear_preserves_partial_result_when_keyring_is_offline() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input");
    std::fs::write(&file, "fixture-secret").unwrap();
    let cmd = || {
        let mut cmd = clean_cmd();
        cmd.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}/absent", dir.path().display()),
        )
        .env("ICLOUD_USERNAME", "offline@fixture.invalid")
        .env("KEI_DATA_DIR", dir.path());
        cmd
    };
    cmd()
        .args(["password", "--password-file"])
        .arg(&file)
        .arg("set")
        .assert()
        .success()
        .stdout(predicate::str::contains("encrypted-file"));
    cmd()
        .args(["password", "clear"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("encrypted-file: deleted"))
        .stderr(predicate::str::contains("keyring: unavailable"))
        .stderr(predicate::str::contains("fixture-secret").not());
    cmd()
        .args(["password", "clear"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("encrypted-file: absent"))
        .stderr(predicate::str::contains("keyring: unavailable"));
}

#[test]
fn password_backend_shows_a_backend_name() {
    let dir = tempfile::tempdir().unwrap();
    // Output is one of: "encrypted-file", "keyring", or "none"
    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["password", "backend"])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("encrypted-file")
                .or(predicate::str::contains("keyring"))
                .or(predicate::str::contains("none")),
        );
}

#[test]
fn password_backend_with_empty_data_dir_reports_none() {
    // Fresh data dir with no keyring entry (keyring may still report for the
    // username if it was set outside this test), so we use an unlikely
    // username to minimize false positives.
    let dir = tempfile::tempdir().unwrap();
    let out = clean_cmd()
        .env("ICLOUD_USERNAME", "unlikely-empty-store@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["password", "backend"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("none") || stdout.contains("keyring"),
        "expected 'none' (or 'keyring' if system keyring returns stale entry), got: {stdout}"
    );
}

#[test]
fn reset_session_no_session() {
    // With no session files at all, `reset session` reports and exits 0
    // before the confirmation/`--yes` guard fires, mirroring the no-DB
    // early return of `reset state` / `reset sync-token`.
    let dir = tempfile::tempdir().unwrap();
    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["reset", "session"])
        .assert()
        .success()
        .stdout(predicate::str::contains("No saved session found"));
}

#[test]
fn reset_session_removes_session_files_and_keeps_bystanders() {
    // assert_cmd pipes stdin, so this also covers `--yes` under non-TTY:
    // the guard only fires on the missing-flag path, not in scripted use.
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("account.toml");
    common::write_versioned_config(&config, "").unwrap();
    let username = "test@example.com";
    let slug = sanitize_username(username);

    let jar = dir.path().join(&slug);
    let session = dir.path().join(format!("{slug}.session"));
    let cache = dir.path().join(format!("{slug}.cache"));
    let credential = dir.path().join(format!("{slug}.credential"));
    let db = dir.path().join(format!("{slug}.db"));
    for (path, contents) in [
        (&jar, "jar"),
        (&session, "session"),
        (&cache, "cache"),
        (&credential, "cred"),
        (&db, "db"),
    ] {
        std::fs::write(path, contents).unwrap();
    }

    let out = clean_cmd()
        .env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", dir.path())
        .arg("--config")
        .arg(&config)
        .args(["reset", "session", "--yes"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("Removed"),
        "stdout should report removed files: {stdout}"
    );
    assert!(
        stdout.contains("kei --config '") && stdout.contains("' login`"),
        "stdout should point at `kei login`: {stdout}"
    );

    assert!(!jar.exists(), "cookie jar must be removed");
    assert!(!session.exists(), "persisted session must be removed");
    assert!(!cache.exists(), "response cache must be removed");
    assert!(credential.exists(), "password store must survive the reset");
    assert!(db.exists(), "state database must survive the reset");
}

#[test]
fn reset_session_without_yes_on_non_tty_errors() {
    // `kei reset session` ships the same non-interactive guard as
    // `reset sync-token`. Under non-TTY use (CI, scripts, docker exec
    // without -t), running without `--yes` errors out instead of silently
    // doing nothing — or worse, discarding trust tokens by accident.
    let dir = tempfile::tempdir().unwrap();
    let username = "test@example.com";
    let slug = sanitize_username(username);

    let jar = dir.path().join(&slug);
    let session = dir.path().join(format!("{slug}.session"));
    std::fs::write(&jar, "jar").unwrap();
    std::fs::write(&session, "session").unwrap();

    let out = clean_cmd()
        .env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", dir.path())
        .args(["reset", "session"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--yes"),
        "non-tty error must mention --yes; stderr: {stderr}"
    );

    assert!(jar.exists(), "cookie jar must not be removed without --yes");
    assert!(
        session.exists(),
        "persisted session must not be removed without --yes"
    );
}

#[test]
fn password_file_strips_trailing_newline() {
    let dir = tempfile::tempdir().unwrap();
    let pw_file = dir.path().join("pw.txt");
    std::fs::write(&pw_file, "secret\n").unwrap();

    // Should fail at auth (network), not at password retrieval.
    // The error message should NOT contain "empty" or "No password available".
    let out = clean_cmd()
        .args(["login", "--password-file", pw_file.to_str().unwrap()])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("No password available"),
        "password file with newline should work, stderr: {stderr}"
    );
    assert!(
        !stderr.contains("empty"),
        "password should not be empty, stderr: {stderr}"
    );
}

#[test]
fn password_file_empty() {
    let dir = tempfile::tempdir().unwrap();
    let pw_file = dir.path().join("pw.txt");
    std::fs::write(&pw_file, "").unwrap();

    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .args(["login", "--password-file", pw_file.to_str().unwrap()])
        .assert()
        .code(3)
        .stderr(
            predicate::str::contains("No password available").or(predicate::str::contains("empty")),
        );
}

#[test]
fn password_file_newline_only() {
    let dir = tempfile::tempdir().unwrap();
    let pw_file = dir.path().join("pw.txt");
    std::fs::write(&pw_file, "\n").unwrap();

    clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .args(["login", "--password-file", pw_file.to_str().unwrap()])
        .assert()
        .code(3)
        .stderr(
            predicate::str::contains("No password available").or(predicate::str::contains("empty")),
        );
}

// `--password-command` is rejected at startup on Windows (see Flag 8 in the
// audit); the success path this test is asserting only applies on unix.
#[cfg(unix)]
#[test]
fn password_command_success() {
    let dir = tempfile::tempdir().unwrap();

    // The password command succeeds and returns "cmdpw".
    // Auth will fail at network, not at password retrieval.
    let out = clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["login", "--password-command", "echo cmdpw"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("No password available"),
        "password command should provide password, stderr: {stderr}"
    );
}

#[test]
fn password_command_failure() {
    let dir = tempfile::tempdir().unwrap();

    let assert = clean_cmd()
        .env("ICLOUD_USERNAME", "test@example.com")
        .env("KEI_DATA_DIR", dir.path())
        .args(["login", "--password-command", "false"])
        .assert();
    // Windows refuses a password command before running it, as sync does.
    if cfg!(windows) {
        assert
            .code(1)
            .stderr(predicate::str::contains("not supported on Windows"));
    } else {
        assert.code(3).stderr(
            predicate::str::contains("No password was available")
                .or(predicate::str::contains("The password command failed")),
        );
    }
}

#[cfg(unix)]
#[test]
fn startup_scrubs_password_before_dispatching_password_command() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    crate::common::write_versioned_config(
        &config_path,
        "[auth]\nusername = 'startup@example.test'\n",
    )
    .unwrap();
    // Empty output fails before storing credentials. The other branch reports
    // a different failure if the child inherits the captured environment secret.
    clean_cmd()
        .env("ICLOUD_PASSWORD", "startup-environment-secret")
        .env("KEI_DATA_DIR", dir.path().join("data"))
        .args([
            "password",
            "--config",
            config_path.to_str().unwrap(),
            "--password-command",
            "test -z \"${ICLOUD_PASSWORD+x}\"",
            "set",
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("did not print a password"))
        .stdout(predicate::str::contains("startup-environment-secret").not())
        .stderr(predicate::str::contains("startup-environment-secret").not());
}
