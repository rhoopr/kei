#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::albums::{
    MAX_FOLDER_ORDINAL, album_anchor, folder_key, listed_as_written, ordinal_in, with_ordinal,
};
use super::*;
use crate::sync_core::state::{AlbumRow, ImportedCopy};

/// #1307: the best recorded copy whose file is still there with its size
/// is taken over. A path already taken in the batch, a file that is gone
/// and a file of another size are each passed over for the next record.
#[tokio::test]
async fn carried_over_takes_the_best_record_still_in_place() {
    let root = tempfile::tempdir().unwrap();
    let photos = root.path().join("photos");
    std::fs::create_dir_all(photos.join("2023")).unwrap();
    for (relative, bytes) in [
        ("2023/IMG.JPG", &b"12345"[..]),
        ("2023/IMG-b.JPG", &b"1234567"[..]),
        ("2023/IMG-c.JPG", &b"12345"[..]),
    ] {
        std::fs::write(photos.join(relative), bytes).unwrap();
    }
    let data = crate::test_helpers::state_dir();
    let state = State::open(&data.path().join("state.db")).await.unwrap();
    let copy = |path: &str| ImportedCopy {
        path: path.to_owned(),
        zone: "PrimarySync".to_owned(),
        master: "A1".to_owned(),
        rendition: "original".to_owned(),
        size: 5,
        sha256: None,
        checksum: "c".to_owned(),
        source_sha: None,
        meta_fields: None,
        meta_hash: None,
        may_replace: true,
    };
    // Gone, then another size, then in place, after the planned path.
    state
        .insert_imported(vec![
            copy("2023/IMG.JPG"),
            copy("2023/IMG-a.JPG"),
            copy("2023/IMG-b.JPG"),
            copy("2023/IMG-c.JPG"),
        ])
        .await
        .unwrap();
    let found = |taken: Taken| {
        let (state, photos) = (&state, &photos);
        async move {
            carried_over(
                state,
                photos,
                ["A1", "M1"],
                "original",
                "2023/IMG.JPG",
                &[],
                &taken,
            )
            .await
            .unwrap()
            .map(|copy| copy.path)
        }
    };
    assert_eq!(
        found(Taken::default()).await.as_deref(),
        Some("2023/IMG.JPG")
    );
    let mut taken = Taken::default();
    taken.insert("2023/IMG.JPG");
    assert_eq!(found(taken).await.as_deref(), Some("2023/IMG-c.JPG"));
}

/// Windows reports a path under a file as not found; this check is what
/// keeps such a copy saved there, as "not a directory" does on Unix.
#[tokio::test]
async fn a_missing_path_counts_as_empty_only_under_a_folder() {
    let root = tempfile::tempdir().unwrap();
    let photos = root.path().join("photos");
    std::fs::create_dir_all(photos.join("Kept")).unwrap();
    std::fs::write(photos.join("Trip"), b"not a folder").unwrap();
    for (relative, expected) in [
        ("Kept/IMG.JPG", true),
        ("Gone/IMG.JPG", true),
        ("Gone/Deeper/IMG.JPG", true),
        ("Trip/IMG.JPG", false),
        ("Trip/Deeper/IMG.JPG", false),
    ] {
        assert_eq!(
            nearest_existing_ancestor_is_dir(&photos, &photos.join(relative))
                .await
                .unwrap(),
            expected,
            "{relative}"
        );
    }
    let unmounted = root.path().join("unmounted");
    assert!(
        !nearest_existing_ancestor_is_dir(&unmounted, &unmounted.join("Trip/IMG.JPG"))
            .await
            .unwrap(),
        "a missing download folder is no proof a copy is gone"
    );
}

fn row(name: &str, title: &str, parent: Option<&str>) -> AlbumRow {
    AlbumRow {
        zone: "Z".into(),
        name: name.into(),
        parent: parent.map(Into::into),
        title: Some(title.into()),
        is_folder: false,
        deleted: false,
        folder: None,
    }
}

#[test]
fn selection_matches_leaf_names_and_full_paths() {
    let mut folder = row("F", "Travel", None);
    folder.is_folder = true;
    let rows = vec![folder, row("A", "Paris", Some("F")), row("B", "Home", None)];
    let all = Albums::new(rows.clone(), &AlbumSelector::default());
    assert!(all.selected("Z", "A") && all.selected("Z", "B") && !all.selected("Z", "F"));
    assert_eq!(
        all.folder("Z", "A").unwrap(),
        vec!["Travel".to_owned(), "Paris".to_owned()]
    );

    let named = AlbumSelector::Named {
        included: ["Travel/Paris".to_owned()].into(),
        excluded: Default::default(),
    };
    let named = Albums::new(rows.clone(), &named);
    assert!(named.selected("Z", "A") && !named.selected("Z", "B"));

    let excluded = AlbumSelector::All {
        excluded: ["Home".to_owned()].into(),
    };
    assert!(!Albums::new(rows, &excluded).selected("Z", "B"));
}

#[test]
fn fixed_folders_survive_renames() {
    let mut album = row("A", "Renamed", None);
    album.folder = Some(vec!["Original".into()]);
    let albums = Albums::new(vec![album], &AlbumSelector::default());
    assert_eq!(
        albums.folder("Z", "A").unwrap(),
        vec!["Original".to_owned()]
    );
}

#[test]
fn smart_selection_keeps_sensitive_folders_opt_in() {
    let names = |selector| {
        selected_smart_folders(&selector)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
    };
    let all = names(SmartFolderSelector::All {
        include_sensitive: false,
        excluded: Default::default(),
    });
    assert!(all.contains(&"Favorites".to_owned()) && !all.contains(&"Hidden".to_owned()));
    let sensitive = names(SmartFolderSelector::All {
        include_sensitive: true,
        excluded: ["Videos".to_owned()].into(),
    });
    assert!(sensitive.contains(&"Hidden".to_owned()) && !sensitive.contains(&"Videos".to_owned()));
    assert!(names(SmartFolderSelector::None).is_empty());
    assert_eq!(
        queried_smart_folders(&SmartFolderSelector::Named {
            included: ["Screenshots".to_owned(), "Favorites".to_owned()].into(),
            excluded: Default::default(),
        }),
        ["Screenshots"]
    );
}

#[test]
fn album_folder_variants_compare_as_written_to_disk() {
    let trip = vec!["Travel".to_owned(), "Trip".to_owned()];
    assert_eq!(with_ordinal(&trip, 0), trip);
    assert_eq!(
        with_ordinal(&trip, 2),
        vec!["Travel".to_owned(), "Trip (2)".to_owned()]
    );
    assert_eq!(
        folder_key(&["TRIP".to_owned()]),
        folder_key(&["trip".to_owned()])
    );
}

#[tokio::test]
async fn an_album_without_a_free_folder_waits_instead_of_sharing_one() {
    let mut rows: Vec<AlbumRow> = (0..=MAX_FOLDER_ORDINAL)
        .map(|ordinal| {
            let mut held = row(&format!("H{ordinal:04}"), "Trip", None);
            held.folder = Some(with_ordinal(&["Trip".to_owned()], ordinal));
            held
        })
        .collect();
    rows.push(row("NEW", "Trip", None));
    rows.push(row("OTHER", "Home", None));
    let mut albums = Albums::new(rows, &AlbumSelector::default());
    let state = State::open_in_memory().unwrap();
    albums
        .assign_folders(&state, Path::new("."), "{album}")
        .await
        .unwrap();
    assert_eq!(albums.folder("Z", "NEW"), None);
    assert!(!albums.resolved("Z", "NEW"));
    // Other albums are planned as usual.
    assert_eq!(albums.folder("Z", "OTHER"), Some(vec!["Home".to_owned()]));
}

fn ordinal(path: &str, base: &[String], anchor: Option<&[Option<String>]>) -> Option<usize> {
    ordinal_in(path, base, anchor).map(|(ordinal, _)| ordinal)
}

#[test]
fn saved_copies_name_their_album_folder_variant_where_the_template_puts_it() {
    let trip = vec!["Trip".to_owned()];
    let top = album_anchor("{album}");
    assert_eq!(top, Some(Vec::new()));
    let top = top.as_deref();
    assert_eq!(ordinal("Trip/IMG.JPG", &trip, top), Some(0));
    assert_eq!(ordinal("trip (12)/IMG.JPG", &trip, top), Some(12));
    assert_eq!(ordinal("Trip (1)/2023/IMG.JPG", &trip, top), Some(1));
    // A nested album of the same name is another folder.
    assert_eq!(ordinal("Europe/Trip/IMG.JPG", &trip, top), None);
    assert_eq!(ordinal("Trips/IMG.JPG", &trip, top), None);
    assert_eq!(ordinal("Trip (x)/IMG.JPG", &trip, top), None);
    assert_eq!(ordinal("Trip (0)/IMG.JPG", &trip, top), None);
    // The file name is not a folder.
    assert_eq!(ordinal("Trip", &trip, top), None);

    let below = album_anchor("Albums/{library}/{album}/%Y");
    assert_eq!(below, Some(vec![Some("Albums".to_owned()), None]));
    let below = below.as_deref();
    assert_eq!(
        ordinal("Albums/PrimarySync/Trip (3)/2023/IMG.JPG", &trip, below),
        Some(3)
    );
    assert_eq!(
        ordinal("Other/PrimarySync/Trip/IMG.JPG", &trip, below),
        None
    );

    // Without a whole-component album folder, any position matches.
    assert_eq!(album_anchor("Album-{album}"), None);
    assert_eq!(ordinal("x/Trip (2)/IMG.JPG", &trip, None), Some(2));

    let nested = vec!["Travel".to_owned(), "Trip".to_owned()];
    assert_eq!(ordinal("Travel/Trip (1)/IMG.JPG", &nested, top), Some(1));
    assert_eq!(ordinal("Travel (1)/Trip/IMG.JPG", &nested, top), None);
}

#[test]
fn saved_copies_name_their_album_folder_as_written() {
    let trip = vec!["Trip".to_owned()];
    let below = album_anchor("Albums/{album}/%Y");
    assert_eq!(
        ordinal_in("albums/TRIP (2)/2023/IMG.JPG", &trip, below.as_deref()),
        Some((2, vec!["albums".to_owned(), "TRIP (2)".to_owned()]))
    );
}

#[tokio::test]
async fn only_a_name_listed_as_written_counts_as_found() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Trip")).unwrap();
    std::fs::write(dir.path().join("Trip/IMG_0001.JPG"), b"x").unwrap();
    assert!(
        listed_as_written(dir.path(), &["Trip", "IMG_0001.JPG"])
            .await
            .unwrap()
    );
    // Storage that ignores case would open these, but lists neither.
    for other in [["trip", "IMG_0001.JPG"], ["Trip", "img_0001.jpg"]] {
        assert!(
            !listed_as_written(dir.path(), &other).await.unwrap(),
            "{other:?}"
        );
    }
}

#[test]
fn relative_paths_reject_escapes() {
    let dir = Path::new("/photos");
    assert_eq!(
        relative_path(dir, Path::new("/photos/2024/a.jpg")).unwrap(),
        "2024/a.jpg"
    );
    assert!(relative_path(dir, Path::new("/elsewhere/a.jpg")).is_err());
}
