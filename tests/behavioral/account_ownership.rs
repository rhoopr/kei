//! Actual CLI account-bound state paths with overlapping synthetic identities.

use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use super::support::{clean_cmd, create_state_db, insert_asset, sanitize_username};

const ACCOUNTS: [&str; 2] = ["first.last@example.invalid", "firstlast@example.invalid"];

fn provider(label: &str) -> String {
    let dsid = format!("synthetic-provider-{label}");
    let mut hash = Sha256::new();
    hash.update(b"authenticated-provider-v1");
    for value in ["com", dsid.as_str()] {
        hash.update(value.len().to_string().as_bytes());
        hash.update(b":");
        hash.update(value.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

struct Account {
    username: &'static str,
    label: &'static str,
    path: PathBuf,
    media: PathBuf,
    config: PathBuf,
}

fn seed(root: &Path, username: &'static str, label: &'static str, server: &str) -> Account {
    let media_dir = root.join(format!("media-{label}"));
    std::fs::create_dir(&media_dir).unwrap();
    let media = media_dir.join(format!("{label}.jpg"));
    let bytes = format!("known media belonging only to account {label}").into_bytes();
    std::fs::write(&media, &bytes).unwrap();
    let local_checksum = format!("{:x}", Sha256::digest(&bytes));
    let provider_checksum =
        base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&bytes));
    let conn = create_state_db(root, username);
    conn.execute(
        "UPDATE account_owner SET provider_key=?1",
        [provider(label)],
    )
    .unwrap();
    insert_asset(
        &conn,
        "overlap",
        "downloaded",
        &format!("{label}.jpg"),
        Some(media.to_str().unwrap()),
        None,
        Some(&local_checksum),
    );
    insert_asset(
        &conn,
        "retry",
        "pending",
        &format!("{label}-retry.jpg"),
        None,
        Some(&format!("{label}-retry-error")),
        None,
    );
    conn.execute(
        "UPDATE assets SET size_bytes=?1,checksum=?2,metadata_hash=?3 WHERE id='overlap'",
        params![
            bytes.len() as i64,
            provider_checksum,
            format!("{label}-completed-metadata")
        ],
    )
    .unwrap();
    // Completed per-path publication receipts. Prepared repair receipts would
    // intentionally queue a metadata rewrite, which is separate sync policy.
    conn.execute("INSERT INTO asset_metadata_paths(library,id,version_size,local_path,provider_checksum,local_checksum,download_checksum) VALUES ('PrimarySync','overlap','original',?1,?2,?3,?3)",
        params![media.to_str().unwrap(),provider_checksum,local_checksum]).unwrap();
    // The fixture represents already captured current metadata, not a
    // released-schema row needing unrelated provider backfill during sync.
    conn.execute("INSERT INTO asset_metadata_capture_revisions(library,asset_id,revision,updated_at) VALUES ('PrimarySync','overlap',1,1700000000)",[]).unwrap();
    conn.execute("INSERT INTO metadata(key,value) VALUES ('sync_token:PrimarySync',?1),('pending_sync_token:old:PrimarySync',?2)",params![format!("{label}-cursor"),format!("{label}-historical-debt")]).unwrap();
    drop(conn);
    let namespace = sanitize_username(username);
    std::fs::write(
        root.join(format!("{namespace}.session")),
        br#"{"session_token":"synthetic-session"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join(format!("{namespace}.cache")),
        serde_json::to_vec(&json!({
        "validated_at":jiff::Timestamp::now().as_second(),"account_data":{
            "dsInfo":{"dsid":format!("synthetic-provider-{label}")},
            "webservices":{"ckdatabasews":{"url":format!("{server}/{label}")}}
        }}))
        .unwrap(),
    )
    .unwrap();
    // Explicit empty password source prevents fallback into a real keyring or
    // password prompt if synthetic cached authentication unexpectedly fails.
    let password = root.join(format!("{label}-empty-password"));
    std::fs::write(&password, "").unwrap();
    let config = root.join(format!("{label}.toml"));
    std::fs::write(&config,format!("config_version=2\n[auth]\nusername={}\npassword_file={}\n[download]\ndirectory={}\n[ui]\nfriendly=false\nprogress_bar=false\n",
        crate::common::toml_string(username),crate::common::toml_string(password.to_str().unwrap()),crate::common::toml_string(media_dir.to_str().unwrap()))).unwrap();
    Account {
        username,
        label,
        path: root.join(format!("{namespace}.db")),
        media,
        config,
    }
}

fn rows(path: &Path, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let conn =
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = conn.prepare(sql).unwrap();
    let count = statement.column_count();
    statement
        .query_map([], |r| (0..count).map(|i| r.get(i)).collect())
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[tokio::test]
async fn retired_selection_settings_refuse_before_provider_or_state_writes() {
    let server = MockServer::start().await;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let account = seed(root, ACCOUNTS[0], "A", &server.uri());
    let original_config = std::fs::read_to_string(&account.config).unwrap();
    let state_bytes = std::fs::read(&account.path).unwrap();
    let media_bytes = std::fs::read(&account.media).unwrap();
    for (section, key, value) in [
        ("filters", "filename_exclude", "[]"),
        ("filters", "filename_exclude", "[\"*.AAE\"]"),
        ("filters", "filename_exclude", "[\"[invalid\"]"),
        ("photos", "edited_naming", "'primary'"),
        ("photos", "edited_naming", "'suffix'"),
        ("download.retry", "per_asset", "0"),
        ("download.retry", "per_asset", "10"),
        ("download.retry", "per_asset", "100"),
        ("download.retry", "per_asset", "'invalid'"),
        ("download.retry", "per_transfer", "3"),
    ] {
        let config = format!("{original_config}[{section}]\n{key}={value}\n");
        std::fs::write(&account.config, &config).unwrap();
        let output = command(root, &account, &["sync", "--no-progress-bar"]);
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        // The whole [download.retry] section is removed, whatever it holds.
        let expected = if section == "download.retry" {
            "Remove the [download.retry] section".to_owned()
        } else {
            format!("Remove {key} from [{section}]")
        };
        assert!(error.contains(&expected), "{error}");
        assert_eq!(std::fs::read(&account.config).unwrap(), config.as_bytes());
        assert_eq!(std::fs::read(&account.path).unwrap(), state_bytes);
        assert_eq!(std::fs::read(&account.media).unwrap(), media_bytes);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn rendition_migration_refuses_before_provider_or_state_writes() {
    let server = MockServer::start().await;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let account = seed(root, ACCOUNTS[0], "A", &server.uri());
    let original_config = std::fs::read_to_string(&account.config).unwrap();
    let unversioned = original_config
        .lines()
        .filter(|line| !line.starts_with("config_version"))
        .collect::<Vec<_>>()
        .join("\n");
    let state_bytes = std::fs::read(&account.path).unwrap();
    let media_bytes = std::fs::read(&account.media).unwrap();
    let mut configs = vec![unversioned.clone()];
    for (section, key, value) in [
        ("photos", "resolution", "'original'"),
        ("photos", "resolution", "'none'"),
        ("photos", "live_resolution", "'medium'"),
        ("photos", "live_photo_mode", "'image-only'"),
        ("photos", "edited", "false"),
        ("photos", "alternative", "false"),
        ("photos", "raw_policy", "'prefer-raw'"),
        ("photos", "force_resolution", "true"),
        ("filters", "media", "['photos']"),
    ] {
        configs.push(format!(
            "config_version=2\n{unversioned}\n[{section}]\n{key}={value}\n"
        ));
    }
    for config in configs {
        std::fs::write(&account.config, &config).unwrap();
        for args in [
            vec!["sync", "--no-progress-bar"],
            vec!["import-existing"],
            vec!["config", "show"],
        ] {
            let output = command(root, &account, &args);
            assert!(!output.status.success(), "{args:?}");
            let error = String::from_utf8_lossy(&output.stderr);
            assert!(error.contains("config_version = 2"), "{args:?}: {error}");
            assert!(error.contains("full-resolution"), "{args:?}: {error}");
            assert_eq!(std::fs::read(&account.config).unwrap(), config.as_bytes());
            assert_eq!(std::fs::read(&account.path).unwrap(), state_bytes);
            assert_eq!(std::fs::read(&account.media).unwrap(), media_bytes);
        }
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

fn state(path: &Path) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    ["SELECT * FROM account_owner",
     "SELECT key,value FROM metadata WHERE key LIKE 'sync_token:%' OR key LIKE 'pending_sync_token:%' ORDER BY key",
     "SELECT library,id,version_size,status,filename,local_path,last_error,checksum,local_checksum,capture_repair_metadata_hash,capture_repair_output_checksum,capture_repair_output_size FROM assets ORDER BY library,id,version_size",
     "SELECT * FROM asset_metadata_paths ORDER BY library,id,version_size,local_path",
     "SELECT * FROM asset_metadata_capture_revisions ORDER BY library,asset_id"].iter().map(|sql|rows(path,sql)).collect()
}

fn command(root: &Path, account: &Account, args: &[&str]) -> std::process::Output {
    clean_cmd()
        .env("KEI_DATA_DIR", root)
        .env("ICLOUD_USERNAME", account.username)
        .env_remove("KEI_PASSWORD_FILE")
        .env_remove("KEI_PASSWORD_COMMAND")
        .env_remove("KEI_REQUEST_DUMP_DIR")
        .env_remove("RUST_LOG")
        .args(["--config", account.config.to_str().unwrap()])
        .args(args)
        .timeout(Duration::from_secs(30))
        .output()
        .unwrap()
}

fn success(out: &std::process::Output) {
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[derive(Clone)]
struct OfflinePhotos;
impl Respond for OfflinePhotos {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let path = request.url.path();
        let label = path.split('/').nth(1).unwrap();
        let value = if path.ends_with("/zones/list") {
            json!({"zones":if path.contains("/private/") { vec![json!({"zoneID":{"zoneName":"PrimarySync","ownerRecordName":"_defaultOwner"}})] } else { vec![] }})
        } else if path.ends_with("/changes/database") {
            json!({"syncToken":"offline-database-cursor","moreComing":false,"zones":[]})
        } else if body
            .get("query")
            .and_then(|query| query.get("recordType"))
            .and_then(Value::as_str)
            == Some("CheckIndexingState")
        {
            json!({"records":[{"fields":{"state":{"value":"FINISHED"}}}]})
        } else if path.ends_with("/changes/zone") {
            json!({"zones":[{"zoneID":{"zoneName":"PrimarySync","ownerRecordName":"_defaultOwner"},"syncToken":format!("{label}-cursor"),"moreComing":false,"records":[]}]})
        } else if path.ends_with("/records/lookup") {
            json!({"records":body.get("records").unwrap().as_array().unwrap().iter().map(|wanted| json!({"recordName":wanted.get("recordName").unwrap(),"zoneID":{"zoneName":"PrimarySync","ownerRecordName":"_defaultOwner"},"serverErrorCode":"UNKNOWN_ITEM"})).collect::<Vec<_>>()})
        } else if path.ends_with("/internal/records/query/batch") {
            json!({"batch":[{"records":[{"fields":{"itemCount":{"value":0}}}]}]})
        } else if path.ends_with("/records/query") {
            json!({"records":[],"syncToken":format!("{label}-cursor")})
        } else {
            panic!("unexpected offline Photos request: {path}");
        };
        ResponseTemplate::new(200).set_body_json(value)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn account_ownership_overlapping_state_isolated_through_every_cli_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(OfflinePhotos)
        .mount(&server)
        .await;
    let paths: &[&[&str]] = &[
        &["status", "--downloaded", "--pending"],
        &["manifest"],
        &["verify"],
        &["reconcile"],
        &["doctor", "--json"],
        &["import-existing"],
        &["sync", "--no-progress-bar"],
        &["reset", "sync-token", "--yes"],
        &["reset", "state", "--yes"],
    ];
    for args in paths {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let a = seed(root, ACCOUNTS[0], "A", &server.uri());
        let b = seed(root, ACCOUNTS[1], "B", &server.uri());
        assert_ne!(a.path, b.path);
        let a_state = state(&a.path);
        let b_state = state(&b.path);
        assert_ne!(a_state, b_state);
        let original_b = std::fs::read(&b.path).unwrap();
        // Deliberately place A's complete owner/catalogue/retry/receipt state
        // at B's hashed path. All nine entrypoints must refuse before access.
        std::fs::remove_file(&b.path).unwrap();
        std::fs::copy(&a.path, &b.path).unwrap();
        let before = std::fs::read(&b.path).unwrap();
        let source = std::fs::read(&a.path).unwrap();
        let before_rows = state(&b.path);
        let request_count = server.received_requests().await.unwrap().len();
        let out = command(root, &b, args);
        assert_eq!(
            std::fs::read(&a.media).unwrap(),
            b"known media belonging only to account A",
            "{args:?}: refused original owner media"
        );
        assert_eq!(
            std::fs::read(&b.media).unwrap(),
            b"known media belonging only to account B",
            "{args:?}: refused requesting owner media"
        );
        let diagnostics = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            diagnostics.contains("belongs to a different Apple ID"),
            "{args:?}: {diagnostics}"
        );
        assert!(
            !diagnostics.contains(ACCOUNTS[0]) && !diagnostics.contains(ACCOUNTS[1]),
            "unredacted account diagnostic"
        );
        if args[0] == "doctor" {
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert!(
                report["checks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["name"] == "state_db" && c["status"] == "error")
            );
        } else {
            assert!(!out.status.success(), "{args:?}: owner refusal must fail");
        }
        assert_eq!(
            before,
            std::fs::read(&b.path).unwrap(),
            "{args:?}: refused copy bytes"
        );
        assert_eq!(
            source,
            std::fs::read(&a.path).unwrap(),
            "{args:?}: original owner bytes"
        );
        assert_eq!(
            before_rows,
            state(&b.path),
            "{args:?}: refused rows and receipts"
        );
        let requests = server.received_requests().await.unwrap();
        for request in &requests[request_count..] {
            assert!(
                !request.url.path().ends_with("/changes/zone")
                    && !request.url.path().ends_with("/records/lookup"),
                "{args:?}: must not start a sync cycle"
            );
        }
        if args[0] == "import-existing" {
            assert_eq!(
                requests.len(),
                request_count,
                "import must refuse before provider enumeration"
            );
        }
        // Restore only the correct disposable B snapshot, then prove both
        // legitimate owners can reopen through the same entrypoint.
        std::fs::write(&b.path, original_b).unwrap();
        assert_eq!(state(&b.path), b_state);
        // Genuine owner positive controls through the actual command. A's
        // explicit resets may mutate A, but no route may read or mutate B.
        for (selected, other) in [(&a, &b), (&b, &a)] {
            // A completed sync replaces an account's previous state file with
            // its sync-core file, so compare whichever files the other has.
            let other_files = account_state_files(other);
            let other_state = other.path.exists().then(|| state(&other.path));
            let out = command(root, selected, args);
            if args[0] == "import-existing" {
                // It gets past the owner check and stops at the empty library.
                let error = String::from_utf8_lossy(&out.stderr);
                assert!(error.contains("iCloud returned no photos"), "{error}");
            } else {
                success(&out);
            }
            assert_eq!(
                std::fs::read(&a.media).unwrap(),
                b"known media belonging only to account A",
                "{args:?}: A media before fixture restoration"
            );
            assert_eq!(
                std::fs::read(&b.media).unwrap(),
                b"known media belonging only to account B",
                "{args:?}: B media before fixture restoration"
            );
            assert_eq!(
                other.path.exists().then(|| state(&other.path)),
                other_state,
                "{args:?}: other account rows"
            );
            assert_eq!(
                account_state_files(other),
                other_files,
                "{args:?}: other account DB bytes"
            );
            if args[0] == "status" || args[0] == "manifest" {
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(stdout.contains(&format!("{}.jpg", selected.label)));
                assert!(
                    !stdout.contains(&format!("{}.jpg", other.label)),
                    "cross-account output"
                );
            }
            if args[0] == "reset" && args[1] == "state" {
                assert!(!selected.path.exists());
                // Restore only this disposable fixture for the next positive
                // owner and the deliberate misbound phase.
                let restored = seed_restore(root, selected, &server.uri());
                assert_eq!(
                    state(&restored.path),
                    if selected.label == "A" {
                        a_state.clone()
                    } else {
                        b_state.clone()
                    }
                );
            }
        }
        assert_eq!(
            std::fs::read(&a.media).unwrap(),
            b"known media belonging only to account A"
        );
        assert_eq!(
            std::fs::read(&b.media).unwrap(),
            b"known media belonging only to account B"
        );
    }
}

/// The bytes of an account's previous-engine and sync-core state files.
fn account_state_files(account: &Account) -> Vec<(PathBuf, Vec<u8>)> {
    [account.path.clone(), account.path.with_extension("sync.db")]
        .into_iter()
        .filter_map(|path| std::fs::read(&path).ok().map(|bytes| (path, bytes)))
        .collect()
}

fn seed_restore(root: &Path, account: &Account, server: &str) -> Account {
    // Fresh seed reuses existing synthetic media/config directories only.
    std::fs::remove_dir_all(account.media.parent().unwrap()).unwrap();
    seed(root, account.username, account.label, server)
}

#[test]
fn account_ownership_exact_alias_spellings_remain_separate_with_same_provider_pin() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let a = seed(root, ACCOUNTS[0], "A", "http://127.0.0.1:1");
    let b = seed(root, ACCOUNTS[1], "B", "http://127.0.0.1:1");
    Connection::open(&b.path)
        .unwrap()
        .execute("UPDATE account_owner SET provider_key=?1", [provider("A")])
        .unwrap();
    let a_state = state(&a.path);
    let b_state = state(&b.path);
    for _ in 0..2 {
        for (selected, other) in [(&a, &b), (&b, &a)] {
            let out = command(root, selected, &["manifest"]);
            success(&out);
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(stdout.contains(&format!("{}.jpg", selected.label)));
            assert!(!stdout.contains(&format!("{}.jpg", other.label)));
        }
        assert_eq!(state(&a.path), a_state);
        assert_eq!(state(&b.path), b_state);
    }
}

// A real service process, real 60-second watch cadence, synthetic account only.
// The receipt fault interrupts between durable capture and stream emission.
/// Issue #1161: once the first complete sync removed the previous engine's
/// file, a pre-namespace `<name>.db` from an older release must not stop the
/// next start, and must not be adopted beside the sync core's file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_pre_namespace_file_does_not_block_state_after_the_upgrade_finished() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(OfflinePhotos)
        .mount(&server)
        .await;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let account = seed(root, ACCOUNTS[0], "A", &server.uri());
    let current = account.path.with_extension("sync.db");
    // The file set a release before account namespaces left behind.
    let stale: Vec<(PathBuf, Vec<u8>)> = [".db", ".db-wal", ".session", ".lock"]
        .iter()
        .map(|suffix| {
            let path = root.join(format!("firstlastexampleinvalid{suffix}"));
            let bytes = format!("stale pre-namespace {suffix}").into_bytes();
            std::fs::write(&path, &bytes).unwrap();
            (path, bytes)
        })
        .collect();
    let stale_unchanged = |phase: &str| {
        for (path, bytes) in &stale {
            assert_eq!(&std::fs::read(path).unwrap(), bytes, "{phase}: {path:?}");
        }
    };
    let media = || std::fs::read(&account.media).unwrap();
    let media_before = media();

    // First sync upgrades, lists every zone and removes the previous file.
    let upgraded = "Upgraded the state database";
    let out = command(root, &account, &["sync", "--no-progress-bar"]);
    success(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(upgraded), "{stderr}");
    assert!(!account.path.exists(), "previous engine file removed");
    assert!(current.exists(), "sync core state written");
    stale_unchanged("first sync");

    // The next start uses the sync core's state. Before the fix it refused
    // here, before authentication, asking for an ownership migration.
    let out = command(root, &account, &["sync", "--no-progress-bar"]);
    success(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains(upgraded), "{stderr}");
    assert!(
        !stderr.contains("Removed the previous state file"),
        "{stderr}"
    );
    assert!(!account.path.exists(), "no previous engine file reappears");
    assert!(current.exists());
    stale_unchanged("second sync");
    assert_eq!(media(), media_before);

    // Offline commands resolve the same state.
    let out = command(root, &account, &["status"]);
    success(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let current_name = current.file_name().unwrap().to_str().unwrap();
    assert!(stdout.contains(current_name), "{stdout}");
    // The mock lists no photos, so the carried-over copy is a leftover.
    let out = command(root, &account, &["status", "--leftovers"]);
    success(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("A.jpg"));
    stale_unchanged("status");

    // Explicit adoption refuses to put stale state beside the sync core's
    // file, before signing in.
    let requests = server.received_requests().await.unwrap().len();
    let stale_db = stale[0].0.to_str().unwrap();
    let out = command(
        root,
        &account,
        &[
            "migrate-state",
            "--legacy-db",
            stale_db,
            "--confirm-ownership",
        ],
    );
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("already has its own state database"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!account.path.exists(), "nothing adopted");
    assert_eq!(server.received_requests().await.unwrap().len(), requests);
    stale_unchanged("migrate-state");
    assert_eq!(media(), media_before);
}
