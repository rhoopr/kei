//! Upgrades that read a previous release's state file.

use super::*;

/// An owned previous-engine database recording `copies` as downloaded:
/// `(master, absolute path, size, sha256, iCloud checksum)`.
async fn legacy_state(
    path: &Path,
    owner: &AccountOwner,
    copies: &[(&str, PathBuf, u64, String, String)],
) {
    crate::test_helpers::legacy_state_db(path, owner);
    let conn = rusqlite::Connection::open(path).unwrap();
    for (master, local, size, sha256, checksum) in copies {
        conn.execute(
            "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
                 media_type, status, local_path, last_seen_at, local_checksum)
             VALUES ('PrimarySync', ?1, 'original', ?2, 'x.jpg', 0, ?3, 'photo', 'downloaded', ?4, 0, ?5)",
            rusqlite::params![master, checksum, *size as i64, local.to_string_lossy(), sha256],
        )
        .unwrap();
    }
}

#[tokio::test]
async fn contract_upgrade_cleanup_requires_validated_state_reuses_copies_then_removes_old_state() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    let (c1, c2) = (checksum_of(&m1), checksum_of(&m2));
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(m2);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL"));

    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::create_dir_all(photos.join("Trip")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    // The previous engine named this copy differently, in the same folder.
    std::fs::write(photos.join("Trip/IMG_0002-old.JPG"), jpeg("two")).unwrap();

    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    let size = jpeg("one").len() as u64;
    legacy_state(
        &legacy,
        &owner,
        &[
            (
                "M1",
                photos.join("2023/IMG_0001.JPG"),
                size,
                sha256_hex(&jpeg("one")),
                c1,
            ),
            (
                "M2",
                photos.join("Trip/IMG_0002-old.JPG"),
                size,
                sha256_hex(&jpeg("two")),
                c2,
            ),
            (
                "M9",
                photos.join("2023/GONE.JPG"),
                size,
                sha256_hex(b"gone"),
                "AQID".into(),
            ),
        ],
    )
    .await;
    let ours = h.root.path().join(".kei-schema-backup-ours");
    let theirs = h.root.path().join(".kei-schema-backup-theirs");
    for (bundle, database) in [
        (&ours, legacy.clone()),
        (&theirs, h.root.path().join("other.db")),
    ] {
        std::fs::create_dir_all(bundle).unwrap();
        std::fs::write(bundle.join("state.db"), b"snapshot").unwrap();
        std::fs::write(
            bundle.join("manifest.json"),
            json!({"database_path_display": std::path::absolute(&database).unwrap().display().to_string()})
                .to_string(),
        )
        .unwrap();
    }
    let legacy_before = std::fs::read(&legacy).unwrap();

    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.recorded, 3);
    assert_eq!(import.imported, 3);
    assert_eq!(import.changed_on_disk, 1);
    assert_eq!(std::fs::read(&legacy).unwrap(), legacy_before);
    // The upgraded state is private, like the state file it came from.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(
        upgrade::prepare(&legacy, &target, &owner, &photos)
            .await
            .unwrap()
            .is_none()
    );

    let state = State::open(&target).await.unwrap();
    let report = run_cycle(
        &state,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.completeness.done, 2);
    assert_eq!(
        sorted_files(&photos),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002-old.JPG"]
    );

    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert!(finished.freed >= legacy_before.len() as u64);
    // The copy whose file is gone is not reported as left over.
    assert_eq!(finished.leftovers, 0);
    assert!(state.list_leftovers().await.unwrap().is_empty());
    assert!(!legacy.exists());
    assert!(!ours.exists());
    assert!(theirs.join("state.db").exists());
    assert!(
        upgrade::finish(&state, &photos, &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn an_upgrade_skips_rows_it_cannot_read_and_keeps_the_rest() {
    let root = crate::test_helpers::state_dir();
    let photos = root.path().join("photos");
    std::fs::create_dir_all(&photos).unwrap();
    std::fs::write(photos.join("GOOD.JPG"), jpeg("good")).unwrap();
    let owner = account("upgrade@example.invalid");
    let legacy = root.path().join("account.db");
    legacy_state(
        &legacy,
        &owner,
        &[(
            "M1",
            photos.join("GOOD.JPG"),
            jpeg("good").len() as u64,
            sha256_hex(&jpeg("good")),
            "AQID".into(),
        )],
    )
    .await;
    // Values the old schema's column types allowed but this reader cannot
    // use: a size with a fraction, and a negative size.
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    for (master, size) in [("M2", "3.5"), ("M3", "-1")] {
        conn.execute(
            &format!(
                "INSERT INTO assets (library, id, version_size, checksum, filename, created_at,
                     size_bytes, media_type, status, local_path, last_seen_at)
                 VALUES ('PrimarySync', ?1, 'original', 'AQID', 'x.jpg', 0.5, {size}, 'photo',
                     'downloaded', ?2, 0)"
            ),
            rusqlite::params![
                master,
                photos.join(format!("{master}.JPG")).to_string_lossy()
            ],
        )
        .unwrap();
    }
    drop(conn);

    let import = upgrade::prepare(&legacy, &State::path_for(&legacy), &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.recorded, 3);
    assert_eq!(import.unreadable, 2);
    assert_eq!(import.imported, 1);
}

#[tokio::test]
async fn a_path_the_old_state_gave_two_photos_goes_to_the_one_whose_bytes_it_holds() {
    let h = Harness::new().await;
    // Two photos with the same name and size; the file on disk is B's.
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    let (c1, c2) = (checksum_of(&m1), checksum_of(&m2));
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(m2);
    h.push(asset("A2", "M2"));
    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), &b).unwrap();

    // A stale record says the file is A's; another says it is B's.
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    let shared = photos.join("2023/IMG_0001.JPG");
    legacy_state(
        &legacy,
        &owner,
        &[
            ("M1", shared.clone(), a.len() as u64, sha256_hex(&a), c1),
            ("M2", shared, b.len() as u64, sha256_hex(&b), c2),
        ],
    )
    .await;
    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((import.imported, import.ambiguous), (1, 1));

    let state = State::open(&target).await.unwrap();
    let run = async || {
        run_cycle(
            &state,
            &h.libraries(),
            &h.config(),
            &reqwest::Client::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap()
    };
    let report = run().await;
    assert!(report.complete(), "{report:?}");
    // B keeps its file; A is downloaded beside it instead of being
    // credited with B's bytes.
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b);
    let files = sorted_files(&photos);
    assert_eq!(files.len(), 2, "{files:?}");
    let other = files.iter().find(|f| *f != "2023/IMG_0001.JPG").unwrap();
    assert_eq!(h.file(other).unwrap(), a);

    let quiet = run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&photos).len(), 2);
}

#[tokio::test]
async fn an_upgrade_keeps_a_previous_primary_layout_and_follows_later_reverts() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    let (original, edit) = (jpeg("original"), jpeg("the edit"));
    let m1 = h.master("M1", "IMG_0001.JPG", &original).await;
    let original_checksum = checksum_of(&m1);
    h.push(m1);
    let edited = edited_asset(&h, "A1", "M1", &edit).await;
    let edit_checksum = edited["fields"]["resJPEGFullRes"]["value"]["fileChecksum"]
        .as_str()
        .unwrap()
        .to_owned();
    h.push(edited);

    // The previous engine's layout: the edit at the plain name.
    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), &edit).unwrap();
    std::fs::write(photos.join("2023/IMG_0001_original.JPG"), &original).unwrap();
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    legacy_state(
        &legacy,
        &owner,
        &[(
            "M1",
            photos.join("2023/IMG_0001_original.JPG"),
            original.len() as u64,
            sha256_hex(&original),
            original_checksum,
        )],
    )
    .await;
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute(
        "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
             media_type, status, local_path, last_seen_at, local_checksum)
         VALUES ('PrimarySync', 'M1', 'adjusted', ?1, 'IMG_0001.JPG', 0, ?2, 'photo', 'downloaded', ?3, 0, ?4)",
        rusqlite::params![
            edit_checksum,
            edit.len() as i64,
            photos.join("2023/IMG_0001.JPG").to_string_lossy(),
            sha256_hex(&edit)
        ],
    )
    .unwrap();
    drop(conn);
    let target = State::path_for(&legacy);
    upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();

    let state = State::open(&target).await.unwrap();
    let run = async || {
        run_cycle(
            &state,
            &h.libraries(),
            &h.config(),
            &reqwest::Client::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap()
    };
    let report = run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.completeness.done, 2);
    assert_eq!(
        sorted_files(&photos),
        ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"]
    );

    // A revert after the upgrade puts the original at the plain name.
    h.push(asset("A1", "M1"));
    let report = run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), original);
    assert_eq!(h.file("2023/IMG_0001_original.JPG").unwrap(), original);
    let quiet = run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&photos).len(), 2);
}

#[tokio::test]
async fn only_bytes_kei_downloaded_count_as_original_after_an_upgrade() {
    let h = Harness::new().await;
    let photos = h.photos();
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    let mut legacy_rows = Vec::new();
    for (master, name) in [
        ("M1", "ONE"),
        ("M2", "TWO"),
        ("M3", "THREE"),
        ("M4", "FOUR"),
    ] {
        let bytes = jpeg(name);
        let record = h.master(master, &format!("{name}.JPG"), &bytes).await;
        let checksum = checksum_of(&record);
        h.push(record);
        h.push(asset(&format!("A-{master}"), master));
        std::fs::write(photos.join(format!("2023/{name}.JPG")), &bytes).unwrap();
        if master != "M4" {
            legacy_rows.push((
                master,
                photos.join(format!("2023/{name}.JPG")),
                bytes.len() as u64,
                sha256_hex(&bytes),
                checksum,
            ));
        }
    }
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    legacy_state(&legacy, &owner, &legacy_rows).await;
    // M1: the previous state proved it downloaded these bytes. M3: what it
    // downloaded differs from what is on disk now. M2 has no proof at all.
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    for (master, name, source) in [
        ("M1", "ONE", sha256_hex(&jpeg("ONE"))),
        (
            "M3",
            "THREE",
            sha256_hex(b"downloaded before a metadata write"),
        ),
    ] {
        conn.execute(
            "INSERT INTO asset_metadata_paths (library, id, version_size, local_path,
                 provider_checksum, local_checksum, source_checksum)
             SELECT library, id, version_size, local_path, checksum, local_checksum, ?2
             FROM assets WHERE id = ?1",
            rusqlite::params![master, source],
        )
        .unwrap();
        let _ = name;
    }
    drop(conn);
    let target = State::path_for(&legacy);
    upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    let state = State::open(&target).await.unwrap();
    let report = run_cycle(
        &state,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.adopted, 1, "M4 had no record");
    drop(state);

    let db = rusqlite::Connection::open(&target).unwrap();
    let source = |path: &str| -> Option<String> {
        db.query_row(
            "SELECT source_sha FROM files WHERE path = ?1",
            [path],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(source("2023/ONE.JPG"), Some(sha256_hex(&jpeg("ONE"))));
    assert_eq!(source("2023/TWO.JPG"), None);
    assert_eq!(source("2023/THREE.JPG"), None);
    assert_eq!(
        source("2023/FOUR.JPG"),
        None,
        "an adopted file was not downloaded by kei"
    );
}

/// Zone, asset, master, rendition, path, size, SHA-256 and iCloud checksum.
type SavedCopy = (String, String, String, String, String, i64, String, String);

/// Record every copy in `state` the way v0.30.0-beta.3 did: `assets` and
/// `asset_metadata_paths` keyed by the asset record name, and a verified
/// `provider_active_destinations` row naming both the asset and its master,
/// with the path stored as JSON.
fn record_as_beta3(state: &Path, legacy: &Path, directory: &Path) -> usize {
    let new = rusqlite::Connection::open(state).unwrap();
    let mut stmt = new
        .prepare(
            "SELECT f.zone, f.asset, a.master, f.rendition, f.path, f.size, f.sha256, f.checksum
             FROM files f JOIN assets a ON a.zone = f.zone AND a.name = f.asset
             WHERE f.state = 'done'",
        )
        .unwrap();
    let copies: Vec<SavedCopy> = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let old = rusqlite::Connection::open(legacy).unwrap();
    // The generation and decision rows a destination references hold
    // nothing the upgrade reads.
    old.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    for (zone, asset, master, rendition, path, size, sha256, checksum) in &copies {
        let absolute = directory.join(path).to_string_lossy().into_owned();
        old.execute(
            "INSERT OR IGNORE INTO assets (library, id, version_size, checksum, filename, created_at,
                 size_bytes, media_type, status, local_path, last_seen_at, local_checksum,
                 download_checksum)
             VALUES (?1, ?2, ?3, ?4, 'x', 0, ?5, 'photo', 'downloaded', ?6, 0, ?7, ?7)",
            rusqlite::params![zone, asset, rendition, checksum, size, absolute, sha256],
        )
        .unwrap();
        old.execute(
            "INSERT INTO asset_metadata_paths (library, id, version_size, local_path,
                 provider_checksum, local_checksum, download_checksum, source_checksum)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?6)",
            rusqlite::params![zone, asset, rendition, absolute, checksum, sha256],
        )
        .unwrap();
        old.execute(
            "INSERT INTO provider_active_destinations (generation, pass_key, child, library,
                 asset_id, master, version_size, path, compat_path, checksum, size_bytes,
                 created_at, metadata_hash, admitted, verified_media, verified_metadata,
                 local_checksum, source_checksum, current_publication)
             VALUES ('g1', 'p1', ?2, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, 'h', 1, 1, 1, ?9, ?9, 1)",
            rusqlite::params![
                zone,
                asset,
                master,
                rendition,
                json!({"encoding": "utf8", "path": absolute}).to_string(),
                absolute,
                checksum,
                size,
                sha256
            ],
        )
        .unwrap();
    }
    copies.len()
}

#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_the_released_beta_recorded() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    live_photo_named(&h, "M3", "A3", "IMG_0003.JPG").await;
    let m4 = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(m4);
    h.push(edited_asset(&h, "A4", "M4", &jpeg("four edited")).await);
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    let photos = h.photos();
    let before = snapshot(&photos);
    assert_eq!(before.len(), 6, "{:?}", before.keys());

    // Replace the new state with what the released beta recorded for the
    // same files.
    let target = h.root.path().join("state.sync.db");
    let legacy = h.root.path().join("state.db");
    let owner = account("upgrade@example.invalid");
    crate::test_helpers::beta3_state_db(&legacy, &owner);
    let recorded = record_as_beta3(&target, &legacy, &photos);
    assert_eq!(recorded, 6);
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", target.display()));
    }

    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.recorded, 3 * recorded as u64);
    assert_eq!(import.imported, recorded as u64);
    assert_eq!(import.duplicates, 2 * recorded as u64);
    assert_eq!(
        (import.unreadable, import.ambiguous, import.changed_on_disk),
        (0, 0, 0)
    );

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.adopted, 0);
    assert_eq!(report.completeness.done, recorded as u64);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    let state = h.state().await;
    assert!(state.list_imported().await.unwrap().is_empty());
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    assert!(!legacy.exists());
    drop(state);
    let db = rusqlite::Connection::open(&target).unwrap();
    // Each table proved the bytes kei downloaded.
    let unproven: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM files WHERE source_sha IS NULL OR source_sha != sha256",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unproven, 0);
}

#[test]
fn a_destination_path_decodes_from_the_released_beta_encoding() {
    use super::upgrade::destination_path;
    assert_eq!(
        destination_path(r#"{"encoding":"utf8","path":"/photos/a \"b\".jpg"}"#).as_deref(),
        Some("/photos/a \"b\".jpg")
    );
    assert_eq!(
        destination_path(r#"{"encoding":"unix_bytes","path":[47,97]}"#).as_deref(),
        Some("/a")
    );
    assert_eq!(
        destination_path(r#"{"encoding":"unix_bytes","path":[255]}"#),
        None
    );
    assert_eq!(
        destination_path(r#"{"encoding":"windows_units","path":[67,58]}"#).as_deref(),
        Some("C:")
    );
    assert_eq!(
        destination_path("/photos/plain.jpg").as_deref(),
        Some("/photos/plain.jpg")
    );
    assert_eq!(destination_path("{not json"), None);
}

#[tokio::test]
async fn an_upgrade_refuses_another_accounts_state() {
    let root = crate::test_helpers::state_dir();
    let legacy = root.path().join("account.db");
    legacy_state(&legacy, &account("a@example.invalid"), &[]).await;
    let before = std::fs::read(&legacy).unwrap();
    let target = State::path_for(&legacy);
    let error = upgrade::prepare(&legacy, &target, &account("b@example.invalid"), root.path())
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("belongs to a different Apple ID"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
    assert!(!target.exists());
}

#[tokio::test]
async fn an_upgrade_reads_the_released_v0240_schema_after_ownership_is_bound() {
    let root = crate::test_helpers::state_dir();
    let media = root.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let legacy = root.path().join("account.db");
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.execute_batch(include_str!(
        "../../../tests/data/released-v0240-schema.sql"
    ))
    .unwrap();
    // `kei migrate-state` binds this header to a released, unowned file.
    let owner = account("released@example.invalid");
    conn.execute_batch(
        "CREATE TABLE account_owner (singleton INTEGER PRIMARY KEY CHECK(singleton=1),
             version INTEGER NOT NULL, account_key TEXT NOT NULL, provider_key TEXT NOT NULL);",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO account_owner VALUES (1, 1, ?1, ?2)",
        rusqlite::params![owner.key(), owner.provider_key().unwrap()],
    )
    .unwrap();
    for (id, name, bytes) in [
        ("same", "original.jpg", b"original".as_slice()),
        ("other", "other.jpg", b"other bytes"),
    ] {
        let path = media.join(name);
        std::fs::write(&path, bytes).unwrap();
        conn.execute(
            "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
                 media_type, status, local_path, last_seen_at, local_checksum)
             VALUES ('PrimarySync', ?1, 'original', 'AQID', ?2, 0, ?3, 'photo', 'downloaded', ?4, 0, ?5)",
            rusqlite::params![id, name, bytes.len() as i64, path.to_string_lossy(), sha256_hex(bytes)],
        )
        .unwrap();
    }
    drop(conn);

    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &media)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (import.recorded, import.imported, import.changed_on_disk),
        (2, 2, 0)
    );
    let state = State::open(&target).await.unwrap();
    let copies = state.list_imported().await.unwrap();
    assert_eq!(
        copies
            .iter()
            .map(|copy| copy.path.as_str())
            .collect::<Vec<_>>(),
        ["original.jpg", "other.jpg"]
    );
    assert_eq!(
        copies[0].sha256.as_deref(),
        Some(sha256_hex(b"original").as_str())
    );

    // Another download directory leaves the recorded copies outside it.
    let elsewhere = root.path().join("new-destination");
    let other_target = root.path().join("other.sync.db");
    let import = upgrade::prepare(&legacy, &other_target, &owner, &elsewhere)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((import.imported, import.outside), (0, 2));
}

/// Record `media/IMG_0001.JPG` (`b"one"`) as downloaded in `conn`.
fn record_legacy_copy(conn: &rusqlite::Connection, media: &Path) {
    let path = media.join("IMG_0001.JPG");
    std::fs::write(&path, b"one").unwrap();
    conn.execute(
        "INSERT INTO assets (library, id, version_size, checksum, filename, created_at, size_bytes,
             media_type, status, local_path, last_seen_at, local_checksum)
         VALUES ('PrimarySync', 'M1', 'original', 'AQID', 'IMG_0001.JPG', 0, 3, 'photo', 'downloaded', ?1, 0, ?2)",
        rusqlite::params![path.to_string_lossy(), sha256_hex(b"one")],
    )
    .unwrap();
}

#[tokio::test]
async fn an_upgrade_reads_the_previous_state_without_writing_beside_it() {
    // A dry run upgrades into a scratch file. Reading a WAL-mode file that
    // a previous release closed cleanly must leave its folder as it was,
    // without the `-wal` and `-shm` a read-only connection would create.
    let data = crate::test_helpers::state_dir();
    let elsewhere = crate::test_helpers::state_dir();
    let media = elsewhere.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let owner = account("previous@example.invalid");
    let legacy = data.path().join("account.db");
    crate::test_helpers::legacy_state_db(&legacy, &owner);
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    record_legacy_copy(&conn, &media);
    drop(conn);
    assert_eq!(entries(data.path()), ["account.db"]);
    let before = std::fs::read(&legacy).unwrap();

    // Each dry run builds a fresh scratch file; the second finds the folder
    // exactly as the first left it.
    for run in ["first", "second"] {
        let target = elsewhere.path().join(format!("{run}-preview.db"));
        let import = upgrade::prepare(&legacy, &target, &owner, &media)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((import.recorded, import.imported), (1, 1), "{run}");
        assert_eq!(entries(data.path()), ["account.db"], "{run}");
        assert_eq!(std::fs::read(&legacy).unwrap(), before, "{run}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_upgrade_reads_the_wal_beside_a_linked_previous_state() {
    // SQLite keeps `-wal` beside the file a link points to, so the check for
    // committed changes there must follow the link too.
    let data = crate::test_helpers::state_dir();
    let elsewhere = crate::test_helpers::state_dir();
    let media = elsewhere.path().join("media");
    let volume = elsewhere.path().join("volume");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::create_dir_all(&volume).unwrap();
    let owner = account("linked@example.invalid");
    let real = volume.join("account.db");
    crate::test_helpers::legacy_state_db(&real, &owner);
    let conn = rusqlite::Connection::open(&real).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    record_legacy_copy(&conn, &media);
    drop(conn);
    assert!(
        std::fs::metadata(volume.join("account.db-wal"))
            .unwrap()
            .len()
            > 0
    );
    let legacy = data.path().join("account.db");
    std::os::unix::fs::symlink(&real, &legacy).unwrap();

    let target = elsewhere.path().join("preview.db");
    let import = upgrade::prepare(&legacy, &target, &owner, &media)
        .await
        .unwrap()
        .unwrap();

    assert_eq!((import.recorded, import.imported), (1, 1));
    assert_eq!(entries(data.path()), ["account.db"]);
}

#[tokio::test]
async fn an_upgrade_reads_copies_a_stopped_previous_release_left_in_its_wal() {
    // A previous release that stopped before its WAL was checkpointed left
    // committed rows only there. The upgrade must still read them, and must
    // not write them into the previous release's file.
    let data = crate::test_helpers::state_dir();
    let elsewhere = crate::test_helpers::state_dir();
    let media = elsewhere.path().join("media");
    std::fs::create_dir_all(&media).unwrap();
    let owner = account("stopped@example.invalid");
    let legacy = data.path().join("account.db");
    crate::test_helpers::legacy_state_db(&legacy, &owner);
    let conn = rusqlite::Connection::open(&legacy).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )
    .unwrap();
    let before = std::fs::read(&legacy).unwrap();
    record_legacy_copy(&conn, &media);
    drop(conn);
    let wal = data.path().join("account.db-wal");
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);
    assert_eq!(std::fs::read(&legacy).unwrap(), before);

    let target = elsewhere.path().join("preview.db");
    let import = upgrade::prepare(&legacy, &target, &owner, &media)
        .await
        .unwrap()
        .unwrap();

    assert_eq!((import.recorded, import.imported), (1, 1));
    assert_eq!(std::fs::read(&legacy).unwrap(), before);
}

/// One photo in iCloud, a previous release's state recording its copy, and
/// an empty download folder, as an unmounted share's mount point is. Returns
/// the upgraded state and the previous state file.
async fn upgraded_with_empty_folder(h: &Harness) -> (State, PathBuf) {
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let c1 = checksum_of(&m1);
    h.push(m1);
    h.push(asset("A1", "M1"));
    let photos = h.photos();
    std::fs::create_dir_all(&photos).unwrap();
    let owner = account("upgrade@example.invalid");
    let legacy = h.root.path().join("account.db");
    legacy_state(
        &legacy,
        &owner,
        &[(
            "M1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one").len() as u64,
            sha256_hex(&jpeg("one")),
            c1,
        )],
    )
    .await;
    let target = State::path_for(&legacy);
    let import = upgrade::prepare(&legacy, &target, &owner, &photos)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(import.imported, 1);
    (State::open(&target).await.unwrap(), legacy)
}

/// An upgrade while the download folder is unmounted records the folder
/// with the carried-over copies, so the first cycle stops instead of
/// downloading the library into the empty mount point, and the previous
/// state stays. Once the share is back, the copy is taken over.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_an_upgrade_with_the_folder_unmounted_stops_the_cycle()
 {
    let h = Harness::new().await;
    let photos = h.photos();
    let (state, legacy) = upgraded_with_empty_folder(&h).await;
    let legacy_before = std::fs::read(&legacy).unwrap();
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(photos.clone())
    );
    let pages = h.pages_served();
    let media = media_requests(&h).await;
    let report = cycle(&h, &state).await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("is empty"), "{error}");
    assert!(error.contains("1 saved cop"), "{error}");
    assert_cycle_failed(&report, &error);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    assert!(sorted_files(&photos).is_empty());
    assert!(state.has_imported().await.unwrap());
    assert_eq!(std::fs::read(&legacy).unwrap(), legacy_before);

    // The share is back: the carried-over copy is taken over.
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    std::fs::write(photos.join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    let report = cycle(&h, &state).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    state.close().await.unwrap();
}

/// A user who deleted an upgraded backup on purpose follows the stop's
/// advice and runs `kei reconcile`. It forgets the carried-over copies with
/// no file, so the next cycle runs and downloads them.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_reconcile_lets_an_emptied_upgraded_backup_sync()
 {
    let h = Harness::new().await;
    let photos = h.photos();
    let (state, _) = upgraded_with_empty_folder(&h).await;
    assert!(cycle(&h, &state).await.stopped.is_some());

    // What `kei reconcile` does with carried-over copies it finds missing.
    let missing = super::missing_carried_over_copies(&state, &photos)
        .await
        .unwrap();
    assert_eq!(state.forget_imported(missing).await.unwrap(), 1);
    let report = cycle(&h, &state).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(sorted_files(&photos), ["2023/IMG_0001.JPG"]);
    state.close().await.unwrap();
}

/// After an upgrade, a changed download folder setting is checked against
/// the carried-over copies, as it is against saved ones. A user who follows
/// the stop's advice and sets the folder to a mistyped path, or to a folder
/// without the backup, is stopped again instead of downloading the library
/// there. The folder that holds the backup is followed, and its copy taken
/// over.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_after_an_upgrade_is_checked()
 {
    let h = Harness::new().await;
    let (state, legacy) = upgraded_with_empty_folder(&h).await;
    assert!(cycle(&h, &state).await.stopped.is_some());
    *h.tweak.lock().unwrap() = Some(|config| {
        let moved = config.directory.with_file_name("moved");
        config.directory = moved.clone();
        config.paths.directory = std::sync::Arc::from(moved.as_path());
    });
    let moved = h.photos().with_file_name("moved");
    let location = access::Location {
        legacy: legacy.clone(),
        current: State::path_for(&legacy),
    };
    let owner = account("upgrade@example.invalid");
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    // A mistyped folder: startup stops, and so does the cycle, and the
    // folder is not created.
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await
    else {
        panic!("startup sees the missing folder");
    };
    assert!(before_start.contains("does not exist"), "{before_start}");
    let report = cycle(&h, &state).await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("does not exist"), "{error}");
    assert!(error.contains("1 saved cop"), "{error}");
    assert!(!moved.exists(), "the folder is not created");

    // A folder with other files and not the backup.
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(moved.join("notes.txt"), b"not a photo").unwrap();
    let report = cycle(&h, &state).await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("holds none of them"), "{error}");
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    assert!(state.has_imported().await.unwrap());
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(h.photos()),
        "the new folder is not recorded"
    );

    // The folder that holds the backup is followed.
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::write(moved.join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    let report = cycle(&h, &state).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved)
    );
    state.close().await.unwrap();
}

/// One cycle of `state` against the harness's iCloud and settings.
async fn cycle(h: &Harness, state: &State) -> CycleReport {
    run_cycle(
        state,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap()
}
