//! Which photos are saved: albums, unfiled, smart folders, Shared Library stand-ins and date
//! ranges.

use super::*;

fn no_albums(config: &mut CoreConfig) {
    config.albums = AlbumSelector::None;
}

fn all_but_trip(config: &mut CoreConfig) {
    config.albums = AlbumSelector::All {
        excluded: ["Trip".to_owned()].into(),
    };
}

/// With no album selected, a photo in an album is saved with the photos
/// outside albums, as earlier releases did (#1150).
#[tokio::test]
async fn with_no_album_selected_album_photos_are_saved_as_unfiled() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(no_albums);
    library_with_album(&h).await;

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0002.JPG"]
    );
    assert_eq!(h.file("2023/IMG_0002.JPG").unwrap(), jpeg("two"));

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0002.JPG"]
    );
}

/// Only a selected album takes a photo out of the unfiled pass: a photo
/// whose only album is excluded is saved as unfiled, and a photo also in a
/// selected album is saved only there (#1150).
#[tokio::test]
async fn a_photo_only_in_excluded_albums_is_saved_as_unfiled() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(all_but_trip);
    library_with_album(&h).await;
    h.push(album("AH", "Home"));
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    h.push(member("A3", "AL"));
    h.push(member("A3", "AH"));

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 3);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0002.JPG",
            "Home/IMG_0003.JPG"
        ]
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
#[tracing_test::traced_test]
async fn a_photo_in_an_album_without_a_name_is_saved_without_the_album() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::All {
            excluded: Default::default(),
        };
    });
    h.push(nameless_album("AL"));
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
    assert!(logs_contain(
        "Some photos are in an album iCloud did not send in full"
    ));

    // The name arrives: the photo is saved in its album too.
    h.push(album("AL", "Trip"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"]
    );
}

#[tokio::test]
async fn contract_sync_never_deletes_album_paths_are_stable_and_departed_copies_stay() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;

    h.push(album("AL", "Renamed Trip"));
    let m4 = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(m4);
    h.push(asset("A4", "M4"));
    h.push(member("A4", "AL"));
    h.push(purged("A2-IN-AL"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0002.JPG",
            "Trip/IMG_0002.JPG",
            "Trip/IMG_0004.JPG"
        ]
    );
    // The departed copy stays on disk but is no longer owed.
    assert_eq!(report.completeness.done, 3);
    let second = h.run().await;
    assert_eq!(second.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
}

/// A copy that stops being wanted keeps its file, and the user may remove
/// it. When the photo comes back, kei checks for the file and downloads it
/// again if it is gone (#1160).
#[tokio::test]
async fn an_album_copy_wanted_again_after_its_file_was_removed_is_downloaded_again() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(purged("A2-IN-AL"));
    let left = h.run().await;
    assert!(left.complete(), "{left:?}");
    std::fs::remove_file(h.photos().join("Trip/IMG_0002.JPG")).unwrap();
    let before = media_requests(&h).await;

    h.push(member("A2", "AL"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(media_requests(&h).await, before + 1);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
    let state = h.state().await;
    let row = state.file_at("Trip/IMG_0002.JPG").await.unwrap().unwrap();
    assert!(row.wanted);
    assert_eq!(row.state, state::FileState::Done);
    assert!(
        super::missing_saved_copies(&state, &h.photos())
            .await
            .unwrap()
            .is_empty(),
        "nothing is left for reconcile"
    );
    drop(state);

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, before + 1);
}

/// A Live Photo restored from Recently Deleted gets back only the half whose
/// file was removed; the other half is left as it is.
#[tokio::test]
async fn a_restored_live_photo_gets_back_only_the_removed_half() {
    let h = Harness::new().await;
    live_photo_named(&h, "M1", "A1", "IMG_0001.JPG").await;
    h.run().await;
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0001.MOV"]
    );
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isDeleted": {"value": 1}}),
    ));
    let deleted = h.run().await;
    assert_eq!(deleted.completeness.done, 0, "{deleted:?}");
    std::fs::remove_file(h.photos().join("2023/IMG_0001.MOV")).unwrap();
    let still = std::fs::metadata(h.photos().join("2023/IMG_0001.JPG"))
        .unwrap()
        .modified()
        .unwrap();
    let before = media_requests(&h).await;

    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.done, 2);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(media_requests(&h).await, before + 1);
    assert_eq!(h.file("2023/IMG_0001.MOV").unwrap(), mov("M1 motion"));
    assert_eq!(
        std::fs::metadata(h.photos().join("2023/IMG_0001.JPG"))
            .unwrap()
            .modified()
            .unwrap(),
        still,
        "the still was not touched"
    );

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, before + 1);
}

/// A copy whose path cannot be checked when it is wanted again stays saved,
/// so the error does not hold up other downloads in the zone. Windows
/// reports a path below a file as not found, so there the copy is owed.
#[cfg(unix)]
#[tokio::test]
async fn a_copy_wanted_again_at_a_path_that_cannot_be_checked_stays_saved() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(purged("A2-IN-AL"));
    h.run().await;
    // The album folder is replaced by a file, so checking the copy's path
    // fails with "not a directory" rather than "not found".
    std::fs::remove_dir_all(h.photos().join("Trip")).unwrap();
    std::fs::write(h.photos().join("Trip"), b"not a folder").unwrap();

    h.push(member("A2", "AL"));
    let m4 = h.master("M4", "IMG_0004.JPG", &jpeg("four")).await;
    h.push(m4);
    h.push(asset("A4", "M4"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        report.zones[0].drain.downloaded, 1,
        "the new photo still downloads"
    );
    assert_eq!(h.file("2023/IMG_0004.JPG").unwrap(), jpeg("four"));
    let state = h.state().await;
    let row = state.file_at("Trip/IMG_0002.JPG").await.unwrap().unwrap();
    assert!(row.wanted);
    assert_eq!(row.state, state::FileState::Done);
    drop(state);
    assert_eq!(
        h.file("Trip").unwrap(),
        b"not a folder",
        "nothing is replaced"
    );

    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
}

/// An unhidden photo whose file is still there is saved as it was: the check
/// downloads nothing.
#[tokio::test]
async fn an_unhidden_photo_with_its_file_in_place_downloads_nothing() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isHidden": {"value": 1}}),
    ));
    let hidden = h.run().await;
    assert_eq!(hidden.completeness.done, 1, "{hidden:?}");
    assert!(!row_at(&h, "2023/IMG_0001.JPG").await.wanted);
    let before = media_requests(&h).await;

    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.done, 2);
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, before);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}

#[tokio::test]
async fn contract_unknown_provider_identity_remains_pending_until_its_master_arrives() {
    let h = Harness::new().await;
    h.push(asset("A1", "M1"));
    let report = h.run().await;
    assert_eq!(report.zones[0].plan.waiting, 1);
    assert!(sorted_files(&h.photos()).is_empty());

    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    let other = h
        .master("M9", "IMG_0001.JPG", &jpeg("a different photo"))
        .await;
    h.push(other);
    h.push(asset("A9", "M9"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 2);
    assert!(files.contains(&"2023/IMG_0001.JPG".to_owned()));
}

pub(super) fn stand_in(name: &str, target: &str) -> Value {
    json!({
        "recordName": name, "recordType": "CPLAsset",
        "fields": {
            "assetDate": {"value": CAPTURED_MS},
            "isSparsePrivateRecord": {"value": 1, "type": "INT64"},
            "linkedShareRecordName": {"value": target, "type": "STRING"},
            "linkedShareZoneName": {"value": SHARED, "type": "STRING"},
            "linkedShareZoneOwner": {"value": {"recordName": "_owner"}, "type": "REFERENCE"}
        }
    })
}

#[tokio::test]
async fn shared_library_photos_follow_their_personal_library_albums() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    h.push(album("AL", "Trip"));
    h.push(stand_in("P1", "S1"));
    h.push(member("P1", "AL"));
    let s1 = h.master("MS1", "IMG_S1.JPG", &jpeg("shared one")).await;
    h.push_to(SHARED, s1);
    h.push_to(SHARED, asset("S1", "MS1"));
    let s2 = h.master("MS2", "IMG_S2.JPG", &jpeg("shared two")).await;
    h.push_to(SHARED, s2);
    h.push_to(SHARED, asset("S2", "MS2"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_S2.JPG", "Trip/IMG_S1.JPG"]
    );
    assert_eq!(
        report
            .zones
            .iter()
            .map(|zone| zone.plan.waiting)
            .sum::<u64>(),
        0
    );

    // The stand-in leaves the album: its shared photo becomes unfiled and
    // the album copy stays.
    h.push(purged("P1-IN-AL"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_S1.JPG", "2023/IMG_S2.JPG", "Trip/IMG_S1.JPG"]
    );
}

#[tokio::test]
async fn a_shared_photo_with_two_stand_ins_in_one_album_gets_one_album_copy() {
    // Regression for #1145: each stand-in's membership listed the album
    // again, and the second copy broke the files key.
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    h.push(album("AL", "Trip"));
    h.push(stand_in("P1", "S1"));
    h.push(stand_in("P2", "S1"));
    h.push(member("P1", "AL"));
    h.push(member("P2", "AL"));
    let s1 = h.master("MS1", "IMG_S1.JPG", &jpeg("shared one")).await;
    h.push_to(SHARED, s1);
    h.push_to(SHARED, asset("S1", "MS1"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_S1.JPG"]);
    let rows = h.state().await.files_for_asset(SHARED, "S1").await.unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].album.as_str(), rows[0].path.as_str()),
        ("AL", "Trip/IMG_S1.JPG")
    );

    // An unchanged cycle owes nothing and adds no row.
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drained: u64 = report.zones.iter().map(|zone| zone.drain.downloaded).sum();
    assert_eq!(drained, 0);
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_S1.JPG"]);
    assert_eq!(
        h.state()
            .await
            .files_for_asset(SHARED, "S1")
            .await
            .unwrap()
            .len(),
        1
    );

    // One stand-in leaving keeps the photo in the album through the other.
    h.push(purged("P1-IN-AL"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_S1.JPG"]);
}

#[tokio::test]
async fn smart_folders_take_their_photos_out_of_unfiled() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.smart_folders = crate::selection::SmartFolderSelector::Named {
            included: [
                "Favorites".to_owned(),
                "Screenshots".to_owned(),
                "Hidden".to_owned(),
            ]
            .into(),
            excluded: Default::default(),
        };
    });
    for (asset_name, master, file) in [
        ("A1", "M1", "FAV.JPG"),
        ("A2", "M2", "SHOT.JPG"),
        ("A3", "M3", "HIDDEN.JPG"),
        ("A4", "M4", "PLAIN.JPG"),
    ] {
        let record = h.master(master, file, &jpeg(file)).await;
        h.push(record);
        let record = match asset_name {
            "A1" => with_fields(asset("A1", "M1"), json!({"isFavorite": {"value": 1}})),
            "A3" => with_fields(asset("A3", "M3"), json!({"isHidden": {"value": 1}})),
            _ => asset(asset_name, master),
        };
        h.push(record);
    }
    h.world
        .0
        .lock()
        .unwrap()
        .smart
        .insert("SCREENSHOT".into(), vec!["A2".into()]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/PLAIN.JPG",
            "Favorites/FAV.JPG",
            "Hidden/HIDDEN.JPG",
            "Screenshots/SHOT.JPG"
        ]
    );

    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert!(report.complete());

    // Leaving a queried folder makes the photo unfiled; its old copy stays.
    h.world
        .0
        .lock()
        .unwrap()
        .smart
        .insert("SCREENSHOT".into(), Vec::new());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).contains(&"2023/SHOT.JPG".to_owned()));
    assert!(sorted_files(&h.photos()).contains(&"Screenshots/SHOT.JPG".to_owned()));
}

#[tokio::test]
async fn the_date_range_limits_which_photos_are_saved() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::CaptureDate(
            jiff::civil::date(2024, 1, 1),
        ));
    });
    let old = h.master("M1", "OLD.JPG", &jpeg("old")).await;
    h.push(old);
    h.push(asset("A1", "M1"));
    let new = h.master("M2", "NEW.JPG", &jpeg("new")).await;
    h.push(new);
    h.push(with_fields(
        asset("A2", "M2"),
        // 2025-06-15 12:00 UTC: 2025 in every time zone.
        json!({"assetDate": {"value": 1_749_988_800_000.0_f64}}),
    ));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["2025/NEW.JPG"]);

    // Widening the range plans the earlier photo without a new listing.
    *h.tweak.lock().unwrap() = None;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].pages, 1);
    assert_eq!(sorted_files(&h.photos()), ["2023/OLD.JPG", "2025/NEW.JPG"]);
}

/// Syncs one item of each kind, with an edit of the GIF, under `tweak`. Gives
/// the saved files and how many items kei could not tell are photos or videos.
async fn sync_every_type(tweak: fn(&mut CoreConfig)) -> (Vec<String>, u64) {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(tweak);
    for (id, filename, item_type) in [
        ("M1", "PLAIN.JPG", "public.jpeg"),
        ("M2", "FUNNY.GIF", "com.compuserve.gif"),
        ("M3", "SCAN.TIF", "public.tiff"),
        ("M4", "NEW.XYZ", "com.example.new-type"),
        ("M5", "CLIP.MP4", "public.mpeg-4"),
    ] {
        let item_type = json!({"value": item_type});
        h.push(with_fields(
            h.master(id, filename, filename.as_bytes()).await,
            json!({"itemType": item_type, "resOriginalFileType": item_type}),
        ));
        let name = id.replace('M', "A");
        h.push(if id == "M2" {
            edited_asset(&h, &name, id, &jpeg("edit")).await
        } else {
            asset(&name, id)
        });
    }
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    (sorted_files(&h.photos()), report.zones[0].plan.unknown_type)
}

/// #1406: kei took every type it did not know for a video, so leaving out
/// videos also left out GIF and TIFF photos, and their edits were never
/// saved. An item of a type kei does not know is saved whichever of the two
/// is left out.
#[tokio::test]
async fn leaving_out_videos_or_photos_leaves_out_only_what_is_known_to_be_one() {
    let all = [
        "2023/CLIP.MP4",
        "2023/FUNNY.GIF",
        "2023/FUNNY_edited.JPG",
        "2023/NEW.XYZ",
        "2023/PLAIN.JPG",
        "2023/SCAN.TIF",
    ];
    let (saved, unknown) = sync_every_type(|config| config.paths.media.videos = false).await;
    assert_eq!(saved, all[1..]);
    assert_eq!(unknown, 1);

    let (saved, unknown) = sync_every_type(|config| config.paths.media.photos = false).await;
    assert_eq!(saved, ["2023/CLIP.MP4", "2023/NEW.XYZ"]);
    assert_eq!(unknown, 1);

    // With nothing left out, the type decides nothing, so it is not counted.
    let (saved, unknown) = sync_every_type(|_| {}).await;
    assert_eq!(saved, all);
    assert_eq!(unknown, 0);
}

fn modified_secs(path: &Path) -> i64 {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap();
    i64::try_from(
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

#[tokio::test]
async fn an_undated_photo_gets_an_unknown_date_folder_its_download_time_and_passes_date_limits() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.folder_structure = "%Y/%m".into();
        config.paths.skip_created_before = Some(crate::config::CreatedDateFilter::CaptureDate(
            jiff::civil::date(2024, 1, 1),
        ));
        config.paths.skip_created_after = Some(crate::config::CreatedDateFilter::CaptureDate(
            jiff::civil::date(2024, 12, 31),
        ));
    });
    // Dated 2023: left out by the date limits.
    let old = h.master("M1", "OLD.JPG", &jpeg("old")).await;
    h.push(old);
    h.push(asset("A1", "M1"));
    // No capture date: kept by both limits, with no date made up.
    let nodate = h.master("M2", "NODATE.JPG", &jpeg("nodate")).await;
    h.push(nodate);
    h.push(undated("A2", "M2"));

    let started = crate::dates::now_unix_seconds();
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].plan.undated, 1, "{first:?}");
    assert_eq!(first.zones[0].drain.downloaded, 1);
    assert_eq!(sorted_files(&h.photos()), ["unknown-date/NODATE.JPG"]);
    assert_eq!(h.file("unknown-date/NODATE.JPG").unwrap(), jpeg("nodate"));
    // The file keeps its download time rather than 1 Jan 1970.
    let modified = modified_secs(&h.photos().join("unknown-date/NODATE.JPG"));
    assert!(
        modified >= started - 5,
        "modified {modified}, started {started}"
    );
    let row = h
        .state()
        .await
        .file_at("unknown-date/NODATE.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, crate::sync_core::state::FileState::Done);

    // Unchanged: nothing is planned, downloaded or counted again.
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(quiet.zones[0].plan, Default::default(), "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&h.photos()), ["unknown-date/NODATE.JPG"]);
}

#[tokio::test]
async fn an_undated_copy_saved_before_keeps_its_path() {
    let h = Harness::new().await;
    // A literal folder stands in for the 1970 folder of earlier releases.
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "1970".into());
    let nodate = h.master("M1", "NODATE.JPG", &jpeg("nodate")).await;
    h.push(nodate);
    h.push(undated("A1", "M1"));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(sorted_files(&h.photos()), ["1970/NODATE.JPG"]);
    let before = snapshot(&h.photos());

    // With a date template, a re-listed undated photo keeps its saved copy.
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y".into());
    h.push(undated("A1", "M1"));
    let replanned = h.run().await;
    assert!(replanned.complete(), "{replanned:?}");
    assert_eq!(replanned.zones[0].plan.undated, 1, "{replanned:?}");
    assert_eq!(replanned.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), before);

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&h.photos()), before);
}

/// A named album that matches nothing once the library is listed is a
/// mistake in the selection: the sync stops before downloading and says
/// which name, instead of quietly leaving that album's photos out.
#[tokio::test]
async fn a_named_album_that_matches_nothing_stops_the_sync_before_downloading() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::Named {
            included: ["Trip".to_owned(), "Tirp".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let error = run_cycle(
        &h.state().await,
        &h.libraries(),
        &h.config(),
        &reqwest::Client::new(),
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains(r#"Album "Tirp" not found"#), "{message}");
    assert_eq!(
        crate::classify_exit_error(&error).exit_code(),
        1,
        "kei could not run the cycle"
    );
    assert!(!message.contains(r#""Trip""#), "{message}");
    assert!(
        sorted_files(&h.photos()).is_empty(),
        "nothing is downloaded"
    );
    let state = h.state().await;
    assert!(
        state.listed("PrimarySync").await.unwrap(),
        "the listing is kept"
    );
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    drop(state);

    // Fixing the name syncs from the saved listing.
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::Named {
            included: ["Trip".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let pages = h.pages_served();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.pages_served() - pages, 1, "no new listing");
    assert!(sorted_files(&h.photos()).contains(&"Trip/IMG_0002.JPG".to_owned()));
}

/// A named album deleted in iCloud, softly or for good, does not stop the
/// other albums from syncing. A name kei never knew still does.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_deleted_named_album_does_not_stop_the_sync() {
    for deletion in [purged("AL"), deleted(album("AL", "Trip"))] {
        let h = Harness::new().await;
        *h.tweak.lock().unwrap() = Some(|config| {
            config.unfiled = false;
            config.albums = AlbumSelector::Named {
                included: ["Home".to_owned(), "Trip".to_owned()].into(),
                excluded: Default::default(),
            };
        });
        for record in photo_in_album(&h).await {
            h.push(record);
        }
        h.push(album("AL", "Trip"));
        h.push(album("AH", "Home"));
        assert!(h.run().await.complete());

        h.push(deletion);
        let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
        h.push(m2);
        h.push(asset("A2", "M2"));
        h.push(member("A2", "AH"));
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(
            sorted_files(&h.photos()),
            ["Home/IMG_0002.JPG", "Trip/IMG_0001.JPG"]
        );
        assert!(logs_contain(r#"Album "Trip" was deleted in iCloud"#));

        *h.tweak.lock().unwrap() = Some(|config| {
            config.albums = AlbumSelector::Named {
                included: ["Tirp".to_owned(), "Trip".to_owned()].into(),
                excluded: Default::default(),
            };
        });
        let error = run_cycle(
            &h.state().await,
            &h.libraries(),
            &h.config(),
            &reqwest::Client::new(),
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(r#"Album "Tirp" not found"#), "{message}");
    }
}

/// While an album's name is unknown the check waits: the missing name may
/// be that album's.
#[tokio::test]
async fn a_named_album_is_not_reported_missing_while_an_album_name_is_unknown() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.push(nameless_album("NAMELESS"));
    *h.tweak.lock().unwrap() = Some(|config| {
        config.albums = AlbumSelector::Named {
            included: ["Elsewhere".to_owned()].into(),
            excluded: Default::default(),
        };
    });
    let report = h.run().await;
    assert!(report.zones[0].error.is_none(), "{report:?}");
}

#[tokio::test]
async fn stand_ins_for_an_unselected_shared_library_are_counted() {
    let h = Harness::new().await;
    h.push(stand_in("P1", "S1"));
    h.push(stand_in("P2", "S2"));
    // A stand-in without a readable link names no library, so it is counted
    // apart, whether or not the Shared Library is selected.
    let mut unlinked = stand_in("P3", "S3");
    unlinked["fields"] = json!({
        "assetDate": {"value": CAPTURED_MS},
        "isSparsePrivateRecord": {"value": 1, "type": "INT64"}
    });
    h.push(unlinked);
    let report = h.run().await;
    assert_eq!(
        (report.unselected_shared, report.unlinked_stand_ins),
        (2, 1)
    );
    assert!(sorted_files(&h.photos()).is_empty());

    h.zones.lock().unwrap().push(SHARED.into());
    let report = h.run().await;
    assert_eq!(
        (report.unselected_shared, report.unlinked_stand_ins),
        (0, 1)
    );
}

/// #1457: a photo saved from the personal library and then moved to the
/// Shared Library keeps its copy, not wanted. Once the photo is deleted, that
/// copy may be the last one, so it is recorded as a deleted photo's. While
/// the photo is still in iCloud it is not.
#[tokio::test]
async fn a_copy_of_a_photo_moved_to_the_shared_library_and_deleted_is_recorded_as_deleted() {
    let h = Harness::new().await;
    for (master, name, asset_name) in [("M1", "IMG_1.JPG", "A1"), ("M2", "IMG_2.JPG", "A2")] {
        let record = h.master(master, name, &jpeg(name)).await;
        h.push(record);
        h.push(asset(asset_name, master));
    }
    assert!(h.run().await.complete());

    h.push(stand_in("A1", "S1"));
    h.push(stand_in("A2", "S2"));
    h.run().await;
    assert!(!only_row(&h, "A1").await.3, "the copy is not wanted");
    assert!(deleted_names(&h).await.is_empty());

    // The Shared Library is not selected: only the stand-in says so.
    h.push(purged("A1"));
    h.run().await;
    assert_eq!(deleted_names(&h).await, ["A1"]);

    // It is selected: the linked photo decides.
    h.zones.lock().unwrap().push(SHARED.into());
    let record = h.master("MS2", "IMG_S2.JPG", &jpeg("shared")).await;
    h.push_to(SHARED, record);
    h.push_to(SHARED, asset("S2", "MS2"));
    h.push(purged("A2"));
    h.run().await;
    assert_eq!(deleted_names(&h).await, ["A1"]);
    h.push_to(SHARED, purged("S2"));
    h.run().await;
    assert_eq!(deleted_names(&h).await, ["A1", "A2", "S2"]);
}

/// A slash in an album's name is part of the name, not a folder of its own.
#[tokio::test]
async fn an_album_with_a_slash_in_its_name_is_one_folder() {
    let h = Harness::new().await;
    h.push(album("AL", "Trip/2024"));
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(member("A1", "AL"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip_2024/IMG_0001.JPG"]);
}

/// A selected library iCloud cannot serve, such as one it lists with an
/// error, is named and keeps the backup incomplete. The other library's
/// photos are still saved, and nothing is lost once the library is back.
#[tokio::test]
async fn an_unreadable_library_is_named_and_leaves_the_backup_incomplete() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let m1 = h.master("M1", "IMG_1.JPG", &jpeg("one")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());

    h.world.0.lock().unwrap().feed_fails_in = Some(SHARED.into());
    let m2 = h.master("M2", "IMG_2.JPG", &jpeg("two")).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    let s1 = h.master("MS1", "SHARED1.JPG", &jpeg("shared")).await;
    h.push_to(SHARED, s1);
    h.push_to(SHARED, asset("S1", "MS1"));
    let report = h.run().await;
    let reasons: Vec<_> = report
        .backup()
        .reasons
        .iter()
        .map(|reason| (reason.reason, reason.count))
        .collect();
    assert_eq!(reasons, [("listing_unfinished", 1)]);
    let failed = report
        .zones
        .iter()
        .find(|zone| zone.zone == SHARED)
        .unwrap();
    assert!(failed.error.is_some(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_1.JPG", "2023/IMG_2.JPG"]
    );

    h.world.0.lock().unwrap().feed_fails_in = None;
    assert!(h.run().await.complete());
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_1.JPG", "2023/IMG_2.JPG", "2023/SHARED1.JPG"]
    );
}
