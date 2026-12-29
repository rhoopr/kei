//! Records that point at one iCloud does not send: it never arrives, or it
//! was deleted for good. After several cycles every photo is saved or counted
//! under a reason the backup reports, never left out in silence (#1485).

use super::selection::stand_in;
use super::*;

/// What a record points at, and what becomes of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    /// iCloud never mentions it.
    NeverSent,
    /// Deleted for good before kei first listed the library.
    DeletedBefore,
    /// Known to kei, then deleted for good.
    DeletedAfter,
}

const TARGETS: [Target; 3] = [
    Target::NeverSent,
    Target::DeletedBefore,
    Target::DeletedAfter,
];

fn all_albums(_: &mut CoreConfig) {}

fn only_albums(config: &mut CoreConfig) {
    config.unfiled = false;
}

fn no_albums(config: &mut CoreConfig) {
    config.albums = AlbumSelector::None;
}

fn named_album(config: &mut CoreConfig) {
    config.unfiled = false;
    config.albums = AlbumSelector::Named {
        included: ["Home".to_owned()].into(),
        excluded: Default::default(),
    };
}

/// The selection in #1485.
fn only_hidden(config: &mut CoreConfig) {
    config.albums = AlbumSelector::None;
    config.unfiled = false;
    config.smart_folders = SmartFolderSelector::Named {
        included: ["Hidden".to_owned()].into(),
        excluded: Default::default(),
    };
}

/// Sync `records`, whose `target` meets the fate `fate`, until nothing
/// changes any more. The last cycle must repeat the one before it.
async fn settle(
    h: &Harness,
    tweak: fn(&mut CoreConfig),
    target: Value,
    fate: Target,
    records: Vec<Value>,
) -> CycleReport {
    *h.tweak.lock().unwrap() = Some(tweak);
    let name = target["recordName"].as_str().unwrap().to_owned();
    match fate {
        Target::NeverSent => {}
        Target::DeletedBefore => h.push(purged(&name)),
        Target::DeletedAfter => h.push(target),
    }
    for record in records {
        h.push(record);
    }
    h.run().await;
    if fate == Target::DeletedAfter {
        h.push(purged(&name));
    }
    let before = h.run().await;
    let files = snapshot(&h.photos());
    let last = h.run().await;
    assert_eq!(backup_reasons(&last), backup_reasons(&before));
    assert_eq!(downloads(&last), 0);
    assert_eq!(snapshot(&h.photos()), files);
    last
}

struct Case {
    selection: &'static str,
    tweak: fn(&mut CoreConfig),
    files: &'static [&'static str],
    reasons: &'static [(&'static str, u64)],
    /// The files when kei saved the photo before the album was deleted. kei
    /// knows the album is gone, so nothing waits for it.
    files_if_known: &'static [&'static str],
}

const UNFILED: &[&str] = &["2023/IMG_0001.JPG"];

/// A membership whose album is gone holds no photo that has another place.
#[tokio::test]
async fn a_photo_in_an_album_icloud_does_not_send_is_saved_or_reported() {
    let cases = [
        Case {
            selection: "all albums",
            tweak: all_albums,
            files: UNFILED,
            reasons: &[],
            files_if_known: &["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"],
        },
        Case {
            selection: "no albums",
            tweak: no_albums,
            files: UNFILED,
            reasons: &[],
            files_if_known: UNFILED,
        },
        Case {
            selection: "only Hidden",
            tweak: only_hidden,
            files: &[],
            reasons: &[],
            files_if_known: &[],
        },
        Case {
            selection: "only albums",
            tweak: only_albums,
            files: &[],
            reasons: &[("waiting_for_album", 1)],
            files_if_known: &["Trip/IMG_0001.JPG"],
        },
    ];
    for fate in TARGETS {
        for case in &cases {
            let h = Harness::new().await;
            let records = photo_in_album(&h).await;
            let report = settle(&h, case.tweak, album("AL", "Trip"), fate, records).await;
            let (files, reasons) = if fate == Target::DeletedAfter {
                (case.files_if_known, &[][..])
            } else {
                (case.files, case.reasons)
            };
            let name = format!("{}, {fate:?}", case.selection);
            assert_eq!(sorted_files(&h.photos()), files, "{name}");
            assert_eq!(backup_reasons(&report), reasons, "{name}");
        }
    }
}

/// Every named album was found, so the missing album is not one of them and
/// leaves nothing out.
#[tokio::test]
async fn a_missing_album_does_not_hold_photos_when_only_named_albums_are_selected() {
    let h = Harness::new().await;
    let mut records = photo_in_album(&h).await;
    records.push(album("AH", "Home"));
    let target = album("AL", "Trip");
    let report = settle(&h, named_album, target, Target::NeverSent, records).await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
}

/// A hidden photo goes to its own folder whatever album it is in.
#[tokio::test]
async fn a_hidden_photo_in_an_album_icloud_does_not_send_is_saved() {
    let h = Harness::new().await;
    let mut records = photo_in_album(&h).await;
    records[1] = with_fields(asset("A1", "M1"), json!({"isHidden": {"value": 1}}));
    let target = album("AL", "Trip");
    let report = settle(&h, only_hidden, target, Target::NeverSent, records).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Hidden/IMG_0001.JPG"]);
}

/// A saved photo keeps getting new versions after it joins such an album.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_saved_photo_in_an_album_icloud_does_not_send_gets_its_new_version() {
    let h = Harness::new().await;
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    assert!(h.run().await.complete());

    h.push(member("A1", "AL"));
    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert!(logs_contain(
        "Some photos are in an album iCloud did not send in full"
    ));
}

/// The album `AL`, called Trip, in the folder `F`.
fn album_in_folder() -> Value {
    inside(album("AL", "Trip"), "F")
}

/// An album kei cannot place holds no photo that has another place. When the
/// folder comes after all, also one further up, the album gets its copy.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_photo_in_an_album_whose_folder_icloud_does_not_send_is_saved_or_reported() {
    let travel = album_folder("F", "Travel");
    let nested = inside(travel.clone(), "TOP");
    for fate in [Target::NeverSent, Target::DeletedBefore] {
        for (known, missing, placed) in [
            (None, travel.clone(), "Travel/Trip/IMG_0001.JPG"),
            (
                Some(nested.clone()),
                album_folder("TOP", "Years"),
                "Years/Travel/Trip/IMG_0001.JPG",
            ),
        ] {
            let h = Harness::new().await;
            let mut records = photo_in_album(&h).await;
            records.push(album_in_folder());
            records.extend(known);
            let report = settle(&h, all_albums, missing.clone(), fate, records).await;
            assert!(report.complete(), "{report:?}");
            assert_eq!(sorted_files(&h.photos()), UNFILED);

            h.push(missing);
            let report = h.run().await;
            assert!(report.complete(), "{report:?}");
            assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG", placed]);
        }

        let h = Harness::new().await;
        let mut records = photo_in_album(&h).await;
        records.push(album_in_folder());
        let report = settle(&h, only_albums, travel.clone(), fate, records).await;
        assert_eq!(backup_reasons(&report), [("waiting_for_album", 1)]);
        assert!(logs_contain(
            "To save them outside albums, set [filters].unfiled = true"
        ));
    }
}

/// While a named album has not been found, an album without a name may be
/// it, so a photo with no other place is reported and not left out.
#[tokio::test]
async fn an_album_without_a_name_is_reported_while_a_named_album_is_not_found() {
    let h = Harness::new().await;
    let mut records = photo_in_album(&h).await;
    records.push(nameless_album("AL"));
    let target = album("AH", "Home");
    let report = settle(&h, named_album, target.clone(), Target::NeverSent, records).await;
    assert_eq!(backup_reasons(&report), [("waiting_for_album", 1)]);

    h.push(target);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
}

/// kei knew the folder, so the album keeps its place when the folder goes.
#[tokio::test]
async fn an_album_whose_folder_is_deleted_for_good_keeps_its_photos_saved() {
    let h = Harness::new().await;
    let mut records = photo_in_album(&h).await;
    records.push(album_in_folder());
    let target = album_folder("F", "Travel");
    let report = settle(&h, all_albums, target, Target::DeletedAfter, records).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Travel/Trip/IMG_0001.JPG"]);
}

#[tokio::test]
#[tracing_test::traced_test]
async fn a_photo_whose_master_icloud_does_not_send_is_reported() {
    for fate in [Target::NeverSent, Target::DeletedBefore] {
        let h = Harness::new().await;
        let master = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
        let records = vec![asset("A1", "M1")];
        let report = settle(&h, all_albums, master, fate, records).await;
        assert_eq!(backup_reasons(&report), [("waiting", 1)], "{fate:?}");
        assert!(logs_contain(
            "iCloud has not sent the details of their original file"
        ));
    }
}

/// A membership or a stand-in whose photo iCloud does not send names no
/// photo kei could save, and holds up no other.
#[tokio::test]
async fn records_that_name_a_photo_icloud_does_not_send_hold_up_nothing() {
    for fate in TARGETS {
        let h = Harness::new().await;
        let mut records = photo_in_album(&h).await;
        records.push(album("AL", "Trip"));
        records.push(member("A2", "AL"));
        let report = settle(&h, all_albums, asset("A2", "M1"), fate, records).await;
        assert!(report.complete(), "{fate:?}: {report:?}");
        assert!(sorted_files(&h.photos()).contains(&"Trip/IMG_0001.JPG".to_owned()));
    }

    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    h.push_to(SHARED, purged("S1"));
    for (name, target) in [("P1", "S1"), ("P2", "S2")] {
        h.push(stand_in(name, target));
        h.push(member(name, "AL"));
    }
    for _ in 0..3 {
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
    }
    assert!(sorted_files(&h.photos()).is_empty());
}

/// A listing that stops partway has not said an album is missing. Its photos
/// wait, since a copy saved without the album would stay on disk.
#[tokio::test]
async fn a_photo_waits_for_its_album_while_the_library_is_still_being_read() {
    // The connection drops between the membership and its album.
    let h = Harness::new().await;
    h.push(album("OTHER", "Other"));
    assert!(h.run().await.complete());
    for record in photo_in_album(&h).await {
        h.push(record);
    }
    h.push(album("AL", "Trip"));
    h.world.0.lock().unwrap().feed_fails_after = Some(("PrimarySync", 1));
    let report = h.run().await;
    assert!(
        backup_reasons(&report).contains(&("waiting_for_album", 1)),
        "{report:?}"
    );
    assert!(sorted_files(&h.photos()).is_empty());
    h.world.0.lock().unwrap().feed_fails_after = None;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_0001.JPG"]);

    // iCloud is still indexing, so its listing may be short.
    let h = Harness::new().await;
    *h.indexing.lock().unwrap() = StubIndexing::Running;
    for record in photo_in_album(&h).await {
        h.push(record);
    }
    let report = h.run().await;
    assert_eq!(
        backup_reasons(&report),
        [("indexing", 1), ("waiting_for_album", 1)]
    );
    assert!(sorted_files(&h.photos()).is_empty());
    *h.indexing.lock().unwrap() = StubIndexing::Finished;
    h.push(album("AL", "Trip"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_0001.JPG"]);
}

/// An album that turns up after its photo was saved without it gets its own
/// copy; the first copy stays, since sync never deletes.
#[tokio::test]
async fn an_album_that_arrives_late_gets_its_copy() {
    let h = Harness::new().await;
    let records = photo_in_album(&h).await;
    let target = album("AL", "Trip");
    settle(&h, all_albums, target.clone(), Target::NeverSent, records).await;
    h.push(target);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"]
    );
}

/// The folder an album is in moves out of a folder iCloud never sent, into
/// one kei knows: the album can be placed now, so its photo gets its copy.
#[tokio::test]
async fn an_album_whose_folder_moves_out_of_a_missing_one_gets_its_copy() {
    let h = Harness::new().await;
    let mut records = photo_in_album(&h).await;
    records.push(album_in_folder());
    records.push(album_folder("G", "Years"));
    let travel = album_folder("F", "Travel");
    records.push(inside(travel.clone(), "TOP"));
    let missing = album_folder("TOP", "Old");
    let report = settle(&h, all_albums, missing, Target::NeverSent, records).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), UNFILED);

    h.push(inside(travel, "G"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Years/Travel/Trip/IMG_0001.JPG"]
    );
}

/// An album without its folder still has a name. When that name is selected,
/// a photo with no other place is reported, also when another album has the
/// same name.
#[tokio::test]
async fn an_album_with_a_selected_name_is_reported_while_its_folder_is_missing() {
    let h = Harness::new().await;
    let mut records = photo_in_album(&h).await;
    records.push(inside(album("AL", "Home"), "F"));
    records.push(album("AH", "Home"));
    let missing = album_folder("F", "Travel");
    let report = settle(&h, named_album, missing.clone(), Target::NeverSent, records).await;
    assert_eq!(backup_reasons(&report), [("waiting_for_album", 1)]);

    h.push(missing);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Travel/Home/IMG_0001.JPG"]);
}

/// An album without its folder still has a name, so the settings can rule it
/// out. A photo in one they cannot select has no copy to wait for.
#[tokio::test]
async fn an_album_whose_name_is_not_selected_holds_no_photo_while_its_folder_is_missing() {
    fn all_but_trip(config: &mut CoreConfig) {
        config.unfiled = false;
        config.albums = AlbumSelector::All {
            excluded: ["Trip".to_owned()].into(),
        };
    }
    fn one_by_path(config: &mut CoreConfig) {
        config.unfiled = false;
        config.albums = AlbumSelector::Named {
            included: ["Travel/Trip".to_owned()].into(),
            excluded: Default::default(),
        };
    }
    type Case = (
        fn(&mut CoreConfig),
        &'static str,
        &'static [(&'static str, u64)],
    );
    let cases: [Case; 4] = [
        (all_but_trip, "Trip", &[]),
        (all_but_trip, "Home", &[("waiting_for_album", 1)]),
        (one_by_path, "Home", &[]),
        (one_by_path, "Trip", &[("waiting_for_album", 1)]),
    ];
    for (tweak, title, reasons) in cases {
        let h = Harness::new().await;
        let mut records = photo_in_album(&h).await;
        records.push(inside(album("AL", title), "F"));
        let missing = album_folder("F", "Travel");
        let report = settle(&h, tweak, missing, Target::NeverSent, records).await;
        assert_eq!(backup_reasons(&report), reasons, "{title}");
        assert!(sorted_files(&h.photos()).is_empty());
    }
}

/// A Shared Library photo waits for its album in the personal library, whose
/// listing stopped partway. The next sync brings the album, so kei does not
/// tell the user to change a setting.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_shared_photo_whose_album_may_still_arrive_asks_for_no_setting() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let master = h.master("MS1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(album("OTHER", "Other"));
    h.push(stand_in("P1", "S1"));
    assert!(h.run().await.complete());

    h.push_to(SHARED, master);
    h.push_to(SHARED, asset("S1", "MS1"));
    h.push(member("P1", "AL"));
    h.push(album("O2", "Other 2"));
    h.push(album("O3", "Other 3"));
    h.push(album("AL", "Trip"));
    h.world.0.lock().unwrap().feed_fails_after = Some(("PrimarySync", 1));
    let report = h.run().await;
    let shared = report
        .zones
        .iter()
        .find(|zone| zone.zone == SHARED)
        .unwrap();
    assert!(shared.caught_up, "{report:?}");
    assert!(
        backup_reasons(&report).contains(&("waiting_for_album", 1)),
        "{report:?}"
    );
    assert!(!logs_contain("[filters].unfiled = true"));
    h.world.0.lock().unwrap().feed_fails_after = None;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Trip/IMG_0001.JPG"]);
}

/// A photo the settings leave out has no copy to wait for, whatever album it
/// is in.
#[tokio::test]
async fn a_photo_the_settings_leave_out_does_not_wait_for_a_missing_album() {
    fn only_albums_without_photos(config: &mut CoreConfig) {
        config.unfiled = false;
        config.paths.media.photos = false;
    }
    let h = Harness::new().await;
    let records = photo_in_album(&h).await;
    let target = album("AL", "Trip");
    let tweak = only_albums_without_photos;
    let report = settle(&h, tweak, target, Target::NeverSent, records).await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
}
