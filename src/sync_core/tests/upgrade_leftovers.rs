//! Upgrade leftovers and copies of photos deleted in iCloud.

use super::*;

/// #1146: a photo the previous release saved only by date is saved again in
/// its album's folder. The date copy is kept, and listed as a leftover until
/// the list is dismissed.
#[tokio::test]
async fn upgrade_leftovers_are_listed_until_dismissed() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum,
        )],
    )
    .await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(
        sorted_files(&photos),
        ["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"]
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    assert!(state.list_imported().await.unwrap().is_empty());
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    let state = h.state().await;
    let leftovers = upgrade::leftovers_on_disk(&state, Some(&photos))
        .await
        .unwrap();
    assert_eq!(leftovers.len(), 1);
    assert_eq!(leftovers[0].path, "2023/IMG_0001.JPG");
    assert_eq!(state.forget_leftovers().await.unwrap(), 1);
    assert!(state.list_leftovers().await.unwrap().is_empty());
    assert_eq!(h.file("2023/IMG_0001.JPG"), Some(jpeg("one")));
}

/// The download folder goes away after a full cycle and before the upgrade
/// cleanup runs, or comes back as an empty mount point. The cleanup waits:
/// the previous state file stays and no carried-over file is forgotten.
/// Once the folder is back, the cleanup lists the leftover.
#[tokio::test]
async fn contract_upgrade_cleanup_requires_validated_state_waits_for_an_unmounted_folder() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum,
        )],
    )
    .await;
    let report = h.run().await;
    assert!(upgrade::cycle_allows_cleanup(&report), "{report:?}");
    let legacy = h.root.path().join("state.db");
    let state = h.state().await;

    let away = photos.with_file_name("unmounted");
    std::fs::rename(&photos, &away).unwrap();
    assert!(
        upgrade::finish(&state, &photos, &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
    std::fs::create_dir(&photos).unwrap();
    assert!(
        upgrade::finish(&state, &photos, &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
    assert!(legacy.exists(), "the previous state file stays");
    assert_eq!(state.list_imported().await.unwrap().len(), 1);
    assert!(state.list_leftovers().await.unwrap().is_empty());

    std::fs::remove_dir(&photos).unwrap();
    std::fs::rename(&away, &photos).unwrap();
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert!(finished.removed_previous);
    assert_eq!(finished.leftovers, 1);
    assert!(!legacy.exists());
    assert_eq!(state.list_leftovers().await.unwrap().len(), 1);
}

/// #1146 review: a leftover the user has removed is no longer listed.
#[tokio::test]
async fn a_removed_leftover_is_no_longer_listed() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip"));
    let recorded =
        saved_album_photos(&h, &[(1, &["AL"], &["2023"]), (2, &["AL"], &["2023"])]).await;
    let copies: Vec<_> = recorded
        .iter()
        .map(|(zone, id, path, bytes, checksum)| {
            (
                *zone,
                id.as_str(),
                path.clone(),
                bytes.clone(),
                checksum.clone(),
            )
        })
        .collect();
    upgrade_from(&h, &copies).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let photos = h.photos();
    let state = h.state().await;
    assert_eq!(
        upgrade::finish(&state, &photos, &h.zone_names())
            .await
            .unwrap()
            .unwrap()
            .leftovers,
        2
    );
    std::fs::remove_file(photos.join("2023/IMG_0001.JPG")).unwrap();
    let listed: Vec<String> = upgrade::leftovers_on_disk(&state, Some(&photos))
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect();
    assert_eq!(listed, ["2023/IMG_0002.JPG"]);
    // Without a known folder the recorded list stands.
    assert_eq!(
        upgrade::leftovers_on_disk(&state, None)
            .await
            .unwrap()
            .len(),
        2
    );
}

/// #1166: beta.4 gave a photo deleted in iCloud no placement, so the copy
/// the previous release saved was never taken over: beta.4 dropped it when
/// its cleanup ran, and later `main` builds before #1174 made it a leftover.
/// The copy is kept as a row that is not wanted, the upgrade leaves no
/// leftover, and restoring the photo in iCloud wants the same copy again
/// without downloading it.
#[tokio::test]
async fn an_upgrade_keeps_the_copy_of_a_photo_deleted_in_icloud() {
    let h = Harness::new().await;
    let gone = h.master("M1", "IMG_0001.JPG", &jpeg("gone")).await;
    let gone_checksum = checksum_of(&gone);
    h.push(gone);
    h.push(deleted(asset("A1", "M1")));
    let kept = h.master("M2", "IMG_0002.JPG", &jpeg("kept")).await;
    let kept_checksum = checksum_of(&kept);
    h.push(kept);
    h.push(asset("A2", "M2"));
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("gone")),
            ("2023/IMG_0002.JPG", jpeg("kept")),
        ],
    );
    let photos = h.photos();
    let report = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                jpeg("gone"),
                gone_checksum,
            ),
            (
                "PrimarySync",
                "A2",
                photos.join("2023/IMG_0002.JPG"),
                jpeg("kept"),
                kept_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(report.imported, 2);
    let before = snapshot(&photos);
    let requests = media_requests(&h).await;

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(downloads(&first), 0);
    assert_eq!(first.completeness.done, 1, "only the live photo is wanted");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let state = h.state().await;
    assert!(state.list_imported().await.unwrap().is_empty());
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    let deletions = state.deletions().await.unwrap();
    assert_eq!(deletions.len(), 1, "{deletions:?}");
    assert_eq!(deletions[0].name, "A1");
    drop(state);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");

    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(quiet.zones[0].plan.linked, 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );

    // Restored from Recently Deleted: the kept copy is wanted again as it is.
    h.push(asset("A1", "M1"));
    let restored = h.run().await;
    assert!(restored.complete(), "{restored:?}");
    assert_eq!(downloads(&restored), 0);
    assert_eq!(restored.completeness.done, 2);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            true
        )
    );
    assert_eq!(media_requests(&h).await, requests, "nothing downloaded");
    assert_eq!(snapshot(&photos), before);
}

/// #1166: the reported copies were in the Hidden smart folder. A photo that
/// is both hidden and deleted is in no smart folder but Recently Deleted,
/// so its copy in the Hidden folder is kept under that folder's key.
#[tokio::test]
async fn an_upgrade_keeps_the_hidden_folder_copy_of_a_deleted_hidden_photo() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: ["Hidden".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let record = h.master("M1", "IMG_0001.HEIC", &jpeg("hidden")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}, "isHidden": {"value": 1}}),
    ));
    write_files(&h, &[("Hidden/IMG_0001.HEIC", jpeg("hidden"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("Hidden/IMG_0001.HEIC"),
            jpeg("hidden"),
            checksum,
        )],
    )
    .await;
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "Hidden/IMG_0001.HEIC".into(),
            "smart:Hidden".into(),
            state::FileState::Done,
            false
        )
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&photos), before);
}

/// #1266: a photo iCloud has expunged, such as the Live Photo from #1044, is
/// never listed again, so nothing takes over the copies the previous release
/// recorded for it. They wait while the upgrade is pending, then the first
/// cleanup lists them as leftovers, as it does a deleted photo's copy in a
/// folder kei would not place it in. While the copies wait, a new photo with
/// the expunged still's name and size is saved under another name. No file
/// is moved or changed.
#[tokio::test]
async fn an_upgrade_lists_the_copies_of_expunged_photos_as_leftovers() {
    let h = Harness::new().await;
    let moved = h.master("M4", "IMG_0004.JPG", &jpeg("moved")).await;
    let moved_checksum = checksum_of(&moved);
    h.push(moved);
    h.push(deleted(asset("A4", "M4")));
    // Not the expunged photo: another photo with the same name and size.
    assert_eq!(jpeg("other").len(), jpeg("three").len());
    let newer = h.master("M5", "IMG_0003.JPG", &jpeg("other")).await;
    h.push(newer);
    h.push(asset("A5", "M5"));
    let files = [
        ("2023/IMG_0003.JPG", jpeg("three")),
        ("2023/IMG_0003.MOV", mov("three")),
        ("Old/IMG_0004.JPG", jpeg("moved")),
    ];
    write_files(&h, &files);
    let photos = h.photos();
    let recorded: Vec<_> = [
        ("A3", "expunged"),
        ("A3", "expunged"),
        ("A4", &moved_checksum),
    ]
    .iter()
    .zip(&files)
    .map(|((id, checksum), (path, bytes))| {
        (
            "PrimarySync",
            *id,
            photos.join(path),
            bytes.clone(),
            (*checksum).to_owned(),
        )
    })
    .collect();
    let import = upgrade_from(&h, &recorded).await;
    assert_eq!(import.imported, 3, "{import:?}");
    let before = snapshot(&photos);

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(downloads(&first), 1, "only the new photo is downloaded");
    assert_eq!(first.unselected_imported, 0, "the library is selected");
    let (newer_path, _, _, wanted) = only_row(&h, "A5").await;
    assert!(wanted);
    assert_ne!(newer_path, "2023/IMG_0003.JPG", "the copy keeps its path");
    assert_eq!(h.file(&newer_path), Some(jpeg("other")));

    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 3);
    drop(state);
    // Later cycles leave the leftovers as they are.
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(only_row(&h, "A5").await.0, newer_path);
    let state = h.state().await;
    let leftovers: Vec<String> = upgrade::leftovers_on_disk(&state, Some(&photos))
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect();
    assert_eq!(leftovers, files.map(|(path, _)| path));
    drop(state);
    for (path, unchanged) in &before {
        assert_eq!(snapshot(&photos).get(path), Some(unchanged), "{path}");
    }
}

/// #1166: a state from a `main` build with #1159 but not #1174, whose upgrade
/// already finished, keeps the copies of deleted photos as leftovers, which
/// record no photo. (beta.4 itself kept no leftovers; #1230.) The next cycle
/// gives a leftover back to its deleted photo when it is at the path that photo's
/// copy would have, with the same size, and no other deleted photo claims
/// it. A path two deleted photos could own, or a file whose size differs,
/// stays a leftover. No file is touched, and the check runs once. Only the
/// path and size were matched, so the linked copy is hashed when its photo
/// is restored and wanted again.
#[tokio::test]
async fn leftovers_of_deleted_photos_are_given_back_once() {
    let h = Harness::new().await;
    let one = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(one);
    h.push(deleted(asset("A1", "M1")));
    // Two deleted photos with the same name and size in the same folder.
    for (asset_name, master) in [("A3", "M3"), ("A4", "M4")] {
        let record = h.master(master, "IMG_0003.JPG", &jpeg("three")).await;
        h.push(record);
        h.push(deleted(asset(asset_name, master)));
    }
    let five = h.master("M5", "IMG_0005.JPG", &jpeg("five")).await;
    h.push(five);
    h.push(deleted(asset("A5", "M5")));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.completeness.done, 0);

    // The state such a build left after its upgrade finished.
    let photos = h.photos();
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("one")),
            ("2023/IMG_0003.JPG", jpeg("three")),
            ("2023/IMG_0005.JPG", jpeg("five, edited")),
        ],
    );
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    for (path, bytes) in [
        ("2023/IMG_0001.JPG", jpeg("one")),
        ("2023/IMG_0003.JPG", jpeg("three")),
        ("2023/IMG_0005.JPG", jpeg("five")),
    ] {
        db.execute(
            "INSERT INTO leftovers (path, zone, rendition, size, sha256)
             VALUES (?1, 'PrimarySync', 'original', ?2, ?3)",
            rusqlite::params![path, bytes.len() as i64, sha256_hex(&bytes)],
        )
        .unwrap();
    }
    drop(db);
    let before = snapshot(&photos);
    let requests = media_requests(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.linked, 1);
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Adopt,
            false
        )
    );
    let state = h.state().await;
    let row = &state.files_for_asset("PrimarySync", "A1").await.unwrap()[0];
    assert_eq!(row.sha256, None, "nothing hashed while not wanted");
    for unlinked in ["A3", "A4", "A5"] {
        assert!(
            state
                .files_for_asset("PrimarySync", unlinked)
                .await
                .unwrap()
                .is_empty()
        );
    }
    let left: Vec<String> = state
        .list_leftovers()
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect();
    assert_eq!(left, ["2023/IMG_0003.JPG", "2023/IMG_0005.JPG"]);
    assert_eq!(
        state.get_kv("leftovers_linked").await.unwrap().as_deref(),
        Some("1")
    );
    drop(state);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].plan.linked, 0);
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(media_requests(&h).await, requests);
    assert_eq!(snapshot(&photos), before);

    // Restored in iCloud: the linked copy is hashed, not downloaded again.
    h.push(asset("A1", "M1"));
    let restored = h.run().await;
    assert!(restored.complete(), "{restored:?}");
    assert_eq!(downloads(&restored), 0);
    assert_eq!(restored.zones[0].drain.adopted, 1);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            true
        )
    );
    let state = h.state().await;
    let row = &state.files_for_asset("PrimarySync", "A1").await.unwrap()[0];
    assert_eq!(
        row.sha256.as_deref(),
        Some(sha256_hex(&jpeg("one")).as_str())
    );
    drop(state);
    assert_eq!(media_requests(&h).await, requests);
    assert_eq!(snapshot(&photos), before);
}

/// A photo deleted in iCloud after its copy was saved keeps the copy's row,
/// not wanted, and the catalog records the deletion with iCloud's date.
#[tokio::test]
async fn a_photo_deleted_after_its_copy_was_saved_is_recorded_as_deleted() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
    let before = snapshot(&h.photos());

    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}, "dateExpunged": {"value": 1_700_000_000_000_f64}}),
    ));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let deletions = h.state().await.deletions().await.unwrap();
    assert_eq!(deletions.len(), 1, "{deletions:?}");
    assert_eq!(
        deletions[0].deleted_at.map(|date| date.as_second()),
        Some(1_700_000_000)
    );
    assert_eq!(snapshot(&h.photos()), before);
    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1166: under beta.4, a deleted photo was already planned with no copy
/// while its carried-over copy still waited, because the upgrade had not
/// finished. The next cycle plans deleted photos once more and keeps it.
#[tokio::test]
async fn a_deleted_photo_planned_by_beta4_keeps_its_waiting_carried_over_copy() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("gone")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(deleted(asset("A1", "M1")));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("gone"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("gone"),
            checksum.clone(),
        )],
    )
    .await;
    assert!(h.run().await.complete());

    // The state beta.4 left: no row, the copy still carried over, nothing
    // marked for planning, and no record of planning deleted photos again.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute("DELETE FROM files WHERE asset = 'A1'", [])
        .unwrap();
    db.execute(
        "INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum)
         VALUES ('2023/IMG_0001.JPG', 'PrimarySync', 'A1', 'original', ?1, ?2, ?3)",
        rusqlite::params![
            jpeg("gone").len() as i64,
            sha256_hex(&jpeg("gone")),
            checksum
        ],
    )
    .unwrap();
    db.execute("DELETE FROM kv WHERE key = 'deleted_copies_rule'", [])
        .unwrap();
    db.execute("UPDATE assets SET dirty = 0", []).unwrap();
    drop(db);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let quiet = h.run().await;
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&photos), before);
}

/// Seed a leftover the way an upgrade on a `main` build with #1159 but not
/// #1174 recorded it.
fn seed_leftover(h: &Harness, path: &str, zone: &str, bytes: &[u8]) {
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute(
        "INSERT INTO leftovers (path, zone, rendition, size, sha256)
         VALUES (?1, ?2, 'original', ?3, ?4)",
        rusqlite::params![path, zone, bytes.len() as i64, sha256_hex(bytes)],
    )
    .unwrap();
}

/// #1166 review: while a deleted photo cannot be placed yet, here because
/// its master record has not arrived, no leftover is linked and the check
/// is not marked done, since that photo could claim a path too. Once the
/// master arrives, both leftovers are linked.
#[tokio::test]
async fn leftovers_wait_while_a_deleted_photo_cannot_be_placed() {
    let h = Harness::new().await;
    let one = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(one);
    h.push(deleted(asset("A1", "M1")));
    h.push(deleted(asset("A2", "M2")));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("one")),
            ("2023/IMG_0002.JPG", jpeg("two")),
        ],
    );
    seed_leftover(&h, "2023/IMG_0001.JPG", "PrimarySync", &jpeg("one"));
    seed_leftover(&h, "2023/IMG_0002.JPG", "PrimarySync", &jpeg("two"));
    let before = snapshot(&h.photos());

    let waiting = h.run().await;
    assert_eq!(waiting.zones[0].plan.linked, 0);
    let state = h.state().await;
    assert!(state.get_kv("leftovers_linked").await.unwrap().is_none());
    assert_eq!(state.list_leftovers().await.unwrap().len(), 2);
    drop(state);

    let two = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(two);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].plan.linked, 2);
    assert_eq!(downloads(&report), 0);
    for (asset_name, path) in [("A1", "2023/IMG_0001.JPG"), ("A2", "2023/IMG_0002.JPG")] {
        assert_eq!(
            only_row(&h, asset_name).await,
            (path.into(), String::new(), state::FileState::Adopt, false)
        );
    }
    let state = h.state().await;
    assert!(state.list_leftovers().await.unwrap().is_empty());
    drop(state);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].plan.linked, 0);
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1166 review: an older release could record a Shared Library photo's
/// copy under the personal library (#1146), so such a leftover names the
/// wrong zone. The leftover is still given back to the deleted Shared
/// Library photo, under that photo's zone.
#[tokio::test]
async fn a_leftover_recorded_under_another_zone_is_given_back() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let shared = h.master("MS1", "IMG_0001.JPG", &jpeg("shared")).await;
    h.push_to(SHARED, shared);
    h.push_to(SHARED, deleted(asset("S1", "MS1")));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("shared"))]);
    seed_leftover(&h, "2023/IMG_0001.JPG", "PrimarySync", &jpeg("shared"));
    let before = snapshot(&h.photos());

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let linked: u64 = report.zones.iter().map(|zone| zone.plan.linked).sum();
    assert_eq!(linked, 1);
    let state = h.state().await;
    let rows = state.files_for_asset(SHARED, "S1").await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].path, "2023/IMG_0001.JPG");
    assert!(!rows[0].wanted);
    assert!(state.list_leftovers().await.unwrap().is_empty());
    drop(state);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1166 review: while carried-over copies wait, a saved photo deleted in
/// iCloud whose album has no name yet stops being wanted at once. Only the
/// search for its carried-over copies waits; it runs again next cycle.
#[tokio::test]
async fn a_deleted_photo_stops_being_wanted_while_its_album_name_is_unknown() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    // A carried-over copy no photo takes over keeps the upgrade open.
    let other = h.master("M9", "IMG_0009.JPG", &jpeg("nine")).await;
    let other_checksum = checksum_of(&other);
    write_files(&h, &[("old/IMG_0009.JPG", jpeg("nine"))]);
    upgrade_from(
        &h,
        &[(
            "PrimarySync",
            "A9",
            h.photos().join("old/IMG_0009.JPG"),
            jpeg("nine"),
            other_checksum,
        )],
    )
    .await;
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            true
        )
    );
    let before = snapshot(&h.photos());

    // Deleted, and now in an album whose name iCloud has not sent.
    h.push(json!({
        "recordName": "AL", "recordType": "CPLAlbum",
        "fields": {"albumType": {"value": 0}}
    }));
    h.push(member("A1", "AL"));
    h.push(deleted(asset("A1", "M1")));
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 0, "{report:?}");
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    let dirty: i64 = db
        .query_row("SELECT dirty FROM assets WHERE name = 'A1'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(dirty, 1, "planned again next cycle");
    drop(db);

    let again = h.run().await;
    assert_eq!(downloads(&again), 0);
    assert_eq!(
        only_row(&h, "A1").await,
        (
            "2023/IMG_0001.JPG".into(),
            String::new(),
            state::FileState::Done,
            false
        )
    );
    assert_eq!(snapshot(&h.photos()), before);
}
