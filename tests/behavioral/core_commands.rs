//! Offline commands on sync-core state: status, verify, reconcile, reset and
//! manifest. State is created the way users get it, by upgrading a
//! previous-engine file, and then given rows directly.

use super::{
    clean_cmd, create_state_db, download_config_args, insert_asset, sanitize_username,
    write_sync_config,
};

const USER: &str = "core-commands@example.com";

/// Upgrade an empty previous-engine file with `status` and return the
/// sync-core state file.
fn core_state(dir: &std::path::Path) -> std::path::PathBuf {
    drop(create_state_db(dir, USER));
    kei(dir, &["status"]).assert().success();
    let path = dir.join(format!("{}.sync.db", sanitize_username(USER)));
    assert!(path.exists(), "status should upgrade the previous state");
    path
}

fn kei(dir: &std::path::Path, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = clean_cmd();
    cmd.env("ICLOUD_USERNAME", USER)
        .env("KEI_DATA_DIR", dir)
        .args(download_config_args(dir))
        .args(args);
    cmd
}

fn add_file(
    state: &std::path::Path,
    path: &str,
    state_name: &str,
    sha256: Option<&str>,
    error: Option<&str>,
) {
    let conn = rusqlite::Connection::open(state).unwrap();
    conn.execute(
        "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state, last_error)
         VALUES ('PrimarySync', ?1, 'original', '', ?1, 4, 'AQID', ?2, ?3, ?4)",
        rusqlite::params![path, sha256, state_name, error],
    )
    .unwrap();
}

fn file_state(state: &std::path::Path, path: &str) -> (String, Option<String>) {
    rusqlite::Connection::open(state)
        .unwrap()
        .query_row(
            "SELECT state, sha256 FROM files WHERE path = ?1",
            [path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

fn stdout(cmd: &mut assert_cmd::Command) -> String {
    String::from_utf8(cmd.assert().success().get_output().stdout.clone()).unwrap()
}

#[test]
fn status_reports_backup_counts_and_lists_each_section() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(&state, "a.jpg", "done", Some(&sha256_hex(b"aaaa")), None);
    add_file(&state, "b.jpg", "pending", None, None);
    add_file(
        &state,
        "c.jpg",
        "failed",
        None,
        Some("iCloud refused the download URL twice"),
    );
    add_file(
        &state,
        "d.jpg",
        "modified",
        Some(&sha256_hex(b"dddd")),
        None,
    );
    let conn = rusqlite::Connection::open(&state).unwrap();
    conn.execute_batch(
        "INSERT INTO zones (zone, position, listed) VALUES ('PrimarySync', 'p9', 1);
         INSERT INTO runs (started_at, finished_at, outcome, downloaded, failed, pending)
             VALUES (1700000000, 1700000060, 'incomplete', 1, 1, 1);",
    )
    .unwrap();

    let mut cmd = kei(
        dir.path(),
        &["status", "--failed", "--pending", "--downloaded"],
    );
    let out = stdout(cmd.env("TZ", "XYZ-2"));
    for expected in [
        "Saved:            1",
        "Owed:             1",
        "Failed:           1",
        "Locally modified: 1",
        "PrimarySync: caught up",
        #[cfg(unix)]
        "Last sync started:   2023-11-15 00:13:20 +02:00\n",
        "Last sync finished:",
        "incomplete; 1 downloaded, 1 failed",
        "Owed:             1 (retried on its own",
        "Failed:           1 (retried on its own",
        "Locally modified: 1 (needs you",
        "Backup record: last sync status is incomplete; 1 failed copy remains; 1 owed copy remains\n  Scope: whole library\n",
        "  c.jpg - iCloud refused the download URL twice",
        "Owed copies:\n  b.jpg",
        "Saved copies:\n  a.jpg",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }
    assert!(
        out.starts_with("Backup record: "),
        "whether the backup is complete comes first:\n{out}"
    );
    assert!(
        !out.contains("Metadata:"),
        "no metadata output is enabled:\n{out}"
    );
}

/// A copy kept from an iCloud update makes the backup record
/// incomplete; a saved copy whose embedded metadata was held does not, but
/// both are counted as needing you (#1048).
#[test]
fn status_names_copies_kept_from_a_newer_version_in_the_backup_record() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(&state, "a.jpg", "done", Some(&sha256_hex(b"aaaa")), None);
    add_file(
        &state,
        "b.jpg",
        "modified",
        Some(&sha256_hex(b"bbbb")),
        None,
    );
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(
            "UPDATE files SET may_replace = 0, held = 'not_written' WHERE path = 'a.jpg';
             UPDATE files SET held = 'read_only' WHERE path = 'b.jpg';
             INSERT INTO zones (zone, position, listed) VALUES ('PrimarySync', 'p1', 1);
             INSERT INTO runs (started_at, finished_at, outcome, downloaded, failed, pending)
                 VALUES (1700000000, 1700000060, 'incomplete', 0, 0, 0);",
        )
        .unwrap();

    let out = stdout(&mut kei(dir.path(), &["status"]));
    for expected in [
        "Saved:            1",
        "Locally modified: 0",
        "Not written by kei; needs you: 1",
        "Read-only; needs you: 1",
        "Backup record: last sync status is incomplete; 1 copy is kept until you act while \
         iCloud has a newer version or edit of it\n",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }
}

/// The scope line comes from the config's resolved selection, and says
/// unknown without a config rather than guessing.
#[test]
fn status_states_the_selection_scope_and_owed_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(&state, "a.jpg", "done", Some(&sha256_hex(b"aaaa")), None);
    add_file(&state, "b.jpg", "done", Some(&sha256_hex(b"bbbb")), None);
    add_file(&state, "c.jpg", "done", Some(&sha256_hex(b"cccc")), None);
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO zones (zone, position, listed) VALUES ('PrimarySync', 'p1', 1);
             INSERT INTO assets (zone, name, body, deleted, hidden)
                 SELECT zone, asset, '{{}}', 0, 0 FROM files;
             UPDATE files SET meta_dirty = 0 WHERE path = 'a.jpg';
             UPDATE files SET meta_hash = 'refused:{}:abc' WHERE path = 'b.jpg';
             UPDATE files SET meta_hash = 'refused:0.0.1:abc' WHERE path = 'c.jpg';",
            env!("CARGO_PKG_VERSION")
        ))
        .unwrap();
    let config = dir.path().with_extension("scope.toml");
    std::fs::write(
        &config,
        format!(
            "config_version = 2\n[download]\ndirectory = {:?}\n[filters]\nalbums = [\"Trip\"]\n\
             skip_created_before = \"2024-01-01\"\n[metadata]\nembed = [\"rating\"]\n",
            dir.path().to_str().unwrap()
        ),
    )
    .unwrap();

    let mut cmd = clean_cmd();
    cmd.env("ICLOUD_USERNAME", USER)
        .env("KEI_DATA_DIR", dir.path())
        .args(["--config", config.to_str().unwrap(), "status"]);
    let out = stdout(&mut cmd);
    for expected in [
        "  Scope: partial: named albums, date range\n",
        "Metadata:\n  Owed:             1 (retried on its own",
        "  Refused:          1 (needs you",
    ] {
        assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
    }

    let mut cmd = clean_cmd();
    cmd.env("ICLOUD_USERNAME", USER)
        .env("KEI_DATA_DIR", dir.path())
        .args([
            "--config",
            dir.path().join("absent.toml").to_str().unwrap(),
            "status",
        ]);
    let out = stdout(&mut cmd);
    assert!(
        out.contains("  Scope: unknown (no config file, so the selection is not known)"),
        "{out}"
    );
    assert!(!out.contains("Metadata:"), "{out}");
}

/// A Shared Library the state recorded but the config no longer selects is
/// out of scope, and its photos count against the libraries the
/// config selects now, as sync counts them.
#[test]
fn status_scope_follows_the_libraries_the_config_selects_now() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    let shared = "SharedSync-A1B2C3D4-0000-0000-0000-000000000000";
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO zones (zone, position, listed) VALUES
                 ('PrimarySync', 'p1', 1), ('{shared}', 's1', 1);
             INSERT INTO assets (zone, name, body, deleted, hidden, sparse, link_zone, link_name)
                 VALUES ('PrimarySync', 'STAND', '{{}}', 0, 0, 1, '{shared}', 'S1');"
        ))
        .unwrap();
    let status = |libraries: &str| {
        let config = dir.path().with_extension(format!("{libraries}.toml"));
        std::fs::write(
            &config,
            format!(
                "config_version = 2\n[download]\ndirectory = {:?}\n[filters]\nlibraries = [\"{libraries}\"]\n",
                dir.path().to_str().unwrap()
            ),
        )
        .unwrap();
        let mut cmd = clean_cmd();
        cmd.env("ICLOUD_USERNAME", USER)
            .env("KEI_DATA_DIR", dir.path())
            .args(["--config", config.to_str().unwrap(), "status"]);
        stdout(&mut cmd)
    };
    let out = status("primary");
    assert!(
        out.contains(
            "  Scope: partial: a library is not selected, a Shared Library that is not \
             selected holds 1 photo\n"
        ),
        "{out}"
    );
    let out = status("all");
    assert!(out.contains("  Scope: whole library\n"), "{out}");
}

/// A locally modified copy is the user's: whether it differs, is missing or
/// cannot be read, `kei verify` reports it on its own line and still passes.
#[test]
fn verify_never_fails_on_locally_modified_copies() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    std::fs::write(dir.path().join("edited.jpg"), b"mine").unwrap();
    add_file(
        &state,
        "edited.jpg",
        "modified",
        Some(&sha256_hex(b"kei!")),
        None,
    );
    add_file(
        &state,
        "gone.jpg",
        "modified",
        Some(&sha256_hex(b"gone")),
        None,
    );
    std::fs::create_dir(dir.path().join("folder.jpg")).unwrap();
    add_file(
        &state,
        "folder.jpg",
        "modified",
        Some(&sha256_hex(b"dir!")),
        None,
    );

    let out = stdout(&mut kei(dir.path(), &["verify", "--checksums"]));
    assert!(
        out.contains(
            "Locally modified:               3 (1 differ from the recorded SHA-256, 0 match it \
             again, 1 missing, 1 unreadable; kept as you changed them)"
        ),
        "{out}"
    );
    assert!(out.contains("Unreadable:                     0"), "{out}");
    assert!(
        !out.contains("UNREADABLE:") && !out.contains("MISSING:"),
        "{out}"
    );
    let out = stdout(&mut kei(dir.path(), &["verify"]));
    assert!(
        out.contains("Locally modified:               3 (1 missing, 1 unreadable;"),
        "{out}"
    );
}

/// The file names `kei verify` says the user can remove.
fn listed_for_removal(out: &str) -> Vec<String> {
    out.lines()
        .skip_while(|line| !line.starts_with("No longer selected, still on disk"))
        .skip(1)
        .take_while(|line| !line.is_empty())
        .map(|line| {
            let path = std::path::Path::new(line.trim_start());
            path.file_name().unwrap().to_string_lossy().into_owned()
        })
        .collect()
}

/// A copy the selection no longer wants is not part of the backup: whether
/// its file is still there, removed, unreadable or changed, `kei verify`
/// passes. Files still on disk are listed so the user can remove them,
/// except one that may be the file of a copy kei keeps: a selected copy in
/// any state or a locally modified one. A path that differs only by case from
/// such a copy's is the same file on most Mac and Windows disks, so it is not
/// listed on any (#1229).
#[test]
fn verify_lists_unselected_copies_and_never_fails_on_them() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);
    std::fs::write(root.join("kept.jpg"), b"kept").unwrap();
    add_file(&state, "kept.jpg", "done", Some(&sha256_hex(b"kept")), None);
    std::fs::write(root.join("dup.jpg"), b"edit").unwrap();
    add_file(&state, "dup.jpg", "done", Some(&sha256_hex(b"dup!")), None);
    add_file(&state, "gone.jpg", "done", Some(&sha256_hex(b"gone")), None);
    std::fs::create_dir(root.join("folder.jpg")).unwrap();
    add_file(
        &state,
        "folder.jpg",
        "done",
        Some(&sha256_hex(b"dir!")),
        None,
    );
    // Paths that differ only by case from the path of a copy kei keeps, each
    // with the same bytes there, since most Mac and Windows disks have one
    // file for both. First a selected copy's.
    std::fs::write(root.join("SHARED.JPG"), b"mine").unwrap();
    add_file(
        &state,
        "SHARED.JPG",
        "done",
        Some(&sha256_hex(b"mine")),
        None,
    );
    std::fs::write(root.join("shared.jpg"), b"mine").unwrap();
    add_file(
        &state,
        "shared.jpg",
        "done",
        Some(&sha256_hex(b"mine")),
        None,
    );
    // Then a selected copy still owed, and a locally modified copy no longer
    // selected.
    std::fs::write(root.join("owed.jpg"), b"owed").unwrap();
    add_file(&state, "owed.jpg", "pending", None, None);
    std::fs::write(root.join("OWED.JPG"), b"owed").unwrap();
    add_file(&state, "OWED.JPG", "done", Some(&sha256_hex(b"owed")), None);
    std::fs::write(root.join("edited.jpg"), b"mine").unwrap();
    add_file(
        &state,
        "edited.jpg",
        "modified",
        Some(&sha256_hex(b"kei!")),
        None,
    );
    std::fs::write(root.join("EDITED.JPG"), b"mine").unwrap();
    add_file(
        &state,
        "EDITED.JPG",
        "done",
        Some(&sha256_hex(b"kei!")),
        None,
    );
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute(
            "UPDATE files SET wanted = 0 WHERE path IN \
             ('dup.jpg', 'gone.jpg', 'folder.jpg', 'shared.jpg', 'OWED.JPG', 'edited.jpg', \
             'EDITED.JPG')",
            [],
        )
        .unwrap();

    for args in [&["verify"][..], &["verify", "--checksums"]] {
        let out = stdout(&mut kei(root, args));
        assert!(
            out.contains("Verifying 2 saved copies and 7 copies no longer selected..."),
            "{out}"
        );
        assert!(
            out.contains(
                "No longer selected:             7 (not part of the backup: 4 still on disk, 1 \
                 removed, 3 not listed because they may be the file of a copy kei keeps, 1 \
                 unreadable, 1 locally modified, counted on that line)"
            ),
            "{out}"
        );
        assert!(out.contains("Missing:                        0"), "{out}");
        assert!(out.contains("Unreadable:                     0"), "{out}");
        assert!(
            !out.contains("MISSING:")
                && !out.contains("UNREADABLE:")
                && !out.contains("DIFFERENT:"),
            "{out}"
        );
        assert_eq!(listed_for_removal(&out), ["dup.jpg"], "{out}");
    }
    let out = stdout(&mut kei(root, &["verify", "--checksums"]));
    assert!(out.contains("Checksum verified:              2"), "{out}");
    assert!(out.contains("Different checksum:             0"), "{out}");
    assert!(
        out.contains("Locally modified:               1 (1 differ from the recorded SHA-256"),
        "{out}"
    );

    // A selected copy's missing file still fails the check.
    std::fs::remove_file(root.join("kept.jpg")).unwrap();
    kei(root, &["verify"]).assert().failure();
}

/// Record `asset` in the catalog as deleted in iCloud, or as removed for good
/// (`purged`), and its copy as no longer wanted.
fn delete_photo(state: &std::path::Path, asset: &str, purged: bool) {
    let conn = rusqlite::Connection::open(state).unwrap();
    conn.execute(
        "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, dirty)
         VALUES ('PrimarySync', ?1, 'M-' || ?1, '{}', ?2, 0, ?3, 0)",
        rusqlite::params![asset, i64::from(!purged), i64::from(purged)],
    )
    .unwrap();
    let copies = conn
        .execute("UPDATE files SET wanted = 0 WHERE asset = ?1", [asset])
        .unwrap();
    assert_eq!(copies, 1, "{asset}");
}

/// The output of a `kei verify` that fails, and its error.
fn failed(cmd: &mut assert_cmd::Command) -> (String, String) {
    let assert = cmd.assert().failure().code(1);
    let output = assert.get_output();
    (
        String::from_utf8(output.stdout.clone()).unwrap(),
        String::from_utf8(output.stderr.clone()).unwrap(),
    )
}

/// #1457: a copy of a photo deleted in iCloud, also one iCloud has removed
/// for good, may be the last one. `kei verify` never lists it for removal,
/// and passes while it is intact, missing, without a checksum or locally
/// modified.
#[test]
fn verify_keeps_copies_of_photos_deleted_in_icloud_apart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);
    for (path, state_name, sha256, on_disk) in [
        ("deleted.jpg", "done", Some(sha256_hex(b"good")), true),
        ("purged.jpg", "done", Some(sha256_hex(b"good")), true),
        ("gone.jpg", "done", Some(sha256_hex(b"good")), false),
        ("nosum.jpg", "done", None, true),
        ("edited.jpg", "modified", Some(sha256_hex(b"kei!")), true),
        // A merged duplicate or an old album copy: iCloud still has its photo.
        ("dup.jpg", "done", Some(sha256_hex(b"good")), true),
    ] {
        if on_disk {
            std::fs::write(root.join(path), b"good").unwrap();
        }
        add_file(&state, path, state_name, sha256.as_deref(), None);
    }
    for path in ["deleted.jpg", "gone.jpg", "nosum.jpg", "edited.jpg"] {
        delete_photo(&state, path, false);
    }
    delete_photo(&state, "purged.jpg", true);
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(
            "UPDATE files SET wanted = 0 WHERE path = 'dup.jpg';
             INSERT INTO assets (zone, name, master, body, deleted, hidden, dirty)
                 VALUES ('PrimarySync', 'dup.jpg', 'M-dup', '{}', 0, 0, 0);",
        )
        .unwrap();

    for (args, breakdown) in [
        (
            &["verify"][..],
            "3 on disk, 1 no longer on disk, 1 locally modified, counted on that line",
        ),
        (
            &["verify", "--checksums"],
            "2 verified, 1 with no checksum recorded, 1 no longer on disk, 1 locally modified, \
             counted on that line; iCloud checksum: 3 cannot be checked against iCloud",
        ),
    ] {
        let out = stdout(&mut kei(root, args));
        for expected in [
            "Verifying 0 saved copies, 5 copies of photos deleted in iCloud and 1 copies no \
             longer selected...",
            &format!("Deleted in iCloud, kept by kei: 5 (may be your only copies: {breakdown})\n"),
            "No longer selected:             1 (not part of the backup: 1 still on disk, 0 removed)",
            "Missing:                        0",
        ] {
            assert!(out.contains(expected), "missing {expected:?} in:\n{out}");
        }
        assert_eq!(listed_for_removal(&out), ["dup.jpg"], "{out}");
    }
}

/// #1457: a damaged or unreadable copy of a photo deleted in iCloud fails the
/// check, and the error does not suggest a download kei cannot do.
#[test]
fn verify_fails_on_a_damaged_copy_of_a_photo_deleted_in_icloud() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);
    std::fs::write(root.join("deleted.jpg"), b"bad!").unwrap();
    std::fs::write(root.join("purged.jpg"), b"bad!").unwrap();
    for (path, purged) in [("deleted.jpg", false), ("purged.jpg", true)] {
        add_file(&state, path, "done", Some(&sha256_hex(b"good")), None);
        delete_photo(&state, path, purged);
    }

    // Without --checksums the damage is not looked for.
    let out = stdout(&mut kei(root, &["verify"]));
    assert!(
        out.contains("Deleted in iCloud, kept by kei: 2 (may be your only copies: 2 on disk)"),
        "{out}"
    );
    let (out, error) = failed(&mut kei(root, &["verify", "--checksums"]));
    for path in ["deleted.jpg", "purged.jpg"] {
        let line = format!(
            "DIFFERENT: {} ({path}) - deleted in iCloud; does not match the SHA-256 kei recorded",
            root.join(path).display()
        );
        assert!(out.contains(&line), "missing {line:?} in:\n{out}");
    }
    assert!(
        out.contains("(may be your only copies: 2 different)"),
        "{out}"
    );
    assert!(listed_for_removal(&out).is_empty(), "{out}");
    assert!(
        error.contains("2 files with a different checksum and 0 unreadable paths among the photos deleted in iCloud"),
        "{error}"
    );
    assert!(error.contains("Recently Deleted"), "{error}");
    assert!(!error.contains("download missing files"), "{error}");

    // A folder at the path cannot be the photo, with or without checksums.
    for path in ["deleted.jpg", "purged.jpg"] {
        std::fs::remove_file(root.join(path)).unwrap();
    }
    std::fs::create_dir(root.join("deleted.jpg")).unwrap();
    for args in [&["verify"][..], &["verify", "--checksums"]] {
        let (out, error) = failed(&mut kei(root, args));
        assert!(
            out.contains("(deleted.jpg) - deleted in iCloud; not a regular file"),
            "{out}"
        );
        assert!(
            out.contains("(may be your only copies: 1 unreadable, 1 no longer on disk)"),
            "{out}"
        );
        assert!(error.contains("1 unreadable paths among"), "{error}");
    }
}

/// #1457: two copies whose paths differ only by case are one file on most Mac
/// and Windows disks. An old album copy is not listed for removal while it
/// may be a deleted photo's file, and a deleted photo's copy whose path holds
/// another copy's intact bytes is not reported as damaged.
#[test]
fn verify_handles_a_deleted_photos_path_shared_with_another_copy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);
    for (path, on_disk, recorded) in [
        ("album.jpg", b"last", b"last"),
        ("ALBUM.JPG", b"last", b"last"),
        ("kept.jpg", b"kept", b"kept"),
        ("KEPT.JPG", b"kept", b"mine"),
    ] {
        std::fs::write(root.join(path), on_disk).unwrap();
        add_file(&state, path, "done", Some(&sha256_hex(recorded)), None);
    }
    delete_photo(&state, "ALBUM.JPG", false);
    delete_photo(&state, "KEPT.JPG", false);
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(
            "UPDATE files SET wanted = 0 WHERE path = 'album.jpg';
             UPDATE files SET path_key = lower(path);",
        )
        .unwrap();

    let out = stdout(&mut kei(root, &["verify", "--checksums"]));
    assert!(listed_for_removal(&out).is_empty(), "{out}");
    assert!(
        out.contains("1 not listed because they may be the file of a copy kei keeps"),
        "{out}"
    );
    assert!(
        out.contains("1 verified, 1 not checked because another copy has the same file"),
        "{out}"
    );

    // Bytes neither copy recorded are damage.
    std::fs::write(root.join("KEPT.JPG"), b"bad!").unwrap();
    let (out, _) = failed(&mut kei(root, &["verify", "--checksums"]));
    assert!(
        out.contains("(KEPT.JPG) - deleted in iCloud; does not match"),
        "{out}"
    );
}

/// Past the listing cap, `kei verify` points to the manifest, which lists
/// every copy the selection no longer wants.
#[test]
fn verify_points_to_the_manifest_past_the_unselected_listing_cap() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    let conn = rusqlite::Connection::open(&state).unwrap();
    for n in 0..201 {
        let path = format!("dup-{n:03}.jpg");
        std::fs::write(dir.path().join(&path), b"dup!").unwrap();
        conn.execute(
            "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state, wanted)
             VALUES ('PrimarySync', ?1, 'original', '', ?1, 4, 'AQID', NULL, 'done', 0)",
            [&path],
        )
        .unwrap();
    }
    drop(conn);

    let out = stdout(&mut kei(dir.path(), &["verify"]));
    assert!(
        out.contains("... and 1 more (listing capped at 200)"),
        "{out}"
    );
    assert!(
        out.contains(
            "manifest --format csv` lists every copy; those with `selected` false and \
             `is_deleted` false are no longer selected."
        ),
        "{out}"
    );
    assert!(
        out.contains("No longer selected:             201 (not part of the backup: 201 still on disk, 0 removed)"),
        "{out}"
    );
    let manifest = stdout(&mut kei(dir.path(), &["manifest", "--format", "csv"]));
    assert_eq!(
        manifest
            .lines()
            .filter(|line| line.contains(",saved,false,"))
            .count(),
        201,
        "{manifest}"
    );
}

fn icloud_checksum(bytes: &[u8]) -> String {
    use base64::Engine;
    use sha1::{Digest, Sha1};

    let mut hasher = Sha1::new();
    hasher.update(b"com.apple.XattrObjectSalt\0com.apple.DataObjectSalt\0");
    hasher.update(bytes);
    let mut raw = [0u8; 21];
    raw[0] = 0x01;
    raw[1..].copy_from_slice(&hasher.finalize());
    base64::engine::general_purpose::STANDARD.encode(raw)
}

fn add_icloud_file(
    state: &std::path::Path,
    path: &str,
    state_name: &str,
    checksum: &str,
    sha256: Option<&str>,
    source_sha: Option<&str>,
    held: Option<&str>,
) {
    let conn = rusqlite::Connection::open(state).unwrap();
    conn.execute(
        "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, source_sha, state, held, may_replace)
         VALUES ('PrimarySync', ?1, 'original', '', ?1, 4, ?2, ?3, ?4, ?5, ?6, 1)",
        rusqlite::params![path, checksum, sha256, source_sha, state_name, held],
    )
    .unwrap();
}

/// #1452 PR 4: `kei verify --checksums` checks saved and carried-over copies
/// against iCloud's stored checksum offline without failing copies that
/// intentionally differ (embedded metadata, unproven/legacy copies without
/// `source_sha`, unknown checksum formats, or read-only copies held back from
/// a newer iCloud version).
#[test]
fn verify_checksums_checks_icloud_checksum_offline_and_skips_uncheckable_copies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);

    let good_ck = icloud_checksum(b"good");
    let newer_ck = icloud_checksum(b"new!");
    let mut unknown_raw = [0x33u8; 21];
    unknown_raw[0] = 0x02;
    let unknown_ck =
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, unknown_raw);

    // 1. Clean untouched original -> matched.
    std::fs::write(root.join("clean.jpg"), b"good").unwrap();
    add_icloud_file(
        &state,
        "clean.jpg",
        "done",
        &good_ck,
        Some(&sha256_hex(b"good")),
        Some(&sha256_hex(b"good")),
        None,
    );
    // 2. Embedded metadata (source_sha != sha256) -> cannot be checked.
    std::fs::write(root.join("embedded.jpg"), b"meta").unwrap();
    add_icloud_file(
        &state,
        "embedded.jpg",
        "done",
        &good_ck,
        Some(&sha256_hex(b"meta")),
        Some(&sha256_hex(b"good")),
        None,
    );
    // 3. Unproven adopted copy (source_sha IS NULL) whose bytes match -> matched.
    std::fs::write(root.join("adopted_match.jpg"), b"good").unwrap();
    add_icloud_file(
        &state,
        "adopted_match.jpg",
        "done",
        &good_ck,
        Some(&sha256_hex(b"good")),
        None,
        None,
    );
    // 4. Unproven adopted copy (source_sha IS NULL) whose bytes differ -> cannot be checked.
    std::fs::write(root.join("adopted_diff.jpg"), b"edit").unwrap();
    add_icloud_file(
        &state,
        "adopted_diff.jpg",
        "done",
        &good_ck,
        Some(&sha256_hex(b"edit")),
        None,
        None,
    );
    // 5. Unknown 0x02 checksum format -> cannot be checked.
    std::fs::write(root.join("unknown_fmt.jpg"), b"good").unwrap();
    add_icloud_file(
        &state,
        "unknown_fmt.jpg",
        "done",
        &unknown_ck,
        Some(&sha256_hex(b"good")),
        Some(&sha256_hex(b"good")),
        None,
    );
    // 6. Read-only copy held back from a newer iCloud version -> cannot be checked.
    std::fs::write(root.join("held_ro.jpg"), b"good").unwrap();
    add_icloud_file(
        &state,
        "held_ro.jpg",
        "modified",
        &newer_ck,
        Some(&sha256_hex(b"good")),
        Some(&sha256_hex(b"good")),
        Some("read_only"),
    );
    // 7 & 8. Carried-over imported copies: one matching, one without source_sha differing.
    std::fs::write(root.join("imp_match.jpg"), b"good").unwrap();
    std::fs::write(root.join("imp_diff.jpg"), b"meta").unwrap();
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(&format!(
            "INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum, source_sha, may_replace, path_key)
             VALUES
               ('imp_match.jpg', 'PrimarySync', 'M-im1', 'original', 4, '{}', '{good_ck}', '{}', 1, 'imp_match.jpg'),
               ('imp_diff.jpg',  'PrimarySync', 'M-im2', 'original', 4, '{}', '{good_ck}', NULL, 1, 'imp_diff.jpg');",
            sha256_hex(b"good"),
            sha256_hex(b"good"),
            sha256_hex(b"meta"),
        ))
        .unwrap();

    let out = stdout(&mut kei(root, &["verify", "--checksums"]));
    assert!(out.contains("Checksum verified:              8"), "{out}");
    assert!(
        out.contains(
            "iCloud checksum (offline):      3 matched, 5 cannot be checked against iCloud, 0 mismatched"
        ),
        "{out}"
    );
    assert!(
        out.contains("cannot be checked against iCloud and are counted separately"),
        "{out}"
    );
    assert!(
        !out.contains(&good_ck),
        "checksum must not appear in output"
    );
    assert!(
        !out.contains(&unknown_ck),
        "checksum must not appear in output"
    );
}

/// #1452 PR 4: an untouched original copy whose local SHA-256 matches what kei
/// recorded but whose bytes do not match iCloud's `0x01` checksum fails
/// `kei verify --checksums` (exit 1) and can be queued for replacement via
/// `kei reconcile --inspect-path` and `--confirm-damage`.
#[test]
fn verify_checksums_fails_on_untouched_icloud_mismatch_and_reconcile_repairs_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);

    let expected_ck = icloud_checksum(b"good");
    let bad_path = root.join("corrupt.jpg");
    std::fs::write(&bad_path, b"bad!").unwrap();
    let bad_sha = sha256_hex(b"bad!");
    add_icloud_file(
        &state,
        "corrupt.jpg",
        "done",
        &expected_ck,
        Some(&bad_sha),
        Some(&bad_sha),
        None,
    );

    // Without --checksums, only presence is checked.
    stdout(&mut kei(root, &["verify"]));

    // With --checksums, local SHA-256 matches, but iCloud checksum mismatches -> exit 1.
    let (out, error) = failed(&mut kei(root, &["verify", "--checksums"]));
    let expected_line = format!(
        "ICLOUD MISMATCH: {} (corrupt.jpg) - matches the SHA-256 kei recorded, but does not match iCloud's checksum",
        bad_path.display()
    );
    assert!(
        out.contains(&expected_line),
        "missing {expected_line:?} in:\n{out}"
    );
    assert!(
        out.contains(
            "iCloud checksum (offline):      0 matched, 0 cannot be checked against iCloud, 1 mismatched"
        ),
        "{out}"
    );
    assert!(
        error.contains("1 files that did not match iCloud's checksum"),
        "{error}"
    );
    assert!(error.contains("reconcile --inspect-path PATH"), "{error}");
    assert!(!out.contains(&expected_ck), "checksum must not leak");
    assert!(!error.contains(&expected_ck), "checksum must not leak");

    // `kei reconcile --inspect-path` surfaces the mismatch and allows confirming damage.
    let inspect_out = stdout(&mut kei(
        root,
        &["reconcile", "--inspect-path", bad_path.to_str().unwrap()],
    ));
    assert!(
        inspect_out.contains("iCloud checksum: does not match"),
        "{inspect_out}"
    );
    assert!(
        !inspect_out.contains(&expected_ck),
        "checksum must not leak"
    );

    let token = format!("{bad_sha}:4");
    let confirm_out = stdout(&mut kei(
        root,
        &[
            "reconcile",
            "--inspect-path",
            bad_path.to_str().unwrap(),
            "--confirm-damage",
            &token,
        ],
    ));
    assert!(confirm_out.contains("Damage confirmed."), "{confirm_out}");
    assert_eq!(
        file_state(&state, "corrupt.jpg"),
        ("pending".into(), Some(bad_sha))
    );
}

/// #1452 PR 4: an untouched copy of a photo deleted in iCloud whose bytes fail
/// iCloud's `0x01` checksum fails `kei verify --checksums` with deleted-photo
/// recovery guidance instead of suggesting a download kei cannot perform.
#[test]
fn verify_checksums_fails_on_deleted_photo_icloud_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let state = core_state(root);

    let expected_ck = icloud_checksum(b"good");
    let bad_path = root.join("deleted_bad.jpg");
    std::fs::write(&bad_path, b"bad!").unwrap();
    let bad_sha = sha256_hex(b"bad!");
    add_icloud_file(
        &state,
        "deleted_bad.jpg",
        "done",
        &expected_ck,
        Some(&bad_sha),
        Some(&bad_sha),
        None,
    );
    delete_photo(&state, "deleted_bad.jpg", false);

    let (out, error) = failed(&mut kei(root, &["verify", "--checksums"]));
    let expected_line = format!(
        "ICLOUD MISMATCH: {} (deleted_bad.jpg) - deleted in iCloud; matches the SHA-256 kei recorded, but does not match iCloud's checksum",
        bad_path.display()
    );
    assert!(
        out.contains(&expected_line),
        "missing {expected_line:?} in:\n{out}"
    );
    assert!(
        out.contains("(may be your only copies: 1 verified; iCloud checksum: 1 mismatched)"),
        "{out}"
    );
    assert!(
        error.contains(
            "1 files that did not match iCloud's checksum, and 0 unreadable paths among the photos deleted in iCloud"
        ),
        "{error}"
    );
    assert!(error.contains("Recently Deleted"), "{error}");
    assert!(!error.contains("download missing files"), "{error}");
    assert!(!out.contains(&expected_ck), "checksum must not leak");
}

#[test]
fn status_counts_copies_carried_over_from_the_previous_state() {
    let dir = tempfile::tempdir().unwrap();
    let media = dir.path().join("kept.jpg");
    std::fs::write(&media, b"kept").unwrap();
    let conn = create_state_db(dir.path(), USER);
    insert_asset(
        &conn,
        "a1",
        "downloaded",
        "kept.jpg",
        Some(media.to_str().unwrap()),
        None,
        Some(&sha256_hex(b"kept")),
    );
    drop(conn);
    let legacy = dir.path().join(format!("{}.db", sanitize_username(USER)));
    let before = std::fs::read(&legacy).unwrap();

    let out = stdout(&mut kei(dir.path(), &["status", "--downloaded"]));
    assert!(out.contains("Carried over:     1"), "{out}");
    assert!(out.contains("  kept.jpg (carried over)"), "{out}");
    assert_eq!(
        std::fs::read(&legacy).unwrap(),
        before,
        "the previous state stays untouched"
    );

    let out = stdout(&mut kei(dir.path(), &["verify", "--checksums"]));
    assert!(out.contains("Checksum verified:              1"), "{out}");
}

/// #1296: a metadata write's temporary file kei kept is counted and listed
/// apart from the previous release's leftovers, drops out once deleted, and
/// `kei reset leftovers` dismisses both lists without touching the files.
#[test]
fn status_lists_temporary_metadata_files_kei_kept_apart_from_leftovers() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    std::fs::create_dir(dir.path().join("2023")).unwrap();
    let temp = "2023/kei-metadata-7-0.kei-tmp";
    let gone = "2023/kei-metadata-7-1.kei-tmp";
    std::fs::write(dir.path().join(temp), b"partial").unwrap();
    std::fs::write(dir.path().join("old.jpg"), b"old").unwrap();
    let conn = rusqlite::Connection::open(&state).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO leftovers (path, zone, rendition, size, sha256) VALUES
             ('{temp}', 'PrimarySync', 'metadata-temp', 7, NULL),
             ('{gone}', 'PrimarySync', 'metadata-temp', 3, NULL),
             ('old.jpg', 'PrimarySync', 'original', 3, NULL);"
    ))
    .unwrap();
    drop(conn);

    let out = stdout(&mut kei(dir.path(), &["status"]));
    assert!(
        out.contains("  Leftovers:        1 (saved before an upgrade or `kei reset state`"),
        "{out}"
    );
    assert!(
        out.contains("  Temporary files:  1 (left by a metadata write kei was stopped during"),
        "{out}"
    );
    assert!(!out.contains(temp), "listed only with --leftovers:\n{out}");

    let out = stdout(&mut kei(dir.path(), &["status", "--leftovers"]));
    let listing = out.split_once("\nLeftover files").unwrap().1;
    let (leftovers, temporary) = listing.split_once("\nTemporary metadata files").unwrap();
    assert!(leftovers.contains("  old.jpg (3 bytes)"), "{out}");
    assert!(temporary.contains(&format!("  {temp} (7 bytes)")), "{out}");
    assert!(!out.contains(gone), "a deleted file is not listed:\n{out}");

    stdout(&mut kei(dir.path(), &["reset", "leftovers"]));
    let out = stdout(&mut kei(dir.path(), &["status", "--leftovers"]));
    assert!(!out.contains("Temporary"), "{out}");
    assert!(!out.contains("Leftover"), "{out}");
    assert_eq!(std::fs::read(dir.path().join(temp)).unwrap(), b"partial");
}

#[test]
fn reconcile_owes_missing_copies_again_and_dry_run_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    std::fs::write(dir.path().join("present.jpg"), b"here").unwrap();
    add_file(
        &state,
        "present.jpg",
        "done",
        Some(&sha256_hex(b"here")),
        None,
    );
    add_file(&state, "gone.jpg", "done", Some(&sha256_hex(b"gone")), None);

    let out = stdout(&mut kei(dir.path(), &["reconcile", "--dry-run"]));
    assert!(
        out.contains("MISSING:") && out.contains("gone.jpg"),
        "{out}"
    );
    assert!(out.contains("Dry run: 1 missing files"), "{out}");
    assert_eq!(file_state(&state, "gone.jpg").0, "done");

    let out = stdout(&mut kei(dir.path(), &["reconcile"]));
    assert!(
        out.contains("1 missing files will be downloaded again"),
        "{out}"
    );
    assert_eq!(file_state(&state, "gone.jpg"), ("pending".to_owned(), None));
    assert_eq!(file_state(&state, "present.jpg").0, "done");
}

/// #1325: after `[download].directory` changes, `kei reconcile` uses the
/// configured folder as it is: missing copies are owed again, a file that
/// differs from the copy kei saved is kept and counted as locally modified,
/// and the folder is recorded. No file is changed.
#[test]
fn reconcile_confirms_a_changed_download_folder() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    std::fs::write(dir.path().join("same.jpg"), b"here").unwrap();
    std::fs::write(dir.path().join("edited.jpg"), b"edited!").unwrap();
    {
        let conn = rusqlite::Connection::open(&state).unwrap();
        for (path, sha) in [
            ("same.jpg", sha256_hex(b"here")),
            ("edited.jpg", sha256_hex(b"good")),
            ("gone.jpg", sha256_hex(b"gone")),
        ] {
            conn.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum,
                     sha256, source_sha, state)
                 VALUES ('PrimarySync', ?1, 'original', '', ?1, 4, 'AQID', ?2, ?2, 'done')",
                rusqlite::params![path, sha],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO kv (key, value) VALUES ('download_directory', '/old/photos')
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
    }
    let recorded = || -> String {
        rusqlite::Connection::open(&state)
            .unwrap()
            .query_row(
                "SELECT value FROM kv WHERE key = 'download_directory'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };

    let out = stdout(&mut kei(dir.path(), &["reconcile", "--dry-run"]));
    assert!(
        out.contains("MISSING:") && out.contains("gone.jpg"),
        "{out}"
    );
    assert!(
        out.contains("DIFFERENT:") && out.contains("edited.jpg"),
        "{out}"
    );
    assert!(!out.contains("same.jpg"), "{out}");
    assert!(out.contains("Dry run: 1 missing files"), "{out}");
    assert!(out.contains("instead of /old/photos"), "{out}");
    assert_eq!(file_state(&state, "gone.jpg").0, "done");
    assert_eq!(file_state(&state, "edited.jpg").0, "done");
    assert_eq!(recorded(), "/old/photos");

    let out = stdout(&mut kei(dir.path(), &["reconcile"]));
    assert!(
        out.contains("1 missing files will be downloaded again"),
        "{out}"
    );
    assert!(out.contains("counts them as locally modified"), "{out}");
    assert_eq!(file_state(&state, "gone.jpg"), ("pending".to_owned(), None));
    assert_eq!(file_state(&state, "edited.jpg").0, "modified");
    assert_eq!(file_state(&state, "same.jpg").0, "done");
    assert_eq!(recorded(), dir.path().to_str().unwrap());
    assert_eq!(
        std::fs::read(dir.path().join("edited.jpg")).unwrap(),
        b"edited!"
    );

    // The folder is recorded now, so reconcile is back to listing missing
    // copies only.
    let out = stdout(&mut kei(dir.path(), &["reconcile", "--dry-run"]));
    assert!(!out.contains("DIFFERENT:"), "{out}");
    assert!(!out.contains("instead of"), "{out}");
}

#[test]
fn reconcile_confirms_damage_only_for_the_inspected_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    let media = dir.path().join("damaged.jpg");
    std::fs::write(&media, b"bad!").unwrap();
    add_file(
        &state,
        "damaged.jpg",
        "done",
        Some(&sha256_hex(b"good")),
        None,
    );
    let path = media.to_str().unwrap();

    let out = stdout(&mut kei(dir.path(), &["reconcile", "--inspect-path", path]));
    let token = format!("{}:4", sha256_hex(b"bad!"));
    assert!(out.contains(&format!("Fingerprint: {token}")), "{out}");

    kei(
        dir.path(),
        &[
            "reconcile",
            "--inspect-path",
            path,
            "--confirm-damage",
            "stale:4",
        ],
    )
    .assert()
    .failure()
    .stderr(predicates::str::contains(
        "The file does not match that fingerprint",
    ));
    assert_eq!(file_state(&state, "damaged.jpg").0, "done");

    stdout(&mut kei(
        dir.path(),
        &[
            "reconcile",
            "--inspect-path",
            path,
            "--confirm-damage",
            &token,
        ],
    ));
    assert_eq!(
        file_state(&state, "damaged.jpg"),
        ("pending".to_owned(), Some(sha256_hex(b"bad!")))
    );
    assert_eq!(
        std::fs::read(&media).unwrap(),
        b"bad!",
        "reconcile never touches the file"
    );
}

#[test]
fn reset_sync_token_forgets_positions_and_keeps_copies() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(&state, "a.jpg", "done", None, None);
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(
            "INSERT INTO zones (zone, position, listed) VALUES ('PrimarySync', 'p9', 1);",
        )
        .unwrap();

    let out = stdout(&mut kei(dir.path(), &["reset", "sync-token", "--yes"]));
    assert!(
        out.contains("The next sync lists 1 library again from the start."),
        "{out}"
    );
    let position: Option<String> = rusqlite::Connection::open(&state)
        .unwrap()
        .query_row("SELECT position FROM zones", [], |row| row.get(0))
        .unwrap();
    assert_eq!(position, None);
    assert_eq!(file_state(&state, "a.jpg").0, "done");
}

/// #1168: the reset removes the previous state and starts the current one
/// over, keeping the saved copies for the next sync to take over.
#[test]
fn reset_state_starts_over_and_keeps_saved_copies() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(&state, "a.jpg", "done", Some(&sha256_hex(b"aaaa")), None);
    std::fs::write(dir.path().join("a.jpg"), b"aaaa").unwrap();
    // Recorded but no longer on disk: nothing to take over.
    add_file(&state, "gone.jpg", "done", Some(&sha256_hex(b"gone")), None);
    add_file(&state, "owed.jpg", "pending", None, None);
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute_batch(
            "INSERT INTO zones (zone, position, listed) VALUES ('PrimarySync', 'p9', 1);",
        )
        .unwrap();
    let legacy = dir.path().join(format!("{}.db", sanitize_username(USER)));
    assert!(legacy.exists() && state.exists());
    let out = stdout(&mut kei(dir.path(), &["reset", "state", "--yes"]));
    assert!(
        out.contains("State database reset. 1 saved file is kept"),
        "{out}"
    );
    assert!(!legacy.exists() && state.exists());
    let conn = rusqlite::Connection::open(&state).unwrap();
    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM files"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM zones"), 0);
    let carried: Vec<String> = conn
        .prepare("SELECT path FROM imported ORDER BY path")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        carried,
        ["a.jpg"],
        "only a copy with recorded bytes still on disk is carried over"
    );
    drop(conn);
    // The reset state belongs to the same account.
    kei(dir.path(), &["status"]).assert().success();
}

#[test]
fn manifest_exports_every_copy() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(
        &state,
        "Trip, 2024/a.jpg",
        "done",
        Some(&sha256_hex(b"aaaa")),
        None,
    );
    let json: serde_json::Value =
        serde_json::from_str(&stdout(&mut kei(dir.path(), &["manifest"]))).unwrap();
    assert_eq!(json[0]["local_path"], "Trip, 2024/a.jpg");
    assert_eq!(json[0]["status"], "saved");
    assert_eq!(json[0]["selected"], true);
    let csv = stdout(&mut kei(dir.path(), &["manifest", "--format", "csv"]));
    assert!(csv.contains("\"Trip, 2024/a.jpg\""), "{csv}");
}

/// `kei` as a plain process, for tests that replace one of its pipes.
fn kei_process(dir: &std::path::Path, args: &[&str]) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_kei"));
    command
        .env_remove("ICLOUD_PASSWORD")
        .env_remove("KEI_CONFIG")
        .env_remove("KEI_DOWNLOAD_DIR")
        .env_remove("KEI_LOG_LEVEL")
        .env("ICLOUD_USERNAME", USER)
        .env("KEI_DATA_DIR", dir)
        .args(download_config_args(dir))
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    command
}

/// #748: a reader that goes away mid-export, as `kei manifest | head` does,
/// ends the export with an error and exit status 1 instead of a panic, and
/// kei stops writing.
#[test]
fn manifest_stops_with_an_error_when_its_reader_goes_away() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    let mut conn = rusqlite::Connection::open(&state).unwrap();
    let tx = conn.transaction().unwrap();
    // Far more than a pipe buffers, so kei is still writing when it closes.
    for idx in 0..20_000 {
        tx.execute(
            "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
             VALUES ('PrimarySync', ?1, 'original', '', ?1, 4, 'AQID', 'done')",
            [format!("2024/IMG_{idx:08}.JPG")],
        )
        .unwrap();
    }
    tx.commit().unwrap();
    drop(conn);
    for format in ["json", "csv"] {
        let mut child = kei_process(dir.path(), &["manifest", "--format", format])
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut first = [0_u8; 1];
        std::io::Read::read_exact(&mut stdout, &mut first).unwrap();
        drop(stdout);
        let output = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{format}: {stderr}");
        assert!(
            stderr.contains("Could not write the manifest output"),
            "{format}: {stderr}"
        );
        assert!(!stderr.contains("panicked"), "{format}: {stderr}");
    }
}

/// A command whose reader is gone, as in `kei status | head`, finishes with
/// its usual exit status instead of a panic. The same holds for its messages
/// on stderr.
#[test]
fn commands_finish_when_nobody_reads_their_output() {
    let dir = tempfile::tempdir().unwrap();
    let state = core_state(dir.path());
    add_file(&state, "a.jpg", "pending", None, None);
    let run = |args: &[&str], closed: &str| {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = kei_process(dir.path(), args);
        match closed {
            "stdout" => command.stdout(writer),
            _ => command.stderr(writer),
        };
        let output = command.spawn().unwrap().wait_with_output().unwrap();
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text).into_owned();
        assert!(!text.contains("panicked"), "{args:?}, {closed}: {text}");
        output.status.code()
    };
    for args in [
        &["--help"][..],
        &["--version"],
        &["status"],
        &["config", "show"],
        &["doctor"],
        &["reset", "leftovers"],
    ] {
        let usual = kei(dir.path(), args).output().unwrap().status.code();
        assert_ne!(usual, Some(101), "{args:?}");
        assert_eq!(run(args, "stdout"), usual, "{args:?}");
        assert_eq!(run(args, "stderr"), usual, "{args:?}");
    }
    // A failure keeps its own status when its message cannot be printed.
    assert_eq!(run(&["no-such-command"], "stderr"), Some(2));
    assert_eq!(
        run(&["reconcile", "--inspect-path", "absent.jpg"], "stderr"),
        Some(1)
    );
}

/// Output that cannot be saved, as on a full disk, ends the command with an
/// error instead of a panic, so a cut-off file does not look complete.
#[cfg(target_os = "linux")]
#[test]
fn a_command_fails_plainly_when_its_output_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    core_state(dir.path());
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = kei_process(dir.path(), &["config", "show"])
        .stdout(full)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("Could not write the output"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

/// Startup does not create the download folder of a backup whose saved
/// copies are recorded there, so a missing mount stays visible, and a
/// one-time sync stops before signing in and records why in `health.json`. Once
/// `kei reconcile` owes the copies again, startup creates it as for a new
/// backup. The debug-only report seam stops each sync before signing in.
#[cfg(debug_assertions)]
#[test]
fn sync_startup_leaves_a_missing_download_folder_with_saved_copies_alone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let photos = dir.path().join("photos");
    std::fs::create_dir_all(&data).unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "config_version = 2\n[download]\ndirectory = {}\n[report]\njson = {}\n",
            crate::common::toml_string(photos.to_str().unwrap()),
            crate::common::toml_string(dir.path().join("report.json").to_str().unwrap()),
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let mut cmd = clean_cmd();
        cmd.env("ICLOUD_USERNAME", USER)
            .env("KEI_DATA_DIR", &data)
            .env("KEI_UNSTABLE_FAKE_SYNC_REPORT_FOR_TESTS", "1")
            .args(args)
            .args(["--config", config.to_str().unwrap()]);
        cmd
    };
    drop(create_state_db(&data, USER));
    std::fs::create_dir(&photos).unwrap();
    run(&["status"]).assert().success();
    std::fs::remove_dir(&photos).unwrap();
    let state = data.join(format!("{}.sync.db", sanitize_username(USER)));
    add_file(
        &state,
        "2024/a.jpg",
        "done",
        Some(&sha256_hex(b"aaaa")),
        None,
    );
    rusqlite::Connection::open(&state)
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES ('download_directory', ?1)",
            [photos.to_str().unwrap()],
        )
        .unwrap();

    let healthy = r#"{"last_sync_at":"2026-12-01T03:00:00Z","last_success_at":"2026-12-01T03:00:00Z","consecutive_failures":0,"last_error":null}"#;
    std::fs::write(data.join("health.json"), healthy).unwrap();
    let assert_health = |failures: u64, problem: &str| {
        let health: serde_json::Value =
            serde_json::from_slice(&std::fs::read(data.join("health.json")).unwrap()).unwrap();
        assert_eq!(health["consecutive_failures"], failures, "{health}");
        let last_error = health["last_error"].as_str().unwrap_or_default();
        assert!(last_error.contains(problem), "{health}");
        assert_eq!(health["last_success_at"], "2026-12-01T03:00:00Z");
        assert_ne!(health["last_sync_at"], "2026-12-01T03:00:00Z");
    };

    // A dry run changes no health.
    run(&["sync", "--dry-run"]).output().unwrap();
    assert_eq!(
        std::fs::read_to_string(data.join("health.json")).unwrap(),
        healthy
    );

    // A one-time sync stops before signing in, with exit status 1.
    let output = run(&["sync"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("is missing, so it looks unmounted: kei has 1 saved copies recorded there"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("Offline fake sync report"),
        "it stops before the sign-in step: {stderr}"
    );
    assert!(!photos.exists(), "startup must not create the folder");
    assert_health(1, "is missing, so it looks unmounted");

    // An empty mount point stops it the same way.
    std::fs::create_dir(&photos).unwrap();
    let output = run(&["sync"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("is empty, so it looks unmounted"),
        "{stderr}"
    );
    assert!(std::fs::read_dir(&photos).unwrap().next().is_none());
    assert_health(2, "is empty, so it looks unmounted");

    // A folder an importer emptied but left its year folder in carries on.
    std::fs::create_dir(photos.join("2024")).unwrap();
    run(&["sync"]).assert().success();
    std::fs::remove_dir(photos.join("2024")).unwrap();
    std::fs::remove_dir(&photos).unwrap();

    // State startup cannot read as this account's is no proof of a new
    // backup: the folder is left for the cycle to check.
    let conn = rusqlite::Connection::open(&state).unwrap();
    conn.execute(
        "UPDATE kv SET value = 'someone-else' WHERE key = 'account_key'",
        [],
    )
    .unwrap();
    let key = sanitize_username(USER);
    run(&["sync"]).assert().success();
    assert!(
        !photos.exists(),
        "unreadable state does not create the folder"
    );
    conn.execute("UPDATE kv SET value = ?1 WHERE key = 'account_key'", [key])
        .unwrap();
    drop(conn);

    run(&["reconcile"]).assert().success();
    assert_eq!(file_state(&state, "2024/a.jpg").0, "pending");
    run(&["sync"]).assert().success();
    assert!(
        photos.is_dir(),
        "with nothing saved there, startup creates it"
    );
}

/// Run a one-time sync that fails with exit status `code` before its first
/// cycle, and return the `health.json` it leaves.
fn health_after_failed_start(
    data: &std::path::Path,
    config: &std::path::Path,
    code: i32,
) -> serde_json::Value {
    let output = clean_cmd()
        .env("ICLOUD_USERNAME", USER)
        .env("KEI_DATA_DIR", data)
        .args(["sync", "--config", config.to_str().unwrap()])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{stderr}");
    let health: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("health.json")).unwrap()).unwrap();
    assert_eq!(
        health.get("last_success_at"),
        Some(&serde_json::Value::Null),
        "{health}"
    );
    health
}

/// A one-time sync that fails before its first cycle says why in
/// `health.json`: first it cannot create its download folder, then it cannot
/// sign in without a password (#1470).
#[test]
fn a_sync_that_fails_before_its_first_cycle_records_it_in_health() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let config = dir.path().join("config.toml");
    let blocked = dir.path().join("blocked");
    std::fs::write(&blocked, "not a folder").unwrap();
    write_sync_config(&config, blocked.join("photos").to_str().unwrap());
    let health = health_after_failed_start(&data, &config, 1);
    assert_eq!(health["consecutive_failures"], 1, "{health}");
    let last_error = health["last_error"].as_str().unwrap();
    assert!(
        last_error.starts_with("Could not create the download folder"),
        "{last_error}"
    );

    write_sync_config(&config, dir.path().join("photos").to_str().unwrap());
    let health = health_after_failed_start(&data, &config, 3);
    assert_eq!(health["consecutive_failures"], 2, "{health}");
    let last_error = health["last_error"].as_str().unwrap();
    assert!(last_error.contains("password"), "{last_error}");
}

/// A second kei started in watch mode while the service runs fails, because
/// the service has the HTTP port. The service's `health.json` stays as it is.
#[test]
fn a_run_that_fails_beside_another_kei_leaves_its_health_alone() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let healthy = r#"{"last_sync_at":"2026-12-01T03:00:00Z","last_success_at":"2026-12-01T03:00:00Z","consecutive_failures":0,"last_error":null}"#;
    std::fs::write(data.join("health.json"), healthy).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "config_version = 2\n[download]\ndirectory = {}\n[watch]\ninterval = 3600\n\
             [server]\nbind = \"127.0.0.1\"\nport = {}\n",
            crate::common::toml_string(dir.path().join("photos").to_str().unwrap()),
            port.local_addr().unwrap().port(),
        ),
    )
    .unwrap();
    let run = || {
        let output = clean_cmd()
            .env("ICLOUD_USERNAME", USER)
            .env("KEI_DATA_DIR", &data)
            .args(["sync", "--config", config.to_str().unwrap()])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("/healthz server"), "{stderr}");
        std::fs::read_to_string(data.join("health.json")).unwrap()
    };

    let lock = data.join(format!("{}.lock", sanitize_username(USER)));
    let service = std::fs::File::create(lock).unwrap();
    assert!(fs4::fs_std::FileExt::try_lock_exclusive(&service).unwrap());
    assert_eq!(run(), healthy);

    fs4::fs_std::FileExt::unlock(&service).unwrap();
    let health: serde_json::Value = serde_json::from_str(&run()).unwrap();
    assert_eq!(health["consecutive_failures"], 1, "{health}");
}
