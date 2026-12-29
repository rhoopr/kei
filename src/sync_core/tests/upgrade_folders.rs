//! Upgrades that keep album folders, including same-named albums and copies filed under another
//! day.

use super::*;

/// #1146: after an upgrade, each album with a shared name keeps the folder
/// the previous release saved its copies in, even when the record-name
/// order would give it another.
#[tokio::test]
async fn an_upgrade_keeps_same_named_albums_in_the_folders_their_copies_are_in() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    let photos = h.photos();
    let mut recorded = Vec::new();
    let mut files = Vec::new();
    // Photo 4 is in both albums and was saved in both folders.
    for (index, albums) in [
        (1, vec!["AL1"]),
        (2, vec!["AL2"]),
        (3, vec!["AL2"]),
        (4, vec!["AL1", "AL2"]),
    ] {
        let name = format!("IMG_000{index}.JPG");
        let bytes = jpeg(&name);
        let record = h.master(&format!("M{index}"), &name, &bytes).await;
        let checksum = checksum_of(&record);
        h.push(record);
        let id = format!("A{index}");
        h.push(asset(&id, &format!("M{index}")));
        for album_name in albums {
            h.push(member(&id, album_name));
            let dir = if album_name == "AL1" {
                "Trip (1)"
            } else {
                "Trip"
            };
            let relative = format!("{dir}/{name}");
            recorded.push((
                id.clone(),
                photos.join(&relative),
                bytes.clone(),
                checksum.clone(),
            ));
            files.push((relative, bytes.clone()));
        }
    }
    let files: Vec<(&str, Vec<u8>)> = files
        .iter()
        .map(|(path, bytes)| (path.as_str(), bytes.clone()))
        .collect();
    write_files(&h, &files);
    let copies: Vec<_> = recorded
        .iter()
        .map(|(id, path, bytes, checksum)| {
            (
                "PrimarySync",
                id.as_str(),
                path.clone(),
                bytes.clone(),
                checksum.clone(),
            )
        })
        .collect();
    assert_eq!(upgrade_from(&h, &copies).await.imported, 5);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 5);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip (1)")),
            ("AL2".into(), folder("Trip")),
        ]
    );
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);
}

/// #1048: a previous-release copy in a folder spelled differently from its
/// album only by case is taken over where it is, not downloaded again under
/// a collision suffix.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_in_a_folder_spelled_by_another_case() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    let recorded = saved_album_photos(&h, &[(1, &["AL1"], &["trip"])]).await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(album_folders(&h).await, [("AL1".into(), folder("Trip"))]);
    assert_eq!(
        row_paths(&h),
        [("A1".to_owned(), "trip/IMG_0001.JPG".to_owned())]
    );
}

/// A photo taken at 2023-11-15 02:00 UTC, `offset` seconds east of UTC, with
/// a copy an earlier release saved in `folder`.
async fn dated_copy(
    h: &Harness,
    index: u32,
    offset: i64,
    folder: &str,
) -> (&'static str, String, PathBuf, Vec<u8>, String) {
    let name = format!("IMG_000{index}.JPG");
    let bytes = jpeg(&name);
    let record = h.master(&format!("M{index}"), &name, &bytes).await;
    let checksum = checksum_of(&record);
    h.push(record);
    let id = format!("A{index}");
    h.push(with_fields(
        asset(&id, &format!("M{index}")),
        json!({"assetDate": {"value": 1_700_013_600_000.0_f64}, "timeZoneOffset": {"value": offset}}),
    ));
    let relative = format!("{folder}/{name}");
    write_files(h, &[(&relative, bytes.clone())]);
    (
        "PrimarySync",
        id,
        h.photos().join(relative),
        bytes,
        checksum,
    )
}

/// #1220: releases before 0.24 dated folders by the machine's clock. A copy
/// they saved for the day before or after the capture date is taken over
/// where it is, not downloaded again into the capture date's folder.
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_filed_under_another_day() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());
    // 21:00 on the 14th in New York, saved under the UTC date.
    let evening = dated_copy(&h, 1, -5 * 3600, "2023/11/15").await;
    // 11:00 on the 15th in Tokyo, saved on a clock west of UTC.
    let morning = dated_copy(&h, 2, 9 * 3600, "2023/11/14").await;
    upgrade_without_downloads(&h, &[evening, morning]).await;
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/11/15/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/11/14/IMG_0002.JPG".to_owned()),
        ]
    );
}

/// #1220: no UTC offset gives a folder two days off, so a copy there is not
/// taken over, and a file the old state did not record is never taken over.
#[tokio::test]
async fn an_upgrade_does_not_take_over_a_copy_beyond_any_time_zone() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m/%d".into());
    let far = dated_copy(&h, 1, -5 * 3600, "2023/11/16").await;
    let unrecorded = dated_copy(&h, 2, -5 * 3600, "2023/11/15").await;
    let (zone, id, path, bytes, checksum) = far;
    upgrade_from(&h, &[(zone, &id, path, bytes, checksum)]).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 2);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/11/14/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/11/14/IMG_0002.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/11/15/IMG_0002.JPG"), Some(unrecorded.3));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1, "the copy two days off is left over");
}

/// #1048: two albums whose names differ only by Unicode form, which an
/// earlier release saved in two folders, keep both folders: the download
/// folder lists both spellings, so they are separate on this storage.
///
/// Not built for macOS: APFS ignores Unicode form, so both spellings open
/// one folder there and the two folders this test needs cannot exist. For
/// the same reason it does nothing on other storage that ignores Unicode
/// form, such as case-folded ext4.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn an_upgrade_keeps_albums_whose_folders_differ_only_by_unicode_form_apart() {
    let h = Harness::new().await;
    if !crate::test_helpers::keeps_spellings_apart(&h.photos(), "Caf\u{e9}", "Cafe\u{301}") {
        return;
    }
    h.push(album("AL1", "Caf\u{e9}"));
    h.push(album("AL2", "Cafe\u{301}"));
    let recorded = saved_album_photos(
        &h,
        &[
            (1, &["AL1"], &["Caf\u{e9}"]),
            (2, &["AL2"], &["Cafe\u{301}"]),
        ],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Caf\u{e9}")),
            ("AL2".into(), folder("Cafe\u{301}")),
        ]
    );
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "Caf\u{e9}/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "Cafe\u{301}/IMG_0002.JPG".to_owned()),
        ]
    );
    // A new photo in the second album goes to its folder.
    let record = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(record);
    h.push(asset("A3", "M3"));
    h.push(member("A3", "AL2"));
    let report = h.run().await;
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(h.file("Cafe\u{301}/IMG_0003.JPG"), Some(jpeg("three")));
}

/// #1146: beta.4 fixed two same-named albums to one folder. kei reports it
/// and keeps placing both albums' copies there rather than moving any.
#[tokio::test]
async fn albums_that_already_share_a_folder_are_reported_and_left_alone() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    // The state as beta.4 left it: the second album fixed to the same folder.
    let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
    db.execute(
        "UPDATE albums SET folder = '[\"Trip\"]' WHERE name = 'AL2'",
        [],
    )
    .unwrap();
    drop(db);

    let record = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.shared_album_folders, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["Trip/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_eq!(
        plan::shared_album_folders(&h.state().await, Some(&h.photos()))
            .await
            .unwrap(),
        [(vec!["Trip".to_owned()], 2)]
    );

    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.shared_album_folders, 1);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1469: albums whose names differ only by case, which an earlier release
/// saved in two folders, share no folder on storage that keeps them apart.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn albums_in_folders_that_differ_only_by_case_are_not_reported_as_shared() {
    let h = Harness::new().await;
    if !crate::test_helpers::keeps_spellings_apart(&h.photos(), "Trip", "trip") {
        return;
    }
    *h.tweak.lock().unwrap() =
        Some(|config| config.paths.folder_structure_albums = "{album}/%Y".into());
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "trip"));
    let recorded = saved_album_photos(
        &h,
        &[(1, &["AL1"], &["Trip/2023"]), (2, &["AL2"], &["trip/2023"])],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("trip")),
        ]
    );
    let shared = |directory| {
        let h = &h;
        async move {
            plan::shared_album_folders(&h.state().await, directory)
                .await
                .unwrap()
        }
    };
    let photos = h.photos();
    let gone = h.root.path().join("gone");
    assert_eq!(shared(Some(&photos)).await, []);
    // The drive is not mounted, or no folder is known: nothing is claimed.
    assert_eq!(shared(Some(&gone)).await, []);
    assert_eq!(shared(None).await, []);
    assert_eq!(h.run().await.shared_album_folders, 0);

    // A third album an earlier beta fixed to the first one's folder does
    // share it, and the second still does not.
    h.push(album("AL3", "Trip"));
    h.run().await;
    edit_state(
        &h,
        "UPDATE albums SET folder = '[\"Trip\"]' WHERE name = 'AL3'",
        [],
    );
    assert_eq!(shared(Some(&photos)).await, [(vec!["Trip".to_owned()], 2)]);
    assert_eq!(h.run().await.shared_album_folders, 1);

    // The second one's copies are recorded in the first one's folder: they
    // are mixed, whatever the disk would keep apart.
    edit_state(
        &h,
        "UPDATE files SET path = 'Trip' || substr(path, 5) WHERE album = 'AL2'",
        [],
    );
    assert_eq!(shared(Some(&photos)).await, [(vec!["Trip".to_owned()], 3)]);
}

/// The other side of #1469: storage that ignores case has one folder for
/// both names, which an earlier beta filled from both albums.
#[cfg(any(target_os = "macos", windows))]
#[tokio::test]
async fn albums_in_one_folder_under_two_spellings_are_reported_as_shared() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "trip"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(record);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL1"));
    assert!(h.run().await.complete());
    if !h.photos().join("trip").exists() {
        return;
    }
    edit_state(
        &h,
        "UPDATE albums SET folder = '[\"trip\"]' WHERE name = 'AL2'",
        [],
    );
    let record = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(record);
    h.push(asset("A2", "M2"));
    h.push(member("A2", "AL2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.shared_album_folders, 1);
}

/// Upgrade from `recorded`, run a cycle and finish the upgrade, then run
/// again. Neither cycle may download or change a file.
async fn upgrade_without_downloads(
    h: &Harness,
    recorded: &[(&'static str, String, PathBuf, Vec<u8>, String)],
) {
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
    assert_eq!(upgrade_from(h, &copies).await.imported, copies.len() as u64);
    let photos = h.photos();
    let before = snapshot(&photos);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, copies.len() as u64);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&photos), before);
}

/// #1146 review: the other album with the name is gone, so this one has no
/// rival, yet its copies are in `Trip (1)/`.
#[tokio::test]
async fn an_upgrade_keeps_a_lone_album_in_the_numbered_folder_its_copies_are_in() {
    let h = Harness::new().await;
    h.push(album("AL2", "Trip"));
    let recorded = saved_album_photos(
        &h,
        &[(1, &["AL2"], &["Trip (1)"]), (2, &["AL2"], &["Trip (1)"])],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [("AL2".into(), folder("Trip (1)"))]
    );
}

/// #1146 review: copies of a nested album with the same name do not count
/// for the top-level album, even when they outnumber its own.
#[tokio::test]
async fn an_upgrade_does_not_count_a_nested_album_s_copies_for_its_namesake() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL2", "Trip"));
    h.push(album_folder("F", "Europe"));
    h.push(inside(album("AL3", "Trip"), "F"));
    let recorded = saved_album_photos(
        &h,
        &[
            (1, &["AL1", "AL3"], &["Trip (1)", "Europe/Trip"]),
            (2, &["AL1", "AL3"], &["Trip (1)", "Europe/Trip"]),
            (3, &["AL1", "AL3"], &["Trip (1)", "Europe/Trip"]),
            (4, &["AL2"], &["Trip"]),
        ],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    let folders = album_folders(&h).await;
    assert!(
        folders.contains(&("AL1".into(), folder("Trip (1)"))),
        "{folders:?}"
    );
    assert!(
        folders.contains(&("AL2".into(), folder("Trip"))),
        "{folders:?}"
    );
    assert!(
        folders.contains(&("AL3".into(), Some(vec!["Europe".into(), "Trip".into()]))),
        "{folders:?}"
    );
}

/// #1146 review: the previous release numbered past the albums that are
/// left, because the others were deleted since.
#[tokio::test]
async fn an_upgrade_keeps_an_album_in_a_high_numbered_folder() {
    let h = Harness::new().await;
    h.push(album("AL1", "Trip"));
    h.push(album("AL5", "Trip"));
    let recorded = saved_album_photos(
        &h,
        &[(1, &["AL1"], &["Trip"]), (2, &["AL5"], &["Trip (5)"])],
    )
    .await;
    upgrade_without_downloads(&h, &recorded).await;
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL5".into(), folder("Trip (5)")),
        ]
    );
}

/// #1146 review: an album named like a numbered variant keeps its name, and
/// the second `Trip` takes the next number instead.
#[tokio::test]
async fn an_album_named_like_a_numbered_folder_keeps_its_name() {
    let h = Harness::new().await;
    for (album_name, title, index) in [
        ("AL1", "Trip", 1),
        ("AL2", "Trip", 2),
        ("AL3", "Trip (1)", 3),
    ] {
        h.push(album(album_name, title));
        let file = format!("IMG_000{index}.JPG");
        let record = h.master(&format!("M{index}"), &file, &jpeg(&file)).await;
        h.push(record);
        h.push(asset(&format!("A{index}"), &format!("M{index}")));
        h.push(member(&format!("A{index}"), album_name));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("Trip (2)")),
            ("AL3".into(), folder("Trip (1)")),
        ]
    );
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}
