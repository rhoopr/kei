//! `kei reset state` keeps the saved copies, the account and the leftover list.

use super::*;

/// #1168: after `kei reset state`, a copy an earlier sync saved under a
/// collision suffix is taken over by its photo once the plain name is free,
/// instead of being downloaded again.
#[tokio::test]
async fn a_reset_takes_over_a_copy_saved_under_a_collision_suffix() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
    let second = jpeg("a second photo with the same name");
    let record = h.master("M2", "IMG_0001.JPG", &second).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let suffixed = format!("2023/IMG_0001-{}.JPG", second.len());
    assert_eq!(
        sorted_files(&h.photos()),
        [suffixed.as_str(), "2023/IMG_0001.JPG"]
    );

    // The photo under the plain name goes away, in iCloud and on disk.
    h.push(purged("A1"));
    std::fs::remove_file(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(
        reset.carried, 1,
        "the removed plain-name copy is not carried"
    );
    assert_eq!(reset.leftovers, 0);
    let before = snapshot(&h.photos());
    h.take_positions();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        h.take_positions().first(),
        Some(&None),
        "the reset forgot the saved position, so the zone is listed from the start"
    );
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(
        snapshot(&h.photos()),
        before,
        "no file was added or changed"
    );
    let state = h.state().await;
    let row = state.file_at(&suffixed).await.unwrap().unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256.as_deref(), Some(sha256_hex(&second).as_str()));
    assert!(state.file_at("2023/IMG_0001.JPG").await.unwrap().is_none());
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert!(!finished.removed_previous);
    assert_eq!(finished.leftovers, 0, "the plain-name file is gone");
    assert!(
        upgrade::finish(&state, &h.photos(), &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168: `kei reset state` separates albums beta.4 put in one folder. The
/// album with more copies there keeps it, the other is downloaded into its
/// own folder, and its copies in the shared folder are listed as leftovers.
#[tokio::test]
async fn a_reset_splits_a_shared_album_folder_and_lists_what_moved_as_leftovers() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    for index in [1, 3] {
        let name = format!("IMG_000{index}.JPG");
        let record = h.master(&format!("M{index}"), &name, &jpeg(&name)).await;
        h.push(record);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
        h.push(member(&format!("A{index}"), "AL1"));
    }
    assert!(h.run().await.complete());
    // The state as beta.4 left it: the second album fixed to the same folder.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute(
        "UPDATE albums SET folder = '[\"Trip\"]' WHERE name = 'AL2'",
        [],
    )
    .unwrap();
    drop(db);
    let record = h.master("M2", "IMG_0002.JPG", &jpeg("IMG_0002.JPG")).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL2"));
    let report = h.run().await;
    assert_eq!(report.shared_album_folders, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "Trip/IMG_0001.JPG",
            "Trip/IMG_0002.JPG",
            "Trip/IMG_0003.JPG"
        ]
    );

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 3);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.completeness.done, 3);
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("Trip (1)")),
        ]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "Trip (1)/IMG_0002.JPG",
            "Trip/IMG_0001.JPG",
            "Trip/IMG_0002.JPG",
            "Trip/IMG_0003.JPG"
        ]
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    let leftovers = upgrade::leftovers_on_disk(&state, Some(&h.photos()))
        .await
        .unwrap();
    assert_eq!(
        leftovers,
        [state::Leftover {
            path: "Trip/IMG_0002.JPG".into(),
            size: u64::try_from(jpeg("IMG_0002.JPG").len()).unwrap(),
            temporary: false,
        }]
    );
    drop(state);

    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168: a reset keeps the copy of a photo deleted in iCloud with its
/// photo, not wanted, instead of listing the file as a leftover.
#[tokio::test]
async fn a_reset_keeps_the_copy_of_a_photo_deleted_in_icloud() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
    h.push(deleted(asset("A1", "M1")));
    assert!(h.run().await.complete());
    let kept = (
        "2023/IMG_0001.JPG".into(),
        String::new(),
        state::FileState::Done,
        false,
    );
    assert_eq!(only_row(&h, "A1").await, kept);
    let before = snapshot(&h.photos());

    assert_eq!(reset_state(&h, &owner).await, (0, 1));
    assert_eq!(only_row(&h, "A1").await, kept, "kept before any sync");
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(only_row(&h, "A1").await, kept);
    assert_eq!(leftovers_after_cleanup(&h).await, [""; 0]);
    assert_eq!(snapshot(&h.photos()), before);

    // Recovered from Recently Deleted: the photo takes its copy back.
    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    let (path, _, file_state, wanted) = only_row(&h, "A1").await;
    assert_eq!(path, "2023/IMG_0001.JPG");
    assert_eq!((file_state, wanted), (state::FileState::Done, true));
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1485: a reset forgets an album iCloud no longer sends. Its photo is saved
/// once more outside albums, and the album copy becomes a leftover, as after
/// an upgrade.
#[tokio::test]
async fn a_reset_saves_a_photo_again_when_icloud_no_longer_sends_its_album() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    saved_in_an_album(&h).await;
    no_longer_listed(&h, "PrimarySync", &["AL"]);
    assert_eq!(reset_state(&h, &owner).await, (1, 0));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"]
    );
    assert_eq!(leftovers_after_cleanup(&h).await, ["Trip/IMG_0001.JPG"]);
    assert_eq!(downloads(&h.run().await), 0);
}

/// The photo `A1`, saved only in the folder of the album `AL`.
async fn saved_in_an_album(h: &Harness) {
    h.push(album("AL", "Trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));
    assert!(h.run().await.complete());
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_0001.JPG"]);
}

/// iCloud removes `names` for good and no longer lists them, not even as
/// removed: a listing from the start says nothing about them.
fn no_longer_listed(h: &Harness, zone: &str, names: &[&str]) {
    let mut world = h.world.0.lock().unwrap();
    let log = if zone == "PrimarySync" {
        &mut world.log
    } else {
        world.other_logs.get_mut(zone).unwrap()
    };
    log.retain(|record| !names.contains(&record["recordName"].as_str().unwrap()));
}

/// Reset the state, naming how many copies wait for the next sync and how
/// many of deleted photos stay on record.
async fn reset_state(h: &Harness, owner: &AccountOwner) -> (u64, u64) {
    let location = harness_location(h);
    let reset = upgrade::reset(&location, owner, None, reset_lock(&location))
        .await
        .unwrap();
    (reset.carried, reset.deleted)
}

/// Finish the reset as the runner does after a full listing, and list the
/// leftovers.
async fn leftovers_after_cleanup(h: &Harness) -> Vec<String> {
    let state = h.state().await;
    upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap();
    upgrade::leftovers_on_disk(&state, Some(&h.photos()))
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect()
}

/// #1479: the copy of a photo iCloud removed for good can be the last one.
/// It stays on record as a deleted photo's through any number of resets,
/// while the old copy of a photo that left an album becomes a leftover.
#[tokio::test]
async fn a_reset_keeps_the_copy_of_a_photo_icloud_removed_for_good() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    h.push(album("AL", "Trip"));
    for index in [1, 2] {
        let name = format!("IMG_000{index}.JPG");
        let record = h.master(&format!("M{index}"), &name, &jpeg(&name)).await;
        h.push(record);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
        h.push(member(&format!("A{index}"), "AL"));
    }
    assert!(h.run().await.complete());
    // A1 is deleted, then removed for good. A2 leaves the album.
    h.push(deleted(asset("A1", "M1")));
    assert!(h.run().await.complete());
    h.push(purged("A1"));
    h.push(purged("M1"));
    h.push(deleted(member("A2", "AL")));
    assert!(h.run().await.complete());
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0002.JPG",
            "Trip/IMG_0001.JPG",
            "Trip/IMG_0002.JPG"
        ]
    );
    let kept = only_row(&h, "A1").await;
    assert_eq!(
        kept,
        (
            "Trip/IMG_0001.JPG".into(),
            "AL".into(),
            state::FileState::Done,
            false
        )
    );
    let recorded = row_at(&h, "Trip/IMG_0001.JPG").await;
    let before = snapshot(&h.photos());

    no_longer_listed(&h, "PrimarySync", &["A1", "M1"]);
    assert_eq!(reset_state(&h, &owner).await, (2, 1));
    // A second reset before any sync loses nothing either.
    assert_eq!(reset_state(&h, &owner).await, (2, 1));
    for round in 0..2 {
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(downloads(&report), 0);
        assert_eq!(leftovers_after_cleanup(&h).await, ["Trip/IMG_0002.JPG"]);
        assert_eq!(only_row(&h, "A1").await, kept);
        let row = row_at(&h, "Trip/IMG_0001.JPG").await;
        assert_eq!(
            (row.sha256, row.size),
            (recorded.sha256.clone(), recorded.size)
        );
        assert_eq!(deleted_names(&h).await, ["A1"]);
        assert_eq!(snapshot(&h.photos()), before);
        let quiet = h.run().await;
        assert_eq!(downloads(&quiet), 0);
        assert_eq!(quiet.completeness.done, 1);
        if round == 0 {
            assert_eq!(reset_state(&h, &owner).await, (1, 1));
        }
    }
}

/// #1479: a photo moved to the Shared Library and deleted there. Its
/// personal copy stays a deleted photo's, also when the shared photo's own
/// copy is gone and only the linked record says so.
#[tokio::test]
async fn a_reset_keeps_the_copy_of_a_photo_deleted_in_the_shared_library() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    h.zones.lock().unwrap().push(SHARED.into());
    let record = h.master("MS1", "IMG_S1.JPG", &jpeg("shared")).await;
    h.push_to(SHARED, record);
    h.push_to(SHARED, asset("S1", "MS1"));
    h.push(super::selection::stand_in("A1", "S1"));
    assert!(h.run().await.complete());
    h.push_to(SHARED, purged("S1"));
    assert!(h.run().await.complete());
    assert_eq!(deleted_names(&h).await, ["A1", "S1"]);
    let copies = row_paths(&h);
    let [personal, shared] = &copies[..] else {
        panic!("{copies:?}");
    };

    // The personal library still lists its stand-in: only the linked photo's
    // record says that the photo is gone.
    no_longer_listed(&h, SHARED, &["S1", "MS1"]);
    assert_eq!(reset_state(&h, &owner).await, (0, 2));
    assert_eq!(row_paths(&h), copies);
    std::fs::remove_file(h.photos().join(&shared.1)).unwrap();
    assert_eq!(reset_state(&h, &owner).await, (0, 1));
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(leftovers_after_cleanup(&h).await, [""; 0]);
    assert_eq!(deleted_names(&h).await, ["A1", "S1"]);
    assert_eq!(row_paths(&h), std::slice::from_ref(personal));
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1479: with the Recently Deleted folder selected, a deleted photo also has
/// a copy there. iCloud removes the photo for good before the reset's next
/// sync, so no listing says so. As without a reset, both copies stay on
/// record and neither is wanted, so one that was owed is not owed forever.
#[tokio::test]
async fn a_reset_stops_wanting_the_recently_deleted_folders_copy_of_a_removed_photo() {
    for owed in [false, true] {
        let h = Harness::new().await;
        let owner = account("reset@example.invalid");
        let copies = recently_deleted_photo(&h, &owner).await;
        if owed {
            edit_state(
                &h,
                "UPDATE files SET state = 'pending' WHERE wanted = 1",
                [],
            );
        }
        let before = snapshot(&h.photos());

        no_longer_listed(&h, "PrimarySync", &["A1", "M1"]);
        assert_eq!(reset_state(&h, &owner).await, (0, 2));
        assert_eq!(deleted_names(&h).await, ["A1"]);
        for _ in 0..2 {
            let report = h.run().await;
            assert!(report.complete(), "owed {owed}: {report:?}");
            assert_eq!(downloads(&report), 0);
            assert_eq!(report.completeness.done, 0, "no copy is wanted");
            assert_eq!(leftovers_after_cleanup(&h).await, [""; 0]);
            assert_eq!(row_paths(&h), copies);
            assert_eq!(deleted_names(&h).await, ["A1"]);
            assert_eq!(snapshot(&h.photos()), before);
        }
    }
}

/// #1479: a photo still in Recently Deleted after a reset is listed as such,
/// so the folder's copy stays wanted.
#[tokio::test]
async fn a_reset_still_wants_the_recently_deleted_folders_copy_of_a_listed_photo() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    let copies = recently_deleted_photo(&h, &owner).await;
    let before = snapshot(&h.photos());

    assert_eq!(reset_state(&h, &owner).await, (0, 2));
    for _ in 0..2 {
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(downloads(&report), 0);
        assert_eq!(report.completeness.done, 1, "the folder's copy is wanted");
        assert_eq!(leftovers_after_cleanup(&h).await, [""; 0]);
        assert_eq!(row_paths(&h), copies);
        assert_eq!(deleted_names(&h).await, ["A1"]);
        assert_eq!(snapshot(&h.photos()), before);
    }
}

/// Save photo A1, then delete it with the Recently Deleted folder selected.
/// Returns its two copies, as [`row_paths`] does.
async fn recently_deleted_photo(h: &Harness, owner: &AccountOwner) -> Vec<(String, String)> {
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: ["Recently Deleted".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    saved_photo(h, owner).await;
    h.push(deleted(asset("A1", "M1")));
    assert!(h.run().await.complete());
    let copies = row_paths(h);
    assert_eq!(copies.len(), 2, "{copies:?}");
    copies
}

/// #1479: a deleted photo's copy the user edited stays marked as edited, and
/// one whose file the user removed is forgotten, as for any other copy.
#[tokio::test]
async fn a_reset_keeps_an_edited_copy_of_a_deleted_photo_and_forgets_a_removed_one() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let record = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    assert!(h.run().await.complete());
    for name in ["A1", "A2"] {
        h.push(purged(name));
    }
    assert!(h.run().await.complete());
    let edited = b"edited by hand, another size".to_vec();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &edited).unwrap();
    edit_state(
        &h,
        "UPDATE files SET state = 'modified', may_replace = 0 WHERE asset = 'A1'",
        [],
    );
    std::fs::remove_file(h.photos().join("2023/IMG_0002.JPG")).unwrap();

    no_longer_listed(&h, "PrimarySync", &["A1", "M1", "A2", "M2"]);
    assert_eq!(reset_state(&h, &owner).await, (0, 1));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(leftovers_after_cleanup(&h).await, [""; 0]);
    assert_eq!(deleted_names(&h).await, ["A1"]);
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Modified);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one"))));
    assert!(!row.may_replace, "kei may still not replace it");
    assert_eq!(h.file("2023/IMG_0001.JPG"), Some(edited));
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
}

/// #1168: a reset keeps the account binding, the recorded download folder
/// and the leftover list, and forgets everything iCloud reported.
#[tokio::test]
async fn a_reset_keeps_the_account_the_folder_and_the_leftover_list() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let state = h.state().await;
    let saved = state.saved_copies().await.unwrap().len();
    assert!(saved > 0);
    let leftover = state::LeftoverRecord {
        path: "2022/IMG_0009.JPG".into(),
        zone: "PrimarySync".into(),
        rendition: "original".into(),
        size: 9,
        sha256: None,
    };
    // A leftover a copy has claimed since is that copy's file.
    let claimed = state::LeftoverRecord {
        path: state.saved_copies().await.unwrap()[0].path.clone(),
        ..leftover.clone()
    };
    state
        .insert_leftovers(vec![leftover.clone(), claimed])
        .await
        .unwrap();
    let directory = recorded_directory(&state).await.unwrap();
    assert!(directory.is_some());
    state.close().await.unwrap();

    let location = harness_location(&h);
    let reset = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap();
    assert_eq!(reset.carried, u64::try_from(saved).unwrap());
    assert_eq!(reset.leftovers, 1);
    assert!(!h.root.path().join("state.sync.db.resetting").exists());

    let state = h.state().await;
    access::check(&state, &owner).await.unwrap();
    assert!(
        access::check(&state, &account("other@example.invalid"))
            .await
            .is_err()
    );
    assert_eq!(recorded_directory(&state).await.unwrap(), directory);
    assert_eq!(state.leftover_records().await.unwrap(), [leftover]);
    assert!(state.zones().await.unwrap().is_empty());
    assert!(state.albums().await.unwrap().is_empty());
    assert!(state.list_files(&[]).await.unwrap().is_empty());
    assert_eq!(state.list_imported().await.unwrap().len(), saved);
}

/// #1168: a reset refuses state that belongs to another account and leaves
/// it as it was.
#[tokio::test]
async fn a_reset_refuses_another_accounts_state() {
    let h = Harness::new().await;
    bind_harness(&h, &account("mine@example.invalid")).await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let before = h.state().await.list_files(&[]).await.unwrap();
    assert!(!before.is_empty());
    let error = upgrade::reset(
        &harness_location(&h),
        &account("other@example.invalid"),
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("belongs to a different Apple ID"),
        "{error:#}"
    );
    let state = h.state().await;
    assert_eq!(state.list_files(&[]).await.unwrap(), before);
    assert!(!state.zones().await.unwrap().is_empty());
    assert!(!h.root.path().join("state.sync.db.resetting").exists());
}

/// #1168: when only a previous release's state exists, a reset reads its
/// copies against the download folder. Without one it changes nothing,
/// rather than lose the list of saved files.
#[tokio::test]
async fn a_reset_of_a_previous_releases_state_keeps_its_copies_when_it_can_read_them() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    let photos = h.photos();
    let bytes = jpeg("one");
    let record = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001-old.JPG", bytes.clone())]);
    let location = harness_location(&h);
    legacy_copies(
        &location.legacy,
        &owner,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001-old.JPG"),
            bytes.clone(),
            checksum.clone(),
        )],
    );

    let reset = upgrade::reset(&location, &owner, Some(&photos), reset_lock(&location))
        .await
        .unwrap();
    assert_eq!(reset.carried, 1);
    assert!(!location.legacy.exists());
    let before = snapshot(&photos);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);

    // Without a download folder the old copies cannot be read.
    std::fs::remove_file(&location.current).unwrap();
    legacy_copies(
        &location.legacy,
        &owner,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001-old.JPG"),
            bytes,
            checksum,
        )],
    );
    let legacy_before = std::fs::read(&location.legacy).unwrap();
    let error = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("[download].directory"),
        "{error:#}"
    );
    assert_eq!(std::fs::read(&location.legacy).unwrap(), legacy_before);
    assert!(!location.current.exists());
}

/// A one-photo library, saved once, with its state bound to `owner`.
async fn saved_photo(h: &Harness, owner: &AccountOwner) {
    bind_harness(h, owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
}

/// #1479: a deleted photo's copy can be the only one on record, and no sync
/// expects its file. A reset with the folder unmounted keeps the record too,
/// and one whose folder the user emptied on purpose has a way through.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_reset_keeps_the_only_copy_of_a_deleted_photo()
 {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    h.push(purged("A1"));
    assert!(h.run().await.complete());
    no_longer_listed(&h, "PrimarySync", &["A1", "M1"]);
    let location = harness_location(&h);
    let refused = async || {
        let error = upgrade::reset(&location, &owner, None, reset_lock(&location))
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("1 saved cop"), "{error}");
        assert!(
            error.contains("put any other file in the folder"),
            "{error}"
        );
        assert!(!error.contains("kei reconcile"), "{error}");
        assert_eq!(deleted_names(&h).await, ["A1"]);
        error
    };
    let away = h.photos().with_file_name("unmounted");

    // Before the first reset, and before a later one.
    for _ in 0..2 {
        std::fs::rename(h.photos(), &away).unwrap();
        assert!(refused().await.contains("is missing"));
        std::fs::create_dir(h.photos()).unwrap();
        assert!(refused().await.contains("is empty"));
        std::fs::remove_dir(h.photos()).unwrap();
        std::fs::rename(&away, h.photos()).unwrap();
        assert_eq!(reset_state(&h, &owner).await, (0, 1));
    }

    std::fs::remove_dir_all(h.photos().join("2023")).unwrap();
    assert!(refused().await.contains("is empty"));
    std::fs::write(h.photos().join("note.txt"), "emptied").unwrap();
    assert_eq!(reset_state(&h, &owner).await, (0, 0));
}

/// `kei reset state` right after a stopped metadata write forgets the
/// write's temporary file, which stays beside the photo. The photo is
/// carried over and not downloaded again.
#[tokio::test]
async fn a_reset_leaves_a_stopped_writes_temporary_file() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    let temp = reset_ready_with_a_temp_receipt(&h, &owner).await;
    let before = snapshot(&h.photos());

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    assert_eq!(snapshot(&h.photos()), before);
    assert!(temp.exists());
    assert_eq!(row_at(&h, "2023/IMG_0001.JPG").await.meta_temp, None);
}

/// A copy saved by a reset-ready state, with the receipt a run killed after
/// preparing a metadata rewrite left for `2023/.kei-metadata-999-0.kei-part`,
/// the dot name v0.30 gave these files (#1403).
async fn reset_ready_with_a_temp_receipt(h: &Harness, owner: &AccountOwner) -> PathBuf {
    saved_photo(h, owner).await;
    let temp_rel = "2023/.kei-metadata-999-0.kei-part";
    let temp = h.photos().join(temp_rel);
    let prepared = [jpeg("one"), b"prepared by a killed run".to_vec()].concat();
    std::fs::write(&temp, &prepared).unwrap();
    let receipt = json!({
        "path": temp_rel,
        "written": {"sha256": sha256_hex(&prepared)},
    });
    edit_state(
        h,
        "UPDATE files SET pending_sha = ?1, pending_fields = '{}', meta_temp = ?2",
        rusqlite::params![sha256_hex(&prepared), receipt.to_string()],
    );
    temp
}

/// Where a replacement of `2023/IMG_0001.JPG` moves the old file aside on a
/// filesystem that cannot swap two files.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn moved_aside(h: &Harness) -> PathBuf {
    use sha2::Digest as _;
    let digest = format!("{:x}", sha2::Sha256::digest(b"IMG_0001.JPG"));
    h.photos()
        .join("2023")
        .join(format!(".kei-moved-aside-{digest}"))
}

/// A run killed while it replaced a photo on a filesystem that cannot swap
/// two files left the photo moved aside, with nothing at its path. The reset
/// puts it back, so the photo is carried over and not forgotten.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_reset_puts_back_a_photo_a_stopped_replacement_moved_aside() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    reset_ready_with_a_temp_receipt(&h, &owner).await;
    std::fs::rename(h.photos().join("2023/IMG_0001.JPG"), moved_aside(&h)).unwrap();

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    assert!(!moved_aside(&h).exists());
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
}

/// #1048 review: files an interrupted replacement left that kei cannot
/// identify, and a folder an earlier kei left, stay through a reset.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_a_reset_keeps_files_it_cannot_identify()
 {
    use sha2::Digest as _;
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    reset_ready_with_a_temp_receipt(&h, &owner).await;
    let digest = format!("{:x}", sha2::Sha256::digest(b"IMG_0001.JPG"));
    let journal = h
        .photos()
        .join("2023")
        .join(format!(".kei-replace-{digest}"));
    std::fs::write(moved_aside(&h), b"not kei's").unwrap();
    std::fs::create_dir(&journal).unwrap();
    std::fs::write(journal.join("original"), b"earlier").unwrap();
    upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(moved_aside(&h)).unwrap(), b"not kei's");
    assert_eq!(std::fs::read(journal.join("original")).unwrap(), b"earlier");
}

/// #1168 review: an embedded metadata write changes a copy's size. Through
/// a reset the copy is still its photo's, with the bytes and fields kei
/// recorded, instead of being downloaded again under a suffixed name.
#[tokio::test]
async fn a_reset_takes_over_a_copy_kei_wrote_metadata_into() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let written = [jpeg("one"), b"-with-metadata".to_vec()].concat();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &written).unwrap();
    edit_state(
        &h,
        "UPDATE files SET sha256 = ?1, meta_fields = ?2, meta_hash = 'payload'",
        rusqlite::params![sha256_hex(&written), r#"{"title":"Trip"}"#],
    );

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        snapshot(&h.photos()),
        before,
        "no file was added or changed"
    );
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&written)));
    assert_eq!(
        metadata_record(&h, "2023/IMG_0001.JPG"),
        (
            Some(r#"{"title":"Trip"}"#.to_owned()),
            Some("payload".to_owned())
        )
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168 review: kei published a metadata write and stopped before
/// recording it. The reset records those bytes as kei's, as the metadata
/// pass would, so the copy is not later taken for a local edit.
#[tokio::test]
async fn a_reset_records_a_write_kei_published_but_did_not_record() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let written = [jpeg("one"), b"-with-metadata".to_vec()].concat();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &written).unwrap();
    edit_state(
        &h,
        "UPDATE files SET pending_sha = ?1, pending_fields = ?2",
        rusqlite::params![sha256_hex(&written), r#"{"title":"Trip"}"#],
    );

    upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&written)));
    assert_eq!(row.pending_sha, None);
    assert_eq!(
        metadata_record(&h, "2023/IMG_0001.JPG").0.as_deref(),
        Some(r#"{"title":"Trip"}"#)
    );
}

/// #1168 review: a copy still owed a new iCloud version comes back owed
/// through a reset. The new version replaces it in place, since the file
/// still holds the bytes kei recorded, rather than landing beside it.
#[tokio::test]
async fn a_reset_keeps_a_copy_owed_a_new_version_owed() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one, edited")).await;
    h.push(record);
    fn adopt_only(config: &mut CoreConfig) {
        config.transfer = Transfer::AdoptOnly;
    }
    *h.tweak.lock().unwrap() = Some(adopt_only);
    h.run().await;
    *h.tweak.lock().unwrap() = None;
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Pending);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one"))));

    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one, edited"));
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one, edited"))));
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1168 review: a locally modified copy stays its photo's copy through a
/// reset and is kept as it is, marked locally modified again, with no
/// second copy beside it.
#[tokio::test]
async fn a_reset_keeps_a_locally_modified_copy_and_its_edits() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    saved_photo(&h, &owner).await;
    let edited = b"edited by hand, another size".to_vec();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &edited).unwrap();
    edit_state(&h, "UPDATE files SET state = 'modified'", []);

    upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), edited);
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, state::FileState::Modified);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one"))));
    let before = snapshot(&h.photos());
    h.run().await;
    assert_eq!(snapshot(&h.photos()), before);
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
}

/// #1168 review: a reset during an upgrade removes the previous release's
/// state file, and its schema backups wait for the first cycle that lists
/// every zone, as after an upgrade.
#[tokio::test]
async fn a_reset_during_an_upgrade_leaves_the_backups_for_the_first_full_listing() {
    let h = Harness::new().await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    upgrade_from(&h, &[]).await;
    let location = harness_location(&h);
    let bundle = h.root.path().join(".kei-schema-backup-reset");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join("state.db"), b"snapshot").unwrap();
    std::fs::write(
        bundle.join("manifest.json"),
        json!({"database_path_display": std::path::absolute(&location.legacy).unwrap().display().to_string()})
            .to_string(),
    )
    .unwrap();

    upgrade::reset(
        &location,
        &account("upgrade@example.invalid"),
        None,
        reset_lock(&location),
    )
    .await
    .unwrap();
    assert!(!location.legacy.exists());
    assert!(bundle.exists(), "backups wait for a full listing");
    assert!(h.run().await.complete());
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert!(finished.removed_previous);
    assert!(!bundle.exists());
}

/// `kei reset state` keeps only the saved copies whose file it finds. With
/// the download folder unmounted it would find none, forget every copy, and
/// the next sync would download the library again. It stops instead and
/// changes nothing; once the share is back, the reset keeps the copy.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_reset_with_the_folder_unmounted_changes_nothing()
 {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());
    let location = harness_location(&h);
    let away = h.photos().with_file_name("unmounted");
    std::fs::rename(h.photos(), &away).unwrap();

    let error = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap_err();
    let error = format!("{error:#}");
    assert!(error.contains("is missing"), "{error}");
    assert!(error.contains("1 saved cop"), "{error}");
    assert!(
        error.contains("The state database was not changed."),
        "{error}"
    );
    // An empty mount point is stopped the same way.
    std::fs::create_dir(h.photos()).unwrap();
    let error = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("is empty"), "{error:#}");
    let state = h.state().await;
    assert_eq!(
        state
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .unwrap()
            .state,
        state::FileState::Done,
        "the saved copy is still recorded"
    );
    assert!(state.zones().await.unwrap().len() == 1, "nothing was reset");
    state.close().await.unwrap();

    // The share is back: the reset keeps the copy for the next sync.
    std::fs::remove_dir(h.photos()).unwrap();
    std::fs::rename(&away, h.photos()).unwrap();
    let reset = upgrade::reset(&location, &owner, None, reset_lock(&location))
        .await
        .unwrap();
    assert_eq!(reset.carried, 1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
}
