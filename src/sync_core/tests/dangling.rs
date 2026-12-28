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

/// The photo `A1` with its master, in the album `AL`.
async fn photo_in_album(h: &Harness) -> Vec<Value> {
    vec![
        h.master("M1", "IMG_0001.JPG", &jpeg("one")).await,
        asset("A1", "M1"),
        member("A1", "AL"),
    ]
}

type Selection = (&'static str, fn(&mut CoreConfig));
type Expected = (&'static [&'static str], &'static [(&'static str, u64)]);

const UNFILED: &[&str] = &["2023/IMG_0001.JPG"];

/// A membership whose album is gone holds no photo that has another place.
#[tokio::test]
async fn a_photo_in_an_album_icloud_does_not_send_is_saved_or_reported() {
    let cases: [(Selection, Expected); 4] = [
        (("all albums", all_albums), (UNFILED, &[])),
        (("no albums", no_albums), (UNFILED, &[])),
        (("only Hidden", only_hidden), (&[], &[])),
        (
            ("only albums", only_albums),
            (&[], &[("waiting_for_album", 1)]),
        ),
    ];
    for fate in TARGETS {
        for ((selection, tweak), (files, reasons)) in cases {
            let h = Harness::new().await;
            let records = photo_in_album(&h).await;
            let report = settle(&h, tweak, album("AL", "Trip"), fate, records).await;
            let case = format!("{selection}, {fate:?}");
            // The copy saved while the album was there stays on disk, and
            // kei knows the album is gone, so nothing waits for it.
            let (files, reasons) = match (selection, fate) {
                ("all albums", Target::DeletedAfter) => (
                    &["2023/IMG_0001.JPG", "Trip/IMG_0001.JPG"][..],
                    &[] as &[(&str, u64)],
                ),
                ("only albums", Target::DeletedAfter) => (&["Trip/IMG_0001.JPG"][..], &[][..]),
                _ => (files, reasons),
            };
            assert_eq!(sorted_files(&h.photos()), files, "{case}");
            assert_eq!(backup_reasons(&report), reasons, "{case}");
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
    with_fields(album("AL", "Trip"), json!({"parentId": {"value": "F"}}))
}

fn folder(name: &str, title: &str) -> Value {
    with_fields(album(name, title), json!({"albumType": {"value": 3}}))
}

/// An album kei cannot place holds no photo that has another place. When the
/// folder comes after all, also one further up, the album gets its copy.
#[tokio::test]
#[tracing_test::traced_test]
async fn a_photo_in_an_album_whose_folder_icloud_does_not_send_is_saved_or_reported() {
    let travel = folder("F", "Travel");
    let nested = with_fields(travel.clone(), json!({"parentId": {"value": "TOP"}}));
    for fate in [Target::NeverSent, Target::DeletedBefore] {
        for (known, missing, placed) in [
            (None, travel.clone(), "Travel/Trip/IMG_0001.JPG"),
            (
                Some(nested.clone()),
                folder("TOP", "Years"),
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
    records.push(json!({
        "recordName": "AL", "recordType": "CPLAlbum",
        "fields": {"albumType": {"value": 0}}
    }));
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
    let target = folder("F", "Travel");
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
    h.world.0.lock().unwrap().feed_fails_after = Some(1);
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
    records.push(folder("G", "Years"));
    let inside = |parent: &str| {
        with_fields(
            folder("F", "Travel"),
            json!({"parentId": {"value": parent}}),
        )
    };
    records.push(inside("TOP"));
    let missing = folder("TOP", "Old");
    let report = settle(&h, all_albums, missing, Target::NeverSent, records).await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), UNFILED);

    h.push(inside("G"));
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
    records.push(with_fields(
        album("AL", "Home"),
        json!({"parentId": {"value": "F"}}),
    ));
    records.push(album("AH", "Home"));
    let missing = folder("F", "Travel");
    let report = settle(&h, named_album, missing.clone(), Target::NeverSent, records).await;
    assert_eq!(backup_reasons(&report), [("waiting_for_album", 1)]);

    h.push(missing);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["Travel/Home/IMG_0001.JPG"]);
}
