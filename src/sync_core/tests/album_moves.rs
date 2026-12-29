//! Albums and folders renamed or moved in Photos after a sync. The settings
//! can match an album by its whole path, so a change to any folder above an
//! album is planned like one to the album itself (#1488, #1489).

use super::*;

/// How iCloud names the top of the album tree.
const TOP_LEVEL: &str = "----Root-Folder----";

fn except(config: &mut CoreConfig, path: &str) {
    config.unfiled = false;
    config.albums = AlbumSelector::All {
        excluded: [path.to_owned()].into(),
    };
}

fn all_but_travel_trip(config: &mut CoreConfig) {
    except(config, "Travel/Trip");
}

fn all_but_years_travel_trip(config: &mut CoreConfig) {
    except(config, "Years/Travel/Trip");
}

/// Sync the photo `A1` of the album `AL` with `tree`, the records of the
/// album and the folders above it, twice.
async fn synced(tweak: fn(&mut CoreConfig), tree: Vec<Value>) -> (Harness, CycleReport) {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(tweak);
    for record in photo_in_album(&h).await.into_iter().chain(tree) {
        h.push(record);
    }
    h.run().await;
    let report = h.run().await;
    (h, report)
}

/// Sync until `change` is applied; the photo is then saved only at `path`,
/// and the cycle after that does nothing.
async fn saved_after(h: &Harness, change: Value, path: &str) {
    h.push(change);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), [path]);
    let files = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(snapshot(&h.photos()), files);
}

/// #1488: a folder above an excluded album is renamed or moved, so its path
/// is no longer the excluded one. Its photo has no other place, and was left
/// out while the backup read complete.
#[tokio::test]
async fn a_folder_renamed_or_moved_plans_the_albums_below_it_again() {
    let travel = album_folder("F", "Travel");
    let trip = inside(album("AL", "Trip"), "F");
    for (change, path) in [
        (album_folder("F", "Years"), "Years/Trip/IMG_0001.JPG"),
        (inside(travel.clone(), "G"), "Old/Travel/Trip/IMG_0001.JPG"),
    ] {
        let tree = vec![travel.clone(), trip.clone(), album_folder("G", "Old")];
        let (h, report) = synced(all_but_travel_trip, tree).await;
        assert!(report.complete(), "{report:?}");
        assert!(sorted_files(&h.photos()).is_empty());
        saved_after(&h, change, path).await;
    }

    // The folder that changes is not the one the album is in.
    let tree = vec![album_folder("G", "Years"), inside(travel, "G"), trip];
    let (h, report) = synced(all_but_years_travel_trip, tree).await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
    saved_after(&h, album_folder("G", "Old"), "Old/Travel/Trip/IMG_0001.JPG").await;
}

/// The folder fixed for an album stays when a folder above it is renamed:
/// kei never moves files.
#[tokio::test]
async fn a_renamed_folder_moves_no_saved_copy() {
    let tree = vec![
        album_folder("F", "Travel"),
        inside(album("AL", "Trip"), "F"),
    ];
    let (h, _) = synced(only_albums, tree).await;
    let files = snapshot(&h.photos());
    assert_eq!(sorted_files(&h.photos()), ["Travel/Trip/IMG_0001.JPG"]);
    saved_after(&h, album_folder("F", "Years"), "Travel/Trip/IMG_0001.JPG").await;
    assert_eq!(snapshot(&h.photos()), files);
}

/// #1489: an album, or the folder it is in, moves out of a folder to the top
/// level. The path with the old folder no longer excludes it.
#[tokio::test]
async fn a_move_to_the_top_level_leaves_a_known_folder() {
    let trip = inside(album("AL", "Trip"), "F");
    let travel = album_folder("F", "Travel");
    let (h, report) = synced(all_but_travel_trip, vec![travel.clone(), trip.clone()]).await;
    assert!(report.complete(), "{report:?}");
    // A record without a parent does not say where the album is.
    h.push(album("AL", "Trip"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
    let moved = inside(album("AL", "Trip"), TOP_LEVEL);
    saved_after(&h, moved, "Trip/IMG_0001.JPG").await;

    let nested = inside(travel.clone(), "G");
    let tree = vec![album_folder("G", "Years"), nested, trip];
    let (h, report) = synced(all_but_years_travel_trip, tree).await;
    assert!(report.complete(), "{report:?}");
    assert!(sorted_files(&h.photos()).is_empty());
    let moved = inside(travel, TOP_LEVEL);
    saved_after(&h, moved, "Travel/Trip/IMG_0001.JPG").await;
}

/// #1489: the same moves out of a folder iCloud never sent. The photo waited
/// for that folder and is saved once nothing above the album is missing.
#[tokio::test]
async fn a_move_to_the_top_level_leaves_a_folder_icloud_never_sent() {
    let trip = inside(album("AL", "Trip"), "F");
    let travel = album_folder("F", "Travel");
    for (tree, change, path) in [
        (
            vec![trip.clone()],
            inside(album("AL", "Trip"), TOP_LEVEL),
            "Trip/IMG_0001.JPG",
        ),
        (
            vec![trip, inside(travel.clone(), "G")],
            inside(travel, TOP_LEVEL),
            "Travel/Trip/IMG_0001.JPG",
        ),
    ] {
        let (h, report) = synced(only_albums, tree).await;
        assert_eq!(backup_reasons(&report), [("waiting_for_album", 1)]);
        saved_after(&h, change, path).await;
    }
}

/// #1489: an earlier release missed such a move and left the photo out while
/// the backup read complete. The first sync after the update lists the
/// library again, once, and saves it.
#[tokio::test]
async fn a_move_an_earlier_release_missed_is_found_after_the_update() {
    let trip = inside(album("AL", "Trip"), TOP_LEVEL);
    let tree = vec![album_folder("F", "Travel"), trip];
    let (h, _) = synced(all_but_travel_trip, tree).await;
    // As that release left it: the old folder, and no copy of the photo.
    std::fs::remove_file(h.photos().join("Trip/IMG_0001.JPG")).unwrap();
    std::fs::write(h.photos().join("other.txt"), "x").unwrap();
    edit_state(&h, "DELETE FROM files", []);
    edit_state(
        &h,
        "UPDATE albums SET parent = 'F', folder = NULL WHERE name = 'AL'",
        [],
    );
    h.take_positions();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()), ["other.txt"]);
    assert!(
        h.take_positions()[0].is_some(),
        "read from the saved position"
    );

    edit_state(&h, "DELETE FROM kv WHERE key = ?1", [ALBUM_FOLDERS_KEY]);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["Trip/IMG_0001.JPG", "other.txt"]
    );
    assert_eq!(h.take_positions()[0], None, "listed again from the start");
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert!(h.take_positions()[0].is_some(), "listed again only once");
}

/// Without an album in a folder there is no move to have missed, so the
/// update does not list the library again.
#[tokio::test]
async fn a_library_without_folders_is_not_listed_again_after_the_update() {
    let (h, _) = synced(only_albums, vec![album("AL", "Trip")]).await;
    edit_state(&h, "DELETE FROM kv WHERE key = ?1", [ALBUM_FOLDERS_KEY]);
    h.take_positions();
    h.run().await;
    assert!(h.take_positions()[0].is_some());
}
