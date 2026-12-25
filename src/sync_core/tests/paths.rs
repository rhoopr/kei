//! Path choice: primary naming, live photos, distinct and folded names, and the planning
//! fingerprint.

use super::*;

#[tokio::test]
async fn primary_naming_hands_the_plain_name_to_the_edit_and_back() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("original")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.run().await;
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    let mtime = |relative: &str| {
        std::fs::metadata(h.photos().join(relative))
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    };
    let first = mtime("2023/IMG_0001.JPG");
    assert!(
        (first - CAPTURED_MS / 1000.0).abs() < 2.0,
        "the first copy's time is {first}, not the capture time {}",
        CAPTURED_MS / 1000.0
    );

    // Edited on a device: the plain name takes the edit and the original
    // is kept beside it.
    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit one")).await;
    h.push(edited);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("edit one"));
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
    // Scanners see the plain name change; the original keeps its capture time.
    assert!(mtime("2023/IMG_0001.JPG") > CAPTURED_MS / 1000.0 + 86_400.0);
    let original = mtime("2023/IMG_0001_original.JPG");
    assert!(
        (original - CAPTURED_MS / 1000.0).abs() < 2.0,
        "the original's time is {original}, not the capture time {}",
        CAPTURED_MS / 1000.0
    );

    // Edited again: only the plain name changes.
    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit two")).await;
    h.push(edited);
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("edit two"));

    // Reverted: the plain name holds the original again, and the copy
    // beside it stays.
    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001_original.JPG"]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("original"));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()).len(), 2);

    // Edited again after a local change to the plain name: the local file
    // is kept and reported, and the original beside it is reused.
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), jpeg("changed here")).unwrap();
    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit three")).await;
    h.push(edited);
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("changed here"));
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
}

/// A Live Photo in album `AL`: master `M1` with still and motion; the asset
/// optionally carries an edit of both.
async fn live_photo(h: &Harness, edit: Option<(&[u8], &[u8])>) {
    let mut master = h.master("M1", "IMG_0001.JPG", &jpeg("still")).await;
    master["fields"]["resOriginalVidComplRes"] = served_resource(h, "M1-mov", &mov("motion")).await;
    master["fields"]["resOriginalVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
    h.push(master);
    let mut record = asset("A1", "M1");
    if let Some((still, motion)) = edit {
        record["fields"]["resJPEGFullRes"] = served_resource(h, "A1-still", still).await;
        record["fields"]["resJPEGFullFileType"] = json!({"value": "public.jpeg"});
        record["fields"]["resVidComplRes"] = served_resource(h, "A1-mov", motion).await;
        record["fields"]["resVidComplFileType"] = json!({"value": "com.apple.quicktime-movie"});
        record["fields"]["adjustmentType"] = json!({"value": "com.apple.photo"});
    }
    h.push(record);
}

fn contents(h: &Harness) -> Vec<(String, String)> {
    sorted_files(&h.photos())
        .into_iter()
        .map(|f| {
            let bytes = h.file(&f).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            let tag = text.rsplit(['\u{FFFD}', ' ']).next().unwrap_or_default();
            (f, tag.to_owned())
        })
        .collect()
}

#[tokio::test]
async fn a_handover_of_the_plain_name_published_before_a_simulated_crash_is_recorded_as_kei_s_own()
{
    fn primary(config: &mut CoreConfig) {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    }
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(primary);
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("original")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.run().await;

    // Plan the edit without downloading it.
    let edit = jpeg("edit");
    let edited = edited_asset(&h, "A1", "M1", &edit).await;
    h.push(edited);
    *h.tweak.lock().unwrap() = Some(|config| {
        primary(config);
        config.transfer = Transfer::None;
    });
    h.run().await;
    // kei wrote its receipt, published the edit, then stopped.
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    assert_eq!(row.rendition, "adjusted");
    state
        .set_pending(row.id, &sha256_hex(&edit), None)
        .await
        .unwrap();
    drop(state);
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), &edit).unwrap();

    *h.tweak.lock().unwrap() = Some(primary);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), edit);
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.sha256, Some(sha256_hex(&edit)));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn primary_naming_moves_a_live_photos_still_and_motion_together_in_an_album() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    h.push(album("AL", "Trip"));
    live_photo(&h, None).await;
    h.push(member("A1", "AL"));
    h.run().await;
    let pair = |still: &str, motion: &str| {
        [
            ("Trip/IMG_0001.JPG", still),
            ("Trip/IMG_0001.MOV", motion),
            ("Trip/IMG_0001_original.JPG", "still"),
            ("Trip/IMG_0001_original.MOV", "motion"),
        ]
        .map(|(path, tag)| (path.to_owned(), tag.to_owned()))
        .to_vec()
    };
    assert_eq!(
        contents(&h),
        pair("still", "motion")[..2].to_vec(),
        "no edit: plain names hold the originals"
    );

    live_photo(&h, Some((&jpeg("stilledit"), &mov("motionedit")))).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(contents(&h), pair("stilledit", "motionedit"));

    live_photo(&h, None).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(contents(&h), pair("still", "motion"));

    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(contents(&h), pair("still", "motion"));
}

#[tokio::test]
async fn photos_with_one_name_planned_together_get_distinct_paths() {
    let h = Harness::new().await;
    // Three photos named alike on one day, planned in one batch; two have
    // the same size, so the size suffix collides too.
    for (asset_name, master, bytes) in [
        ("A1", "M1", jpeg("one")),
        ("A2", "M2", jpeg("two")),
        ("A3", "M3", jpeg("three")),
    ] {
        let record = h.master(master, "IMG_0001.JPG", &bytes).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 3);
    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 3, "{files:?}");
    let mut contents: Vec<Vec<u8>> = files.iter().map(|f| h.file(f).unwrap()).collect();
    contents.sort();
    let mut expected = vec![jpeg("one"), jpeg("two"), jpeg("three")];
    expected.sort();
    assert_eq!(contents, expected);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()), files);
}

/// #1146: albums that share a name never share a folder, whatever the case.
#[tokio::test]
async fn albums_with_the_same_name_get_their_own_folders() {
    let h = Harness::new().await;
    for (album_name, title, master, asset_name, file) in [
        ("AL1", "Trip", "M1", "A1", "IMG_0001.JPG"),
        ("AL2", "Trip", "M2", "A2", "IMG_0002.JPG"),
        ("AL3", "TRIP", "M3", "A3", "IMG_0003.JPG"),
    ] {
        h.push(album(album_name, title));
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        h.push(asset(asset_name, master));
        h.push(member(asset_name, album_name));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "TRIP (2)/IMG_0003.JPG",
            "Trip (1)/IMG_0002.JPG",
            "Trip/IMG_0001.JPG"
        ]
    );
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Trip")),
            ("AL2".into(), folder("Trip (1)")),
            ("AL3".into(), folder("TRIP (2)")),
        ]
    );

    // A new album with the same name, sorting first, takes the next free
    // folder; the fixed ones stay.
    h.push(album("AL0", "Trip"));
    let record = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(record);
    h.push(asset("A4", "M4"));
    h.push(member("A4", "AL0"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert!(h.file("Trip (3)/IMG_0004.JPG").is_some());
    assert_eq!(
        album_folders(&h).await[0],
        ("AL0".into(), folder("Trip (3)"))
    );

    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// #1048: albums whose names differ only by Unicode form, or only by case
/// as before, never share a folder: storage that ignores either would mix
/// their copies.
#[tokio::test]
async fn albums_whose_names_differ_only_by_unicode_form_or_case_get_their_own_folders() {
    let h = Harness::new().await;
    for (album_name, title, master, asset_name, file) in [
        ("AL1", "Caf\u{e9}", "M1", "A1", "IMG_0001.JPG"),
        ("AL2", "Cafe\u{301}", "M2", "A2", "IMG_0002.JPG"),
        ("AL3", "CAF\u{c9}", "M3", "A3", "IMG_0003.JPG"),
    ] {
        h.push(album(album_name, title));
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        h.push(asset(asset_name, master));
        h.push(member(asset_name, album_name));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.shared_album_folders, 0);
    assert_eq!(
        album_folders(&h).await,
        [
            ("AL1".into(), folder("Caf\u{e9}")),
            ("AL2".into(), folder("Cafe\u{301} (1)")),
            ("AL3".into(), folder("CAF\u{c9} (2)")),
        ]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "CAF\u{c9} (2)/IMG_0003.JPG",
            "Cafe\u{301} (1)/IMG_0002.JPG",
            "Caf\u{e9}/IMG_0001.JPG",
        ]
    );
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// Every saved path's [`paths::path_key`], with how many paths share it.
fn path_key_counts(root: &Path) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for file in sorted_files(root) {
        *counts
            .entry(crate::download::paths::path_key(&file))
            .or_insert(0) += 1;
    }
    counts
}

/// #1048: on case- or normalisation-insensitive storage (APFS, NTFS, SMB
/// shares) two names that differ only by case or Unicode form are one file,
/// so the second photo was adopted with the first one's bytes or failed every
/// cycle. On every platform each new photo now gets a path no other path
/// shares a key with: in one planning batch, and against the saved rows in a
/// later cycle after a restart.
#[tokio::test]
async fn contract_new_paths_never_share_a_folded_name_across_case_and_unicode_form() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.keep_unicode_in_filenames = true);
    // Each file is six bytes, so the size suffix is `-6`. A JPEG gets the
    // `.JPG` extension whatever its name had.
    for (asset_name, master, filename) in [
        ("A1", "M1", "IMG_0001.JPG"),
        ("A2", "M2", "img_0001.jpg"),
        ("A3", "M3", "Caf\u{e9}.jpg"),
        ("A4", "M4", "Cafe\u{301}.jpg"),
    ] {
        let record = h.master(master, filename, &jpeg(asset_name)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 4);
    assert_eq!(report.zones[0].drain.adopted, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/img_0001-6.JPG".to_owned()),
            ("A3".to_owned(), "2023/Caf\u{e9}.JPG".to_owned()),
            ("A4".to_owned(), "2023/Cafe\u{301}-6.JPG".to_owned()),
        ]
    );
    for (path, tag) in [
        ("2023/IMG_0001.JPG", "A1"),
        ("2023/img_0001-6.JPG", "A2"),
        ("2023/Caf\u{e9}.JPG", "A3"),
        ("2023/Cafe\u{301}-6.JPG", "A4"),
    ] {
        assert_eq!(h.file(path), Some(jpeg(tag)), "{path}");
    }
    assert!(path_key_counts(&h.photos()).values().all(|n| *n == 1));

    // A restart, then an unchanged cycle: nothing moves or downloads.
    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(snapshot(&h.photos()), before);

    // A later photo with a third spelling is planned against the saved rows:
    // its name and its size suffix are both taken by key.
    let record = h.master("M5", "Img_0001.Jpg", &jpeg("A5")).await;
    h.push(record);
    h.push(asset("A5", "M5"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    let rows = row_paths(&h);
    let (_, fifth) = rows.iter().find(|(asset, _)| asset == "A5").unwrap();
    assert!(
        fifth.starts_with("2023/Img_0001-") && fifth != "2023/Img_0001-6.JPG",
        "{fifth}"
    );
    assert_eq!(h.file(fifth), Some(jpeg("A5")));
    assert!(path_key_counts(&h.photos()).values().all(|n| *n == 1));
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// #1048: an archive saved on case-sensitive storage by an earlier build can
/// hold two paths that share a key. Paths already chosen never move, so both
/// keep theirs when their photos are planned again; only a new photo must
/// avoid the key.
///
/// Not built for macOS and Windows: their default volumes ignore case, so
/// renaming `img_0001-6.JPG` to `img_0001.JPG` replaces `IMG_0001.JPG` and
/// the two saved paths this test needs cannot both exist there. For the same
/// reason it does nothing on other storage that ignores case, such as
/// case-folded ext4 and SMB shares.
#[cfg(not(any(windows, target_os = "macos")))]
#[tokio::test]
async fn saved_paths_that_already_share_a_folded_name_keep_them() {
    let h = Harness::new().await;
    if !crate::test_helpers::keeps_spellings_apart(&h.photos(), "IMG_0001.JPG", "img_0001.JPG") {
        return;
    }
    for (asset_name, master, filename) in
        [("A1", "M1", "IMG_0001.JPG"), ("A2", "M2", "img_0001.jpg")]
    {
        let record = h.master(master, filename, &jpeg(asset_name)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    assert!(h.run().await.complete());
    // Give A2 the path an earlier build chose for it, as that build saved it.
    std::fs::rename(
        h.photos().join("2023/img_0001-6.JPG"),
        h.photos().join("2023/img_0001.JPG"),
    )
    .unwrap();
    {
        let db = rusqlite::Connection::open(h.root.path().join("state.sync.db")).unwrap();
        db.execute(
            "UPDATE files SET path = '2023/img_0001.JPG', path_key = '2023/img_0001.jpg'
             WHERE asset = 'A2'",
            [],
        )
        .unwrap();
        // Every photo is planned again, as after a config change.
        db.execute("UPDATE assets SET dirty = 1", []).unwrap();
    }
    let saved = snapshot(&h.photos());

    // A third photo with the same name arrives.
    let record = h.master("M3", "IMG_0001.JPG", &jpeg("A3")).await;
    h.push(record);
    h.push(asset("A3", "M3"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.zones[0].drain.adopted, 0);
    let rows = row_paths(&h);
    assert_eq!(rows[0], ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()));
    assert_eq!(rows[1], ("A2".to_owned(), "2023/img_0001.JPG".to_owned()));
    let third = &rows[2].1;
    assert_eq!(h.file(third), Some(jpeg("A3")));
    let after = snapshot(&h.photos());
    for (path, entry) in &saved {
        assert_eq!(after.get(path), Some(entry), "{path}");
    }
    let keys = path_key_counts(&h.photos());
    assert_eq!(keys.get("2023/img_0001.jpg"), Some(&2));
    assert_eq!(keys.get(&crate::download::paths::path_key(third)), Some(&1));

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(snapshot(&h.photos()), after);
    assert_eq!(row_paths(&h), rows);
}

/// The settings the planning fingerprint covers, each away from its default.
fn every_placement_setting_changed(config: &mut CoreConfig) {
    config.paths.folder_structure = "%Y/%m".into();
    config.paths.folder_structure_albums = "Albums/{album}".into();
    config.paths.folder_structure_smart_folders = "Smart/{smart-folder}".into();
    config.paths.media = crate::config::MediaSelection {
        photos: true,
        videos: false,
        live_photos: true,
    };
    config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::CaptureDate(
        jiff::civil::date(2020, 1, 2),
    ));
    config.paths.skip_created_after = Some(crate::config::CreatedDateFilter::Instant(
        jiff::Timestamp::from_second(1_700_000_000).unwrap(),
    ));
    config.paths.live_photo_mode = crate::types::LivePhotoMode::ImageOnly;
    config.paths.live_photo_mov_filename_policy =
        crate::types::LivePhotoMovFilenamePolicy::Original;
    config.paths.edited_naming = crate::types::EditedNaming::Primary;
    config.paths.file_match_policy = crate::types::FileMatchPolicy::NameId7;
    config.paths.keep_unicode_in_filenames = true;
    config.albums = AlbumSelector::Named {
        included: names(&["Trip", "Travel/Paris"]),
        excluded: names(&["Work"]),
    };
    config.smart_folders = crate::selection::SmartFolderSelector::All {
        include_sensitive: true,
        excluded: names(&["Videos"]),
    };
    config.unfiled = false;
}

/// The other variant of each setting the planning fingerprint covers, with
/// names that need escaping.
fn every_other_placement_variant(config: &mut CoreConfig) {
    let directory = PathBuf::from("/Fotos/\"Ana's\" Bibliothèque");
    config.paths.directory = Arc::from(directory.as_path());
    config.directory = directory;
    config.paths.media = crate::config::MediaSelection {
        photos: false,
        videos: true,
        live_photos: false,
    };
    config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::Instant(
        jiff::Timestamp::from_second(1_600_000_000).unwrap(),
    ));
    config.paths.skip_created_after = Some(crate::config::CreatedDateFilter::CaptureDate(
        jiff::civil::date(2024, 12, 31),
    ));
    config.paths.live_photo_mode = crate::types::LivePhotoMode::VideoOnly;
    config.paths.album_name = Some("Trip".into());
    config.paths.library = "SharedSync-0123".into();
    config.albums = AlbumSelector::None;
    config.smart_folders = crate::selection::SmartFolderSelector::Named {
        included: names(&["Favorites", "Tab\there \"quoted\" \\ ü"]),
        excluded: names(&[]),
    };
}

/// The remaining live photo mode, and an album selector that only excludes.
fn remaining_placement_variants(config: &mut CoreConfig) {
    config.paths.live_photo_mode = crate::types::LivePhotoMode::Skip;
    config.albums = AlbumSelector::All {
        excluded: names(&["Screenshots", "Work"]),
    };
    config.smart_folders = crate::selection::SmartFolderSelector::All {
        include_sensitive: false,
        excluded: names(&[]),
    };
}

/// #1304: when the planning fingerprint changes, every user's next sync
/// plans every photo again, which takes minutes on a large library, so it
/// must change only on purpose. The texts are the `Debug` text v0.30 hashed;
/// `plan_fingerprint.rs` now writes it field by field.
///
/// If this fails after a change that leaves placement as it was, such as a
/// renamed or removed field, change `plan_fingerprint.rs` so the text stays
/// as it is here. If a placement rule or setting changed, bump `PLAN_RULES`
/// for a rule, update the text and the hash below, and say in the changelog
/// that the next sync plans every photo again.
#[test]
fn the_planning_fingerprint_changes_only_on_purpose() {
    type Tweak = Option<fn(&mut CoreConfig)>;
    let config = |tweak: Tweak| {
        let directory = PathBuf::from("/photos");
        let mut config = CoreConfig {
            directory: directory.clone(),
            paths: PathDerivationConfig::from_path_fields(
                Arc::from(directory.as_path()),
                resolve_path_derivation_fields(None).unwrap(),
                crate::config::MediaSelection::default(),
            ),
            albums: AlbumSelector::default(),
            smart_folders: crate::selection::SmartFolderSelector::None,
            unfiled: true,
            temp_suffix: ".kei-tmp".into(),
            concurrency: 1,
            retry: RetryConfig {
                max_retries: 0,
                base_delay_secs: 0,
                max_delay_secs: 0,
            },
            transfer: Transfer::All,
            bandwidth: None,
            metadata: None,
            refresh_metadata: false,
            min_free_bytes: 0,
            personality: crate::personality::Mode::Off,
        };
        if let Some(tweak) = tweak {
            tweak(&mut config);
        }
        config
    };
    let pinned: [(Tweak, &str, &str); 4] = [
        (
            None,
            "3|PathDerivationConfig { directory: \"/photos\", folder_structure: \"%Y/%m/%d\", folder_structure_albums: \"{album}\", folder_structure_smart_folders: \"{smart-folder}\", media: MediaSelection { photos: true, videos: true, live_photos: true }, skip_created_before: None, skip_created_after: None, live_photo_mode: Both, live_photo_mov_filename_policy: Suffix, edited_naming: Suffix, file_match_policy: NameSizeDedupWithSuffix, keep_unicode_in_filenames: false, album_name: None, library: \"PrimarySync\" }|All { excluded: {} }|None|true|/photos",
            "31aefb4485e43be7f0f07b720ccc68f8e0b2cfe2a0e46ee70b00c487421bfb89",
        ),
        (
            Some(every_placement_setting_changed),
            "3|PathDerivationConfig { directory: \"/photos\", folder_structure: \"%Y/%m\", folder_structure_albums: \"Albums/{album}\", folder_structure_smart_folders: \"Smart/{smart-folder}\", media: MediaSelection { photos: true, videos: false, live_photos: true }, skip_created_before: Some(CaptureDate(2020-01-02)), skip_created_after: Some(Instant(2023-11-14T22:13:20Z)), live_photo_mode: ImageOnly, live_photo_mov_filename_policy: Original, edited_naming: Primary, file_match_policy: NameId7, keep_unicode_in_filenames: true, album_name: None, library: \"PrimarySync\" }|Named { included: {\"Travel/Paris\", \"Trip\"}, excluded: {\"Work\"} }|All { include_sensitive: true, excluded: {\"Videos\"} }|false|/photos",
            "ce163c4b082593746e5ac448e7116997d585887f7c732db33212dbf7ddfa4ddc",
        ),
        (
            Some(every_other_placement_variant),
            "3|PathDerivationConfig { directory: \"/Fotos/\\\"Ana's\\\" Bibliothèque\", folder_structure: \"%Y/%m/%d\", folder_structure_albums: \"{album}\", folder_structure_smart_folders: \"{smart-folder}\", media: MediaSelection { photos: false, videos: true, live_photos: false }, skip_created_before: Some(Instant(2020-09-13T12:26:40Z)), skip_created_after: Some(CaptureDate(2024-12-31)), live_photo_mode: VideoOnly, live_photo_mov_filename_policy: Suffix, edited_naming: Suffix, file_match_policy: NameSizeDedupWithSuffix, keep_unicode_in_filenames: false, album_name: Some(\"Trip\"), library: \"SharedSync-0123\" }|None|Named { included: {\"Favorites\", \"Tab\\there \\\"quoted\\\" \\\\ ü\"}, excluded: {} }|true|/Fotos/\"Ana's\" Bibliothèque",
            "5133dfdacccdd9be2151c2bbee4a9c75a1c0350798e33621e08c7339d8178d3e",
        ),
        (
            Some(remaining_placement_variants),
            "3|PathDerivationConfig { directory: \"/photos\", folder_structure: \"%Y/%m/%d\", folder_structure_albums: \"{album}\", folder_structure_smart_folders: \"{smart-folder}\", media: MediaSelection { photos: true, videos: true, live_photos: true }, skip_created_before: None, skip_created_after: None, live_photo_mode: Skip, live_photo_mov_filename_policy: Suffix, edited_naming: Suffix, file_match_policy: NameSizeDedupWithSuffix, keep_unicode_in_filenames: false, album_name: None, library: \"PrimarySync\" }|All { excluded: {\"Screenshots\", \"Work\"} }|All { include_sensitive: false, excluded: {} }|true|/photos",
            "bbb7cf5e4f1daa4b2803e982889d1a23648a56092f7786a8e2ef702085cfb895",
        ),
    ];
    for (tweak, text, fingerprint) in pinned {
        let config = config(tweak);
        assert_eq!(config.plan_fingerprint_text(), text);
        assert_eq!(config.plan_fingerprint(), fingerprint);
    }
}

/// A file where kei needs a folder, here one named `2023`, leaves only the
/// photos that go below it waiting. Other photos are planned and saved,
/// the stray file is left as it is, and the waiting photo is saved once
/// the file is gone. On Windows the photo is planned and its download fails.
#[cfg(unix)]
#[tokio::test]
async fn a_file_where_a_folder_goes_leaves_only_its_photos_waiting() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    std::fs::create_dir_all(h.photos()).unwrap();
    std::fs::write(h.photos().join("2023"), b"stray").unwrap();

    for _ in 0..2 {
        let report = h.run().await;
        assert!(report.zones[0].error.is_none(), "{report:?}");
        assert_eq!(report.zones[0].plan.waiting, 1, "{report:?}");
        assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
        assert_eq!(h.file("2023").unwrap(), b"stray");
    }

    std::fs::remove_file(h.photos().join("2023")).unwrap();
    let report = h.run().await;
    assert_eq!(report.zones[0].plan.waiting, 0, "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}
