//! Reconstructed history, not captured reporter data or a simulated provider sync.
//!
//! The default gate seeds the checked-in v0.24.0 schema. Release
//! qualification runs `released_binary_history_upgrades_and_repeats_quietly`
//! once per release in `scripts/ci/upgrade-pins.json`: that release's own
//! binary creates the state and, for a checked-in schema, proves the file
//! still matches it; for the stable, beta, baseline and legacy pins the candidate
//! then upgrades that state. Both run inside a
//! Linux network namespace, and neither contacts iCloud, so a cycle here is
//! the offline `reconcile` and `verify --checksums` pair.
//!
//! The stable and beta pins follow each release. The baseline pin stays on
//! one release and uses a checked-in config with every setting of that
//! release: the candidate must read the same settings from that file as the
//! release did, and must not need it changed. The legacy pin stays on the
//! last release that kept its state in `<account>.db`.
use std::path::{Path, PathBuf};

use base64::Engine as _;
use rusqlite::Connection;
use sha2::{Digest, Sha256};

const SCHEMA: &str = include_str!("../data/released-v0240-schema.sql");
const PINS: &str = include_str!("../../scripts/ci/upgrade-pins.json");
const USERNAME: &str = "upgrade@example.invalid";

/// The copies every history records: library, record, version, file, bytes.
const ENTRIES: [(&str, &str, &str, &str, &[u8]); 4] = [
    (
        "PrimarySync",
        "same",
        "original",
        "original.jpg",
        b"synthetic original bytes; never a reporter photo",
    ),
    (
        "PrimarySync",
        "same",
        "adjusted",
        "edited.jpg",
        b"synthetic edited rendition",
    ),
    (
        "SharedSync-synthetic",
        "same",
        "original",
        "shared.jpg",
        b"synthetic shared-library bytes",
    ),
    (
        "PrimarySync",
        "removed",
        "original",
        "removed.jpg",
        b"synthetic locally removed bytes",
    ),
];
const PARTIAL: &[u8] = b"synthetic partial transfer";

fn command(binary: &Path, root: &Path, args: &[&str]) -> assert_cmd::Command {
    let mut command = assert_cmd::Command::new(binary);
    command
        .env_clear()
        .env("ICLOUD_USERNAME", USERNAME)
        .env("KEI_DATA_DIR", root)
        .arg("--config")
        .arg(root.join("config.toml"))
        .args(args)
        .timeout(std::time::Duration::from_secs(15));
    command
}

fn run(binary: &Path, root: &Path, args: &[&str], success: bool) -> String {
    let output = command(binary, root, args).output().unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "command {binary:?} {args:?}: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
}

/// The settings `binary` reads from the config, as `kei config show` prints
/// them.
fn shown_settings(binary: &Path, root: &Path) -> toml::Value {
    let output = command(binary, root, &["config", "show"]).output().unwrap();
    assert!(
        output.status.success(),
        "{binary:?} config show: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    toml::from_str(&String::from_utf8(output.stdout).unwrap()).unwrap()
}

fn rows(db: &Path, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
    let conn = Connection::open(db).unwrap();
    let mut stmt = conn.prepare(sql).unwrap();
    let columns = stmt.column_count();
    stmt.query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn schema_version(db: &Path) -> i32 {
    Connection::open(db)
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

fn text(values: &[&str]) -> Vec<Vec<rusqlite::types::Value>> {
    values
        .iter()
        .map(|value| vec![rusqlite::types::Value::Text((*value).to_owned())])
        .collect()
}

fn candidate() -> PathBuf {
    PathBuf::from(assert_cmd::cargo::cargo_bin!("kei"))
}

/// Write the media files and the previous engine's records of them, plus
/// an interrupted previous cycle.
fn seed_legacy(db: &Path, media: &Path) {
    let conn = Connection::open(db).unwrap();
    for (library, id, version, filename, bytes) in ENTRIES {
        let path = media.join(filename);
        std::fs::write(&path, bytes).unwrap();
        let checksum = format!("{:x}", Sha256::digest(bytes));
        let provider_checksum =
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(bytes));
        conn.execute("INSERT INTO assets(library,id,version_size,checksum,filename,created_at,size_bytes,media_type,status,local_path,last_seen_at,local_checksum,download_checksum) VALUES (?1,?2,?3,?8,?5,1000,?6,'photo','downloaded',?7,1000,?4,?4)",
            rusqlite::params![library,id,version,checksum,filename,bytes.len() as i64,path.to_str().unwrap(),provider_checksum]).unwrap();
    }
    // Deliberate fixture SQL models already-persisted provider facts and an
    // interrupted previous cycle. It is not attributed to the released CLI.
    conn.execute_batch("
        INSERT INTO asset_master_mappings VALUES ('PrimarySync','same','master-primary',1000),('SharedSync-synthetic','same','master-shared',1000);
        INSERT INTO legacy_master_state_owners VALUES ('PrimarySync','master-primary','same',1000);
        INSERT INTO asset_albums VALUES ('PrimarySync','same','Original album','icloud'),('SharedSync-synthetic','same','Shared album','icloud');
        INSERT INTO metadata VALUES ('sync_token:PrimarySync','committed-before-interruption'),('pending_sync_token:old-enum:PrimarySync','uncommitted-tail'),('config_hash','old-config'),('enum_config_hash','old-enum');
        INSERT INTO metadata_capture_state(library,pending_revision,failed_assets,updated_at) VALUES ('PrimarySync',1,1,1000);
        INSERT INTO sync_runs(started_at,status) VALUES (1000,'running');
        INSERT INTO assets(library,id,version_size,checksum,filename,created_at,size_bytes,media_type,status,last_seen_at,last_error) VALUES ('PrimarySync','pending','original','pending-checksum','pending.jpg',1000,100,'photo','pending',1000,'interrupted transfer');
        UPDATE assets SET title='edited title',metadata_write_failed_at=1001 WHERE library='PrimarySync' AND id='same' AND version_size='adjusted';
    ").unwrap();
    std::fs::write(media.join("pending.jpg.part"), PARTIAL).unwrap();
}

/// Write the media files and the v0.30 sync core's records of them: four
/// saved copies, an owed download with its partial file, and a saved
/// position.
fn seed_sync(db: &Path, media: &Path) {
    let conn = Connection::open(db).unwrap();
    for (library, id, version, filename, bytes) in ENTRIES {
        std::fs::write(media.join(filename), bytes).unwrap();
        let provider_checksum =
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(bytes));
        conn.execute(
            "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state)
             VALUES (?1, ?2, ?3, '', ?4, ?5, ?6, ?7, 'done')",
            rusqlite::params![
                library,
                format!("{id}-{version}"),
                version,
                filename,
                bytes.len() as i64,
                provider_checksum,
                format!("{:x}", Sha256::digest(bytes)),
            ],
        )
        .unwrap();
    }
    conn.execute_batch(
        "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state, attempts, last_error)
             VALUES ('PrimarySync', 'pending-original', 'original', '', 'pending.jpg', 100, 'pending-checksum', 'pending', 1, 'interrupted transfer');
         INSERT INTO zones (zone, position, listed) VALUES ('PrimarySync', 'committed-before-interruption', 1);",
    )
    .unwrap();
    // From schema 6 a release writes each path's case- and Unicode-folded
    // key with the row, and fills any empty key when it opens the file. The
    // fixture paths are lowercase ASCII, so each key is its path.
    let keyed: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('files') WHERE name = 'path_key')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    if keyed {
        conn.execute("UPDATE files SET path_key = path", [])
            .unwrap();
    }
    std::fs::write(media.join("pending.jpg.kei-tmp"), PARTIAL).unwrap();
}

/// The released binary checks the history it was given: every copy
/// verifies, and an external edit is reported, by name, without changing
/// state. Each release words its report differently; the pin names the
/// labels it prints.
fn released_checks(old: &Path, root: &Path, db: &Path, table: &str, pin: &serde_json::Value) {
    let verified = pin["verified_label"].as_str().unwrap();
    let changed = pin["changed_label"].as_str().unwrap();
    // Column widths differ between releases; compare words, not spacing.
    let words = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let all = format!("SELECT * FROM {table} ORDER BY rowid");
    let before = rows(db, &all);
    let intact = words(run(old, root, &["verify", "--checksums"], true));
    assert!(intact.contains(&format!("{verified} 4")), "{intact}");
    let edited = root.join("media/edited.jpg");
    let bytes = std::fs::read(&edited).unwrap();
    std::fs::write(&edited, b"external edit").unwrap();
    let report = words(run(old, root, &["verify", "--checksums"], false));
    assert!(
        report.contains(&format!("{changed} {}", edited.display())),
        "{report}"
    );
    assert!(report.contains(&format!("{verified} 3")), "{report}");
    std::fs::write(&edited, bytes).unwrap();
    assert_eq!(
        rows(db, &all),
        before,
        "the released verify changed {table}"
    );
}

/// The tables, indexes and triggers in `db`, without the account header
/// that `kei migrate-state` adds and the checked-in schemas leave out.
fn schema_objects(conn: &Connection) -> Vec<(String, String, String, String)> {
    conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master
         WHERE name NOT LIKE 'sqlite_%' AND name != 'account_owner' ORDER BY type, name",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
    .unwrap()
    .collect::<Result<Vec<_>, _>>()
    .unwrap()
}

/// SQLite's `-wal`, `-shm` and `-journal` files beside `db` that exist now.
fn companions(db: &Path) -> Vec<String> {
    ["-wal", "-shm", "-journal"]
        .into_iter()
        .map(|suffix| format!("{}{suffix}", db.display()))
        .filter(|path| Path::new(path).exists())
        .collect()
}

/// What the candidate does with a released history: upgrade it on the first
/// command, report the copy removed before the upgrade, then leave state,
/// media and the previous-engine file alone on repeat cycles. Reading the
/// previous-engine file must not leave `-wal` or `-shm` beside it, as rc.2's
/// `sync --dry-run` did: a dry run reads it through the same upgrade.
fn candidate_cycles(root: &Path, state_db: &Path, legacy: Option<&Path>) {
    let current = candidate();
    let media = root.join("media");
    let part = ["pending.jpg.part", "pending.jpg.kei-tmp"]
        .map(|name| media.join(name))
        .into_iter()
        .find(|path| path.exists())
        .unwrap();
    std::fs::remove_file(media.join("removed.jpg")).unwrap();
    let legacy_bytes = legacy.map(|db| std::fs::read(db).unwrap());
    let legacy_companions = legacy.map(companions);
    // The first command builds the new state from verified copies and
    // leaves the released file untouched until a full listing completes.
    let verification = run(&current, root, &["verify", "--checksums"], false);
    assert!(verification.contains("MISSING"), "{verification}");
    assert!(verification.contains("removed.jpg"), "{verification}");
    assert_eq!(legacy.map(companions), legacy_companions);
    let saved = if legacy.is_some() {
        "SELECT path FROM imported ORDER BY path"
    } else {
        "SELECT path FROM files WHERE state = 'done' ORDER BY path"
    };
    assert_eq!(
        rows(state_db, saved),
        text(&["edited.jpg", "original.jpg", "removed.jpg", "shared.jpg"])
    );
    // Reconcile lists the missing copy for the next sync; it never deletes,
    // grants identity, or pretends restoration is a download.
    let reconciled = run(&current, root, &["reconcile"], true);
    assert!(reconciled.contains("removed.jpg"), "{reconciled}");
    if legacy.is_none() {
        assert_eq!(
            rows(
                state_db,
                "SELECT path FROM files WHERE state = 'pending' ORDER BY path"
            ),
            text(&["pending.jpg", "removed.jpg"])
        );
    }
    std::fs::write(media.join("removed.jpg"), ENTRIES[3].4).unwrap();
    let all = if legacy.is_some() {
        "SELECT * FROM imported ORDER BY path"
    } else {
        "SELECT * FROM files ORDER BY path"
    };
    let stable = rows(state_db, all);
    let version = schema_version(state_db);
    for _ in 0..2 {
        run(&current, root, &["reconcile"], true);
        run(&current, root, &["verify", "--checksums"], true);
        assert_eq!(rows(state_db, all), stable);
        assert_eq!(schema_version(state_db), version);
        if let (Some(db), Some(bytes)) = (legacy, &legacy_bytes) {
            assert_eq!(&std::fs::read(db).unwrap(), bytes);
        }
        assert_eq!(legacy.map(companions), legacy_companions);
        for (_, _, _, filename, bytes) in ENTRIES {
            assert_eq!(std::fs::read(media.join(filename)).unwrap(), bytes);
        }
        assert_eq!(std::fs::read(&part).unwrap(), PARTIAL);
    }
}

#[test]
fn released_v0240_history_upgrades_without_changing_the_released_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let db = root.join("upgradeexampleinvalid.db");
    let media = root.join("media");
    super::write_sync_config(&root.join("config.toml"), media.to_str().unwrap());
    std::fs::create_dir(&media).unwrap();
    Connection::open(&db)
        .unwrap()
        .execute_batch(SCHEMA)
        .unwrap();
    assert_eq!(schema_version(&db), 25);
    seed_legacy(&db, &media);
    // Unowned released state is never silently adopted by an offline command.
    let refusal = run(&candidate(), root, &["verify"], false);
    assert!(refusal.contains("confirm it belongs to this Apple ID"));
    assert_eq!(schema_version(&db), 25);
    // Synthetic setup models the post-confirmation owner header only. The
    // real SQLite backup/adoption transition is tested in state::db::account.
    let legacy = root.join(format!(
        "{}.db",
        super::support::sanitize_username(USERNAME)
    ));
    std::fs::copy(&db, &legacy).unwrap();
    let adopted = Connection::open(&legacy).unwrap();
    super::support::bind_synthetic_owner(&adopted, USERNAME);
    // Released state files are in WAL mode. Closing cleanly leaves no -wal
    // or -shm, so any the candidate leaves are its own.
    adopted.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(adopted);
    assert_eq!(companions(&legacy), Vec::<String>::new());
    candidate_cycles(root, &legacy.with_extension("sync.db"), Some(&legacy));
}

/// A release from `scripts/ci/upgrade-pins.json` creates its own state,
/// which must match the pin's checked-in schema file, if it has one. A
/// `schema` pin stops there. A `stable`, `beta`, `baseline` or `legacy` pin then checks
/// the state with the released binary, and the candidate upgrades it. The
/// `baseline` pin does all of it with its checked-in config, which the
/// candidate must read as the release did and leave as it is.
/// `scripts/qualify-released-upgrade.py` verifies the binary against the
/// release's checksums and the pin first.
#[test]
#[ignore = "needs a released kei binary; run by scripts/qualify-released-upgrade.py"]
fn released_binary_history_upgrades_and_repeats_quietly() {
    let tag = std::env::var("KEI_TEST_RELEASED_TAG").expect("KEI_TEST_RELEASED_TAG names a pin");
    let role =
        std::env::var("KEI_TEST_RELEASED_ROLE").expect("KEI_TEST_RELEASED_ROLE is the pin's role");
    let old = PathBuf::from(
        std::env::var_os("KEI_TEST_RELEASED_BINARY")
            .expect("KEI_TEST_RELEASED_BINARY is the verified released binary"),
    );
    let pins: serde_json::Value = serde_json::from_str(PINS).unwrap();
    let pin = pins["releases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pin| pin["tag"] == tag.as_str() && pin["role"] == role.as_str())
        .unwrap_or_else(|| panic!("{role} {tag} is not in scripts/ci/upgrade-pins.json"));
    let version = assert_cmd::Command::new(&old)
        .env_clear()
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(version.stdout).unwrap().trim(),
        pin["version"].as_str().unwrap()
    );

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let media = root.join("media");
    std::fs::create_dir(&media).unwrap();
    let config = root.join("config.toml");
    let mut released_config = String::new();
    if let Some(file) = pin["config_file"].as_str() {
        // The scratch folder's name needs no TOML escaping.
        let scratch = root.to_str().unwrap();
        assert!(!scratch.contains(['"', '\\']), "{scratch}");
        released_config = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
            .unwrap()
            .replace("@ROOT@", scratch);
    } else {
        if let Some(config_version) = pin["config_version"].as_i64() {
            released_config.push_str(&format!("config_version = {config_version}\n"));
        }
        released_config.push_str(&format!(
            "[download]\ndirectory = {}\n",
            crate::common::toml_string(media.to_str().unwrap())
        ));
    }
    std::fs::write(&config, &released_config).unwrap();
    let legacy = root.join(format!(
        "{}.db",
        super::support::sanitize_username(USERNAME)
    ));
    let state_db = legacy.with_extension("sync.db");
    let schema = i32::try_from(pin["schema"].as_i64().unwrap()).unwrap();

    // The released binary creates the state with its own migrations.
    let created = match pin["state"].as_str().unwrap() {
        "legacy-unowned" => {
            // Before account-bound filenames, an empty file named after the
            // username; v0.24.0 migrates it without an owner header.
            let unowned = root.join("upgradeexampleinvalid.db");
            std::fs::write(&unowned, []).unwrap();
            run(&old, root, &["verify"], true);
            unowned
        }
        "legacy" => {
            // The header `kei migrate-state` writes on an empty file.
            let conn = Connection::open(&legacy).unwrap();
            super::support::bind_synthetic_owner(&conn, USERNAME);
            drop(conn);
            run(&old, root, &["verify"], true);
            assert!(!state_db.exists());
            legacy.clone()
        }
        "sync" => {
            let account = super::support::sanitize_username(USERNAME);
            std::fs::write(&state_db, []).unwrap();
            let refused = !command(&old, root, &["verify"])
                .output()
                .unwrap()
                .status
                .success();
            let conn = Connection::open(&state_db).unwrap();
            if refused {
                // Up to v0.30.0-rc.2 a command creates the state on an
                // empty file, then refuses it until it records the account,
                // as a sync would.
            } else {
                // From v0.30.0 only a sync creates state, and a file that
                // records nothing counts as none. Fixture SQL records the
                // account, in the table every release keeps it in; the
                // released binary creates the rest.
                assert_eq!(std::fs::metadata(&state_db).unwrap().len(), 0);
                conn.execute_batch(
                    "CREATE TABLE kv (\n    key TEXT PRIMARY KEY,\n    value TEXT NOT NULL\n) STRICT;",
                )
                .unwrap();
            }
            conn.execute(
                "INSERT INTO kv (key, value) VALUES ('account_key', ?1)",
                [account],
            )
            .unwrap();
            drop(conn);
            run(&old, root, &["verify"], true);
            state_db.clone()
        }
        other => panic!("unknown released state {other:?} for {tag}"),
    };
    assert_eq!(schema_version(&created), schema, "released schema");
    // The default gate seeds upgrade tests from checked-in schemas; each
    // must match what its release really creates.
    if let Some(file) = pin["schema_file"].as_str() {
        let expected = Connection::open_in_memory().unwrap();
        expected
            .execute_batch(
                &std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(file)).unwrap(),
            )
            .unwrap();
        assert_eq!(
            schema_objects(&Connection::open(&created).unwrap()),
            schema_objects(&expected),
            "released schema drift: {file} differs from what {tag} creates"
        );
    }
    if pin["role"] == "schema" {
        return;
    }

    let legacy = match pin["state"].as_str().unwrap() {
        "legacy" => {
            seed_legacy(&legacy, &media);
            released_checks(&old, root, &legacy, "assets", pin);
            Some(legacy)
        }
        "sync" => {
            seed_sync(&state_db, &media);
            released_checks(&old, root, &state_db, "files", pin);
            None
        }
        other => panic!("{tag}: a {other} state is checked for its schema only"),
    };

    if pin["role"] == "baseline" {
        // Nobody edits the baseline's config for the candidate. The
        // candidate reads from it every setting the release read, with the
        // same value. A candidate that drops, renames or reinterprets one
        // fails here: see docs/dev/ci.md, "The v0.30.0 baseline".
        assert_eq!(
            shown_settings(&candidate(), root),
            shown_settings(&old, root),
            "the candidate reads {tag}'s config differently than {tag} did"
        );
    } else {
        // Upgrading starts by adding the marker the current config requires.
        super::write_sync_config(&config, media.to_str().unwrap());
    }
    candidate_cycles(root, &state_db, legacy.as_deref());
    if pin["role"] == "baseline" {
        assert_eq!(std::fs::read_to_string(&config).unwrap(), released_config);
        assert_eq!(
            rows(
                &state_db,
                "SELECT path FROM files WHERE state != 'done' ORDER BY path"
            ),
            text(&["pending.jpg", "removed.jpg"]),
            "the candidate owes more than the download {tag} owed and the copy removed above"
        );
    }
}
