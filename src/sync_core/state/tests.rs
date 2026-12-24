#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

#[cfg(unix)]
use std::path::PathBuf;

use super::work::retry_delay;
use super::*;
use crate::download::paths;
use crate::icloud::photos::feed::Observation;

mod migrations;

/// Startup counts saved copies on a read-only connection, before state
/// from schema 4 or earlier gets its `held` column.
#[test]
fn saved_copies_are_counted_in_state_without_holds() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE files (path TEXT NOT NULL, state TEXT NOT NULL,
             wanted INTEGER NOT NULL);
         INSERT INTO files VALUES ('a', 'done', 1), ('b', 'done', 0),
             ('c', 'modified', 1), ('d', 'pending', 1);",
    )
    .unwrap();
    assert_eq!(saved_or_held_count(&conn).unwrap(), 1);
    conn.execute_batch(
        "ALTER TABLE files ADD COLUMN held TEXT;
         INSERT INTO files VALUES ('e', 'modified', 1, 'read_only');",
    )
    .unwrap();
    assert_eq!(saved_or_held_count(&conn).unwrap(), 2);
}

/// #1325: only a copy that still holds the bytes kei downloaded is
/// checked by its length. A copy sync found in place has no recorded
/// download, and a copy kept from an iCloud update has the newer
/// version's size.
#[tokio::test]
async fn copies_to_look_for_says_which_lengths_are_known() {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("a.sync.db")).await.unwrap();
    state
        .with(|conn| {
            conn.execute_batch(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum,
                     sha256, source_sha, state, held)
                 VALUES
                     ('Z', 'A', 'o', '', 'downloaded', 4, 'c', 'x', 'x', 'done', NULL),
                     ('Z', 'B', 'o', '', 'rewritten', 4, 'c', 'y', 'x', 'done', NULL),
                     ('Z', 'C', 'o', '', 'found', 4, 'c', 'z', NULL, 'done', NULL),
                     ('Z', 'D', 'o', '', 'kept', 4, 'c', 'w', 'w', 'modified', 'read_only'),
                     ('Z', 'E', 'o', '', 'changed', 4, 'c', 'v', 'v', 'modified', NULL),
                     ('Z', 'F', 'o', '', 'owed', 4, 'c', NULL, NULL, 'pending', NULL);",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let copies: Vec<(String, bool)> = state
        .copies_to_look_for()
        .await
        .unwrap()
        .into_iter()
        .map(|copy| (copy.path, copy.downloaded))
        .collect();
    assert_eq!(
        copies,
        [
            ("downloaded".to_owned(), true),
            ("found".to_owned(), false),
            ("kept".to_owned(), false),
            ("rewritten".to_owned(), false),
        ]
    );
}

/// A carried-over copy's size is matched by length alone only while its
/// recorded hash is still the downloaded bytes' hash, or it has no hash.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_carried_over_copies_say_which_lengths_are_known()
 {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("a.sync.db")).await.unwrap();
    let copy = |path: &str, sha256: Option<&str>, source_sha: Option<&str>| ImportedCopy {
        path: path.into(),
        zone: "Z".into(),
        master: path.into(),
        rendition: "original".into(),
        size: 4,
        sha256: sha256.map(Into::into),
        checksum: "c".into(),
        source_sha: source_sha.map(Into::into),
        meta_fields: None,
        meta_hash: None,
        may_replace: true,
    };
    state
        .insert_imported(vec![
            copy("downloaded", Some("x"), Some("x")),
            copy("rewritten", Some("y"), Some("x")),
            copy("unhashed", None, None),
            copy("found", Some("z"), None),
        ])
        .await
        .unwrap();
    let copies: Vec<(String, bool)> = state
        .carried_over_to_look_for()
        .await
        .unwrap()
        .into_iter()
        .map(|copy| (copy.path, copy.downloaded))
        .collect();
    assert_eq!(
        copies,
        [
            ("downloaded".to_owned(), true),
            ("found".to_owned(), false),
            ("rewritten".to_owned(), false),
            ("unhashed".to_owned(), true),
        ]
    );
}

fn asset(name: &str, master: &str) -> Observation {
    Observation::Asset {
        name: name.into(),
        master: Some(master.into()),
        body: "{}".into(),
        deleted: false,
        hidden: false,
        sparse: None,
    }
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut file = path.as_os_str().to_owned();
    file.push(suffix);
    PathBuf::from(file)
}

#[cfg(unix)]
#[tokio::test]
async fn new_state_files_are_readable_by_their_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let state = State::open(&path).await.unwrap();
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
        .await
        .unwrap();
    assert_eq!(mode(&path), 0o600);
    // SQLite creates its log files with the database file's mode.
    assert_eq!(mode(&with_suffix(&path, "-wal")), 0o600);
    assert_eq!(mode(&with_suffix(&path, "-shm")), 0o600);

    let copy = dir.path().join("a.preview.db");
    state.copy_to(&copy).await.unwrap();
    assert_eq!(mode(&copy), 0o600);
    state.close().await.unwrap();
    let copied = State::open(&copy).await.unwrap();
    assert_eq!(copied.position("Z").await.unwrap().as_deref(), Some("t1"));
}

#[cfg(unix)]
#[tokio::test]
async fn opening_a_readable_state_file_restricts_it_to_its_owner() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    // A state file and log left readable by an earlier build.
    let state = State::open(&path).await.unwrap();
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
        .await
        .unwrap();
    state.close().await.unwrap();
    let wal = with_suffix(&path, "-wal");
    std::fs::write(&wal, b"").unwrap();
    for file in [&path, &wal] {
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    // A symlink beside it is not followed.
    let other = dir.path().join("other");
    std::fs::write(&other, b"").unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::os::unix::fs::symlink(&other, with_suffix(&path, "-shm")).unwrap();
    owner_only(&path).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&wal), 0o600);
    assert_eq!(mode(&other), 0o644);
    std::fs::remove_file(with_suffix(&path, "-shm")).unwrap();

    // Opening keeps the recorded state.
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let state = State::open(&path).await.unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(state.position("Z").await.unwrap().as_deref(), Some("t1"));
    assert_eq!(state.dirty_assets("Z", "", 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn schema_one_gains_receipt_metadata_and_slot_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    // The files table as schema 1 created it.
    conn.execute_batch(
        "CREATE TABLE files (
            id INTEGER PRIMARY KEY, zone TEXT NOT NULL, asset TEXT NOT NULL,
            rendition TEXT NOT NULL, album TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
            size INTEGER NOT NULL, checksum TEXT NOT NULL, sha256 TEXT,
            state TEXT NOT NULL, wanted INTEGER NOT NULL DEFAULT 1,
            attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT,
            UNIQUE (zone, asset, rendition, album)) STRICT;
         INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state)
         VALUES ('Z', 'A', 'original', '', 'a.jpg', 1, 'c', 'abc', 'done');
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(conn);
    let state = State::open(&path).await.unwrap();
    let row = state.file_at("a.jpg").await.unwrap().unwrap();
    assert_eq!(row.sha256.as_deref(), Some("abc"));
    assert_eq!(row.pending_sha, None);
    assert_eq!(
        state
            .with(|conn| Ok(conn.query_row(
                "SELECT source_sha, meta_dirty FROM files",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            )?))
            .await
            .unwrap(),
        ("abc".to_owned(), 1)
    );
    // Schema 3 rebuilt the table with slots in the key.
    assert_eq!(row.slot, "");
    state
        .with(|conn| {
            conn.execute(
                "INSERT INTO files (zone, asset, rendition, album, slot, path, size, checksum, state)
                 VALUES ('Z', 'A', 'original', '', 'still_original', 'b.jpg', 1, 'c', 'pending')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn schema_three_carried_over_copies_gain_an_unproven_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    // The imported table as schema 3 created it.
    conn.execute_batch(
        "CREATE TABLE imported (path TEXT PRIMARY KEY, zone TEXT NOT NULL,
             master TEXT NOT NULL, rendition TEXT NOT NULL, size INTEGER NOT NULL,
             sha256 TEXT, checksum TEXT NOT NULL) STRICT;
         INSERT INTO imported VALUES ('a.jpg', 'Z', 'M', 'original', 1, 'abc', 'c');
         PRAGMA user_version = 3;",
    )
    .unwrap();
    drop(conn);
    let state = State::open(&path).await.unwrap();
    let copies = state.list_imported().await.unwrap();
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].sha256.as_deref(), Some("abc"));
    assert_eq!(copies[0].source_sha, None);
}

/// #1296: a temporary metadata file kei kept is listed for `status`,
/// but belongs to no photo, so it is not offered to the deleted photos
/// a leftover can be given back to.
#[tokio::test]
async fn a_kept_temporary_file_is_listed_but_never_claimed_by_a_photo() {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("a.sync.db")).await.unwrap();
    state
        .with(|conn| {
            conn.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
                 VALUES ('Z', 'A', 'original', '', '2023/IMG_0001.JPG', 3, 'c', 'done')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let id = state
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap()
        .id;
    let temp = "2023/kei-metadata-7-0.kei-tmp";
    state
        .record_left_temp(id, temp.to_owned(), 9, false)
        .await
        .unwrap();
    assert_eq!(
        state.list_leftovers().await.unwrap(),
        [Leftover {
            path: temp.into(),
            size: 9,
            temporary: true,
        }]
    );
    assert!(state.unclaimed_leftovers().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_schema_four_file_gains_leftovers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    // The imported table as schema 4 created it, and one copy row.
    conn.execute_batch(
        "CREATE TABLE imported (path TEXT PRIMARY KEY, zone TEXT NOT NULL,
             master TEXT NOT NULL, rendition TEXT NOT NULL, size INTEGER NOT NULL,
             sha256 TEXT, checksum TEXT NOT NULL, source_sha TEXT) STRICT;
         INSERT INTO imported VALUES ('kept.jpg', 'Z', 'M1', 'original', 1, 'abc', 'c', NULL);
         INSERT INTO imported VALUES ('gone.jpg', 'Z', 'M2', 'original', 2, 'def', 'c', NULL);
         INSERT INTO imported VALUES ('claimed.jpg', 'Z', 'M3', 'original', 3, 'ghi', 'c', NULL);
         PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(conn);
    let state = State::open(&path).await.unwrap();
    state
        .with(|conn| {
            conn.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
                 VALUES ('Z', 'A', 'original', '', 'claimed.jpg', 3, 'c', 'done')",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(state.list_leftovers().await.unwrap().is_empty());

    // `gone.jpg` is not on disk; `claimed.jpg` belongs to a copy row.
    let kept = state
        .retire_imported(vec![
            ("kept.jpg".into(), true),
            ("gone.jpg".into(), false),
            ("claimed.jpg".into(), true),
        ])
        .await
        .unwrap();
    assert_eq!(kept, 1);
    assert!(!state.has_imported().await.unwrap());
    assert_eq!(
        state.list_leftovers().await.unwrap(),
        [Leftover {
            path: "kept.jpg".into(),
            size: 1,
            temporary: false,
        }]
    );
    drop(state);

    // The list survives a restart and is gone once dismissed.
    let state = State::open(&path).await.unwrap();
    assert_eq!(state.list_leftovers().await.unwrap().len(), 1);
    let version: i64 = state
        .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
        .await
        .unwrap();
    // Schema 5 records whether kei may replace a copy (#1048); a build
    // that ignored it could replace a file the user has not handed over,
    // so earlier builds refuse the file. Schema 6 adds path keys.
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(state.forget_leftovers().await.unwrap(), 1);
    assert!(state.list_leftovers().await.unwrap().is_empty());
}

/// #1048: a state file beta.4 wrote cannot tell a file sync found in
/// place from one kei downloaded or carried over, so every copy it
/// recorded keeps the permission it had, and nothing is held.
#[tokio::test]
async fn a_beta4_state_keeps_every_copy_replaceable_at_schema_five() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(include_str!(
        "../../../tests/data/released-v0300-beta4-sync-schema.sql"
    ))
    .unwrap();
    // A downloaded copy, a file sync found in place (no downloaded
    // bytes recorded), a locally modified copy and a carried-over copy.
    conn.execute_batch(
        "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256,
             state, source_sha)
         VALUES ('Z', 'A1', 'original', '', 'downloaded.jpg', 1, 'c1', 'aa', 'done', 'aa'),
                ('Z', 'A2', 'original', '', 'found.jpg', 2, 'c2', 'bb', 'done', NULL),
                ('Z', 'A3', 'original', '', 'edited.jpg', 3, 'c3', 'cc', 'modified', 'cc');
         INSERT INTO imported VALUES ('old.jpg', 'Z', 'M4', 'original', 4, 'dd', 'c4', NULL);",
    )
    .unwrap();
    drop(conn);

    let state = State::open(&path).await.unwrap();
    for path in ["downloaded.jpg", "found.jpg", "edited.jpg"] {
        let row = state.file_at(path).await.unwrap().unwrap();
        assert!(row.may_replace, "{path}");
    }
    assert_eq!(state.held_copies().await.unwrap(), HeldCopies::default());
    let completeness = state.completeness().await.unwrap();
    assert_eq!((completeness.done, completeness.modified), (2, 1));
    let carried = state.list_imported().await.unwrap();
    assert_eq!(carried.len(), 1);
    assert!(carried[0].may_replace);
    assert!(carried[0].meta_fields.is_none());
    assert!(state.list_leftovers().await.unwrap().is_empty());
    // Through schema 5 to 6: every path has its key.
    for path in ["DOWNLOADED.JPG", "Found.jpg", "edited.JPG", "OLD.jpg"] {
        assert!(
            state.path_key_taken(&paths::path_key(path)).await.unwrap(),
            "{path}"
        );
    }
    assert_eq!(unkeyed(&state).await, 0);
    drop(state);

    // Opening it again changes nothing.
    let state = State::open(&path).await.unwrap();
    let version: i64 = state
        .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(
        state
            .file_at("found.jpg")
            .await
            .unwrap()
            .unwrap()
            .may_replace
    );
}

/// Rows without a path key, in `files` and `imported`.
async fn unkeyed(state: &State) -> i64 {
    state
        .with(|conn| {
            Ok(conn.query_row(
                "SELECT (SELECT COUNT(*) FROM files WHERE path_key = '')
                      + (SELECT COUNT(*) FROM imported WHERE path_key = '')",
                [],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap()
}

/// #1048: a schema 5 file gains a key for every saved path, and two
/// rows whose paths already share one keep both paths.
#[tokio::test]
async fn a_schema_five_state_gains_path_keys_and_keeps_paths_that_share_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(include_str!("../../../tests/data/sync-schema-5.sql"))
        .unwrap();
    // Saved on case-sensitive storage: two paths that differ only by
    // case, and one in each Unicode form.
    conn.execute_batch(
        "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256,
             state, source_sha)
         VALUES ('Z', 'A1', 'original', '', '2023/IMG_0001.JPG', 1, 'c1', 'aa', 'done', 'aa'),
                ('Z', 'A2', 'original', '', '2023/img_0001.jpg', 2, 'c2', 'bb', 'done', 'bb'),
                ('Z', 'A3', 'original', '', '2023/Caf\u{e9}.JPG', 3, 'c3', NULL, 'pending', NULL);
         INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum)
         VALUES ('2022/Cafe\u{301}.JPG', 'Z', 'M4', 'original', 4, 'dd', 'c4');",
    )
    .unwrap();
    drop(conn);

    let state = State::open(&path).await.unwrap();
    for path in [
        "2023/IMG_0001.JPG",
        "2023/img_0001.jpg",
        "2023/Caf\u{e9}.JPG",
    ] {
        assert!(state.file_at(path).await.unwrap().is_some(), "{path}");
    }
    assert_eq!(
        state.list_imported().await.unwrap()[0].path,
        "2022/Cafe\u{301}.JPG"
    );
    assert_eq!(unkeyed(&state).await, 0);
    for taken in [
        "2023/Img_0001.Jpg",
        "2023/Cafe\u{301}.jpg",
        "2022/CAF\u{c9}.JPG",
    ] {
        assert!(
            state.path_key_taken(&paths::path_key(taken)).await.unwrap(),
            "{taken}"
        );
    }
    assert!(
        !state
            .path_key_taken(&paths::path_key("2023/IMG_0002.JPG"))
            .await
            .unwrap()
    );
    let (shared, plan): (i64, String) = state
        .with(|conn| {
            let shared = conn.query_row(
                "SELECT COUNT(*) FROM files WHERE path_key = '2023/img_0001.jpg'",
                [],
                |row| row.get(0),
            )?;
            let plan = conn.query_row(
                "EXPLAIN QUERY PLAN SELECT 1 FROM files WHERE path_key = 'x'",
                [],
                |row| row.get(3),
            )?;
            Ok((shared, plan))
        })
        .await
        .unwrap();
    assert_eq!(shared, 2);
    assert!(plan.contains("files_by_path_key"), "{plan}");
    drop(state);

    // Opening it again changes nothing.
    let state = State::open(&path).await.unwrap();
    let version: i64 = state
        .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(state.file_at("2023/img_0001.jpg").await.unwrap().is_some());
    assert_eq!(unkeyed(&state).await, 0);
}

/// #1048: a schema 6 file gains an empty temporary-file receipt on every
/// copy, keeps its rows as they were, and opens again unchanged.
#[tokio::test]
async fn a_schema_six_state_gains_temporary_file_receipts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(include_str!("../../../tests/data/sync-schema-6.sql"))
        .unwrap();
    // A saved copy with a metadata receipt, as schema 6 recorded one.
    conn.execute_batch(
        "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256,
             state, pending_sha, pending_fields, source_sha, meta_dirty, path_key)
         VALUES ('Z', 'A1', 'original', '', '2023/IMG_0001.JPG', 1, 'c1', 'aa', 'done',
             'bb', '{}', 'aa', 1, '2023/img_0001.jpg');",
    )
    .unwrap();
    drop(conn);

    let state = State::open(&path).await.unwrap();
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    assert_eq!(row.state, FileState::Done);
    assert_eq!(row.sha256.as_deref(), Some("aa"));
    assert_eq!(row.pending_sha.as_deref(), Some("bb"));
    assert_eq!(row.meta_temp, None);
    state
        .set_meta_temp(row.id, Some("{\"path\":\"x\"}".into()))
        .await
        .unwrap();
    drop(state);

    let state = State::open(&path).await.unwrap();
    let version: i64 = state
        .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
        .await
        .unwrap();
    assert_eq!(version, 7);
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    assert_eq!(row.meta_temp.as_deref(), Some("{\"path\":\"x\"}"));
    assert_eq!(row.pending_sha.as_deref(), Some("bb"));
}

/// #1048: keys stored by another version of the key function are all
/// computed again when the state is opened.
#[tokio::test]
async fn path_keys_are_computed_again_when_the_key_function_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let state = State::open(&path).await.unwrap();
    // Keys an earlier version stored: lower case only, so final sigma
    // stayed apart from sigma.
    state
        .with(|conn| {
            conn.execute_batch(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum,
                     state, path_key)
                 VALUES ('Z', 'A1', 'original', '', '\u{3a3}\u{39f}\u{3a3}.JPG', 1, 'c',
                     'pending', '\u{3c3}\u{3bf}\u{3c2}.jpg');
                 INSERT INTO imported (path, zone, master, rendition, size, checksum, path_key)
                 VALUES ('\u{3a3}\u{39f}\u{3a3}2.JPG', 'Z', 'M2', 'original', 2, 'c',
                     'stale');
                 UPDATE kv SET value = '1' WHERE key = 'path_key_version';",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    drop(state);

    let state = State::open(&path).await.unwrap();
    for taken in ["\u{3c3}\u{3bf}\u{3c2}.jpg", "\u{3c3}\u{3bf}\u{3c2}2.jpg"] {
        assert!(
            state.path_key_taken(&paths::path_key(taken)).await.unwrap(),
            "{taken}"
        );
    }
    let version: String = state
        .with(|conn| {
            Ok(conn.query_row(
                "SELECT value FROM kv WHERE key = 'path_key_version'",
                [],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(version, paths::PATH_KEY_VERSION.to_string());
}

/// #1048: `kei import-existing` hands over only the selected libraries'
/// copies that are still wanted and not locally modified.
#[tokio::test]
async fn import_existing_hands_over_only_selected_wanted_unmodified_copies() {
    let state = State::open_in_memory().unwrap();
    let found = |path: &str| WantedFile {
        rendition: "original".into(),
        album: String::new(),
        slot: String::new(),
        row: None,
        path: path.into(),
        size: 1,
        checksum: "c".into(),
        adopt: true,
        missing: false,
        imported: None,
        kept: false,
    };
    for (zone, asset, path) in [
        ("Z", "A1", "saved.jpg"),
        ("Z", "A2", "edited.jpg"),
        ("Z", "A3", "departed.jpg"),
        ("Y", "A4", "other.jpg"),
    ] {
        state
            .apply_plan(zone, asset, vec![found(path)])
            .await
            .unwrap();
        let row = state.file_at(path).await.unwrap().unwrap();
        state.mark_adopted(row.id, "aa", false).await.unwrap();
    }
    let id = |path: &'static str| {
        let state = state.clone();
        async move { state.file_at(path).await.unwrap().unwrap().id }
    };
    state.mark_modified(id("edited.jpg").await).await.unwrap();
    state.apply_plan("Z", "A3", Vec::new()).await.unwrap();
    state
        .hold(id("saved.jpg").await, Hold::NotWritten)
        .await
        .unwrap();

    let granted = state.grant_replacement(vec!["Z".into()]).await.unwrap();
    assert_eq!(
        granted,
        Granted {
            copies: 1,
            released: 1
        }
    );
    let saved = state.file_at("saved.jpg").await.unwrap().unwrap();
    assert!(saved.may_replace);
    assert_eq!(saved.state, FileState::Pending);
    for path in ["edited.jpg", "departed.jpg", "other.jpg"] {
        assert!(
            !state.file_at(path).await.unwrap().unwrap().may_replace,
            "{path}"
        );
    }
}

#[tokio::test]
async fn contract_position_commits_with_observations() {
    let state = State::open_in_memory().unwrap();
    assert_eq!(state.position("Z").await.unwrap(), None);
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
        .await
        .unwrap();
    assert_eq!(state.position("Z").await.unwrap().as_deref(), Some("t1"));
    let dirty = state.dirty_assets("Z", "", 10).await.unwrap();
    assert_eq!(dirty.len(), 1);
    assert_eq!(dirty[0].master_body, None);
    state.reset_position("Z").await.unwrap();
    assert_eq!(state.position("Z").await.unwrap(), None);
    assert_eq!(state.dirty_assets("Z", "", 10).await.unwrap().len(), 1);

    // A page whose position or whose record cannot be written saves neither.
    let state = State::open_in_memory().unwrap();
    for table in ["zones", "assets"] {
        let trigger = format!(
            "CREATE TRIGGER refuse BEFORE INSERT ON {table}
             BEGIN SELECT RAISE(ABORT, 'refused by the test'); END;"
        );
        state
            .with(move |conn| Ok(conn.execute_batch(&trigger)?))
            .await
            .unwrap();
        let error = state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("refused by the test"),
            "{table}: {error:#}"
        );
        assert_eq!(state.position("Z").await.unwrap(), None, "{table}");
        assert!(
            state.dirty_assets("Z", "", 10).await.unwrap().is_empty(),
            "{table}"
        );
        state
            .with(|conn| Ok(conn.execute_batch("DROP TRIGGER refuse")?))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_photo_that_changes_whether_it_is_saved_marks_the_records_it_stands_for() {
    let state = State::open_in_memory().unwrap();
    let record = |name: &str, fields: serde_json::Value| Observation::Asset {
        name: name.into(),
        master: Some(format!("M-{name}")),
        body: serde_json::json!({ "fields": fields }).to_string(),
        deleted: false,
        hidden: false,
        sparse: None,
    };
    let frame = |flags: i64| serde_json::json!({"burstId": {"value": "B1"}, "burstFlags": {"value": flags}});
    state
        .commit_page(
            "Z",
            vec![
                record("KEY", frame(16)),
                record("FRAME", frame(2)),
                record("KEPT", frame(8)),
                record("UNPICKED", frame(2)),
                record(
                    "COPY",
                    serde_json::json!({"remappedRef": {"value": {"recordName": "KEY"}}}),
                ),
                record(
                    "ELSEWHERE",
                    serde_json::json!({"remappedRef": {"value": {
                    "recordName": "KEY", "zoneID": {"zoneName": "OTHER"}}}}),
                ),
            ],
            "t1".into(),
            true,
        )
        .await
        .unwrap();
    let wanted = |path: &str| WantedFile {
        rendition: "original".into(),
        album: String::new(),
        slot: String::new(),
        row: None,
        path: path.into(),
        size: 3,
        checksum: "c1".into(),
        adopt: false,
        missing: false,
        imported: None,
        kept: false,
    };
    let plan = |name: &str, files: Vec<WantedFile>| (name.to_owned(), files, false);
    let dirty = |state: State| async move {
        let names: Vec<String> = state
            .dirty_assets("Z", "", 10)
            .await
            .unwrap()
            .into_iter()
            .map(|asset| asset.name)
            .collect();
        (state, names)
    };
    let key_again = |state: &State| {
        let state = state.clone();
        async move {
            let rows = state.files_for_asset("Z", "KEY").await.unwrap();
            let key = rows.into_iter().find(|row| row.path == "key.jpg").unwrap();
            let mut again = wanted("key.jpg");
            again.row = Some(key.id);
            again
        }
    };
    // KEY, KEPT and UNPICKED saved; FRAME, COPY and ELSEWHERE left out.
    state
        .apply_plans(
            "Z",
            vec![
                plan("KEY", vec![wanted("key.jpg")]),
                plan("KEPT", vec![wanted("kept.jpg")]),
                plan("UNPICKED", vec![wanted("unpicked.jpg")]),
                plan("FRAME", Vec::new()),
                plan("COPY", Vec::new()),
                plan("ELSEWHERE", Vec::new()),
            ],
            true,
            Vec::new(),
        )
        .await
        .unwrap();
    let (state, names) = dirty(state).await;
    assert!(names.is_empty(), "{names:?}");

    // KEY stays saved but drops out of the library view, so it can no
    // longer stand in: the records left out because of it are marked.
    let again = key_again(&state).await;
    state
        .apply_plans("Z", vec![plan("KEY", vec![again])], false, Vec::new())
        .await
        .unwrap();
    let (state, names) = dirty(state).await;
    assert_eq!(names, ["COPY", "FRAME"]);
    state
        .apply_plans(
            "Z",
            vec![plan("COPY", Vec::new()), plan("FRAME", Vec::new())],
            false,
            Vec::new(),
        )
        .await
        .unwrap();

    // KEY is deleted in iCloud and stops being saved, though its plan
    // keeps a copy on record: in the plan's own transaction, its
    // left-out frame and the copy merged into it are marked. A frame
    // with a wanted copy and a copy merged into another library's
    // record of the same name are not.
    let mut kept = wanted("Trip/kept.jpg");
    kept.album = "AL".into();
    kept.kept = true;
    state
        .apply_plans("Z", vec![plan("KEY", vec![kept])], true, Vec::new())
        .await
        .unwrap();
    let (state, names) = dirty(state).await;
    assert_eq!(names, ["COPY", "FRAME"]);
    state
        .apply_plans(
            "Z",
            vec![plan("COPY", Vec::new()), plan("FRAME", Vec::new())],
            false,
            Vec::new(),
        )
        .await
        .unwrap();

    // KEY is saved again and can stand in: the saved frame nobody kept
    // is marked, as it may now be left out. The kept frame is not.
    let again = key_again(&state).await;
    state
        .apply_plans("Z", vec![plan("KEY", vec![again])], true, Vec::new())
        .await
        .unwrap();
    let (_state, names) = dirty(state).await;
    assert_eq!(names, ["UNPICKED"]);
}

#[tokio::test]
async fn plans_keep_paths_and_replace_only_through_pending() {
    let state = State::open_in_memory().unwrap();
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
        .await
        .unwrap();
    let wanted = |checksum: &str, path: &str, row: Option<i64>| WantedFile {
        rendition: "original".into(),
        album: String::new(),
        slot: String::new(),
        row,
        path: path.into(),
        size: 3,
        checksum: checksum.into(),
        adopt: false,
        missing: false,
        imported: None,
        kept: false,
    };
    state
        .apply_plan("Z", "A1", vec![wanted("c1", "a.jpg", None)])
        .await
        .unwrap();
    let row = state.work("Z", 0, 10).await.unwrap().remove(0);
    state.mark_done(row.id, "h1").await.unwrap();
    assert!(state.work("Z", 0, 10).await.unwrap().is_empty());

    // A new version keeps the original path and the recorded hash.
    state
        .apply_plan("Z", "A1", vec![wanted("c2", "renamed.jpg", Some(row.id))])
        .await
        .unwrap();
    let row = state.work("Z", 0, 10).await.unwrap().remove(0);
    assert_eq!(row.path, "a.jpg");
    assert_eq!(row.checksum, "c2");
    assert_eq!(row.sha256.as_deref(), Some("h1"));
    assert_eq!(row.state, FileState::Pending);

    // A copy no longer wanted leaves the queue but keeps its row.
    state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
    assert!(state.work("Z", 0, 10).await.unwrap().is_empty());
    assert_eq!(state.files_for_asset("Z", "A1").await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_saved_copy_that_comes_back_without_its_file_is_owed_again() {
    let state = State::open_in_memory().unwrap();
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
        .await
        .unwrap();
    let wanted = |row: Option<i64>, missing: bool| WantedFile {
        rendition: "original".into(),
        album: String::new(),
        slot: String::new(),
        row,
        path: "a.jpg".into(),
        size: 3,
        checksum: "c1".into(),
        adopt: false,
        missing,
        imported: None,
        kept: false,
    };
    state
        .apply_plan("Z", "A1", vec![wanted(None, false)])
        .await
        .unwrap();
    let id = state.work("Z", 0, 10).await.unwrap()[0].id;
    state.mark_done(id, "h1").await.unwrap();

    // Back with its file in place: still saved, nothing owed.
    state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
    let row = state.files_for_asset("Z", "A1").await.unwrap().remove(0);
    assert!(!row.wanted);
    state
        .apply_plan("Z", "A1", vec![wanted(Some(id), false)])
        .await
        .unwrap();
    assert!(state.work("Z", 0, 10).await.unwrap().is_empty());
    let row = state.files_for_asset("Z", "A1").await.unwrap().remove(0);
    assert!(row.wanted);
    assert_eq!(row.state, FileState::Done);

    // Back without it: owed again on the same row, keeping the
    // recorded hash so only kei's own bytes are ever replaced.
    state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
    state
        .apply_plan("Z", "A1", vec![wanted(Some(id), true)])
        .await
        .unwrap();
    let row = state.work("Z", 0, 10).await.unwrap().remove(0);
    assert_eq!(row.id, id);
    assert_eq!(row.path, "a.jpg");
    assert_eq!(row.state, FileState::Pending);
    assert_eq!(row.sha256.as_deref(), Some("h1"));
    assert_eq!(row.attempts, 0);
    assert_eq!(state.owed("Z").await.unwrap(), 1);
}

#[test]
fn failed_copies_retry_every_cycle_at_first_then_up_to_daily() {
    assert_eq!(
        (1..=10).map(retry_delay).collect::<Vec<_>>(),
        [0, 0, 0, 3600, 7200, 14_400, 28_800, 57_600, 86_400, 86_400]
    );
}

#[tokio::test]
async fn a_failed_copy_waits_for_its_retry_time_and_a_new_version_clears_it() {
    let state = State::open_in_memory().unwrap();
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
        .await
        .unwrap();
    let wanted = |checksum: &str, row: Option<i64>| WantedFile {
        rendition: "original".into(),
        album: String::new(),
        slot: String::new(),
        row,
        path: "a.jpg".into(),
        size: 3,
        checksum: checksum.into(),
        adopt: false,
        missing: false,
        imported: None,
        kept: false,
    };
    state
        .apply_plan("Z", "A1", vec![wanted("c1", None)])
        .await
        .unwrap();
    let id = state.work("Z", 0, 10).await.unwrap()[0].id;
    for _ in 0..3 {
        state.mark_failed(id, "refused").await.unwrap();
        assert_eq!(state.work("Z", 0, 10).await.unwrap().len(), 1);
    }
    state.mark_failed(id, "refused").await.unwrap();
    assert!(state.work("Z", 0, 10).await.unwrap().is_empty());
    assert_eq!(state.owed("Z").await.unwrap(), 1, "it is still owed");

    // iCloud serves a new version: try it right away.
    state
        .apply_plan("Z", "A1", vec![wanted("c2", Some(id))])
        .await
        .unwrap();
    let row = state.work("Z", 0, 10).await.unwrap().remove(0);
    assert_eq!(row.attempts, 0);
}

#[tokio::test]
async fn memberships_and_masters_mark_assets_for_planning() {
    let state = State::open_in_memory().unwrap();
    state
        .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
        .await
        .unwrap();
    state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
    assert!(state.dirty_assets("Z", "", 10).await.unwrap().is_empty());
    state
        .commit_page(
            "Z",
            vec![
                Observation::Album {
                    name: "AL".into(),
                    parent: None,
                    title: Some("Trip".into()),
                    is_folder: false,
                    deleted: false,
                },
                Observation::Membership {
                    relation: "A1-IN-AL".into(),
                    album: "AL".into(),
                    asset: "A1".into(),
                    present: true,
                },
            ],
            "t2".into(),
            true,
        )
        .await
        .unwrap();
    let dirty = state.dirty_assets("Z", "", 10).await.unwrap();
    assert_eq!(dirty[0].albums, vec![("Z".to_owned(), "AL".to_owned())]);
    state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
    state
        .commit_page(
            "Z",
            vec![Observation::Master {
                name: "M1".into(),
                body: "{}".into(),
            }],
            "t3".into(),
            true,
        )
        .await
        .unwrap();
    let dirty = state.dirty_assets("Z", "", 10).await.unwrap();
    assert_eq!(dirty[0].master_body.as_deref(), Some("{}"));
}

/// A record skipped in a library counts only while that library is
/// selected, is cleared once it is read, and a listing from the start
/// counts the library's skipped records afresh.
#[tokio::test]
async fn skipped_records_count_for_the_selected_libraries_until_read() {
    let dir = tempfile::tempdir().unwrap();
    let state = State::open(&dir.path().join("a.sync.db")).await.unwrap();
    let page = |skipped: &[&str], read: &[&str], from_start| PageRecords {
        skipped: skipped.iter().map(|name| (*name).to_owned()).collect(),
        read: read.iter().map(|name| (*name).to_owned()).collect(),
        from_start,
    };
    let zones = |names: &[&str]| {
        names
            .iter()
            .map(|name| (*name).to_owned())
            .collect::<Vec<_>>()
    };
    state
        .commit_listing_page(
            "A",
            vec![],
            "t1".into(),
            true,
            page(&["R1", "R2"], &[], true),
        )
        .await
        .unwrap();
    state
        .commit_listing_page("AB", vec![], "t1".into(), true, page(&["R1"], &[], true))
        .await
        .unwrap();
    assert_eq!(state.skipped_records(&zones(&["A"])).await.unwrap(), 2);
    assert_eq!(state.skipped_records(&zones(&["B"])).await.unwrap(), 0);
    assert_eq!(
        state.skipped_records(&zones(&["A", "AB"])).await.unwrap(),
        3
    );

    state
        .commit_listing_page("A", vec![], "t2".into(), true, page(&[], &["R1"], false))
        .await
        .unwrap();
    assert_eq!(state.skipped_records(&zones(&["A"])).await.unwrap(), 1);
    state
        .commit_listing_page("A", vec![], "t3".into(), true, page(&[], &[], true))
        .await
        .unwrap();
    assert_eq!(state.skipped_records(&zones(&["A"])).await.unwrap(), 0);
    assert_eq!(state.skipped_records(&zones(&["AB"])).await.unwrap(), 1);
}
