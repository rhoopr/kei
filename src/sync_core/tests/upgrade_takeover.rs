//! Upgrades that take over carried-over copies at the planned path or under another recorded name.

use super::*;

/// #1146: a release before beta.4 named a colliding Shared Library photo
/// with its asset ID and recorded it under the personal library's zone.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_recorded_under_another_zone_in_the_same_folder() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let personal = h.master("M1", "IMG_9999.JPG", &jpeg("personal")).await;
    let personal_checksum = checksum_of(&personal);
    h.push(personal);
    h.push(asset("A1", "M1"));
    let shared = h.master("MS1", "IMG_9999.JPG", &jpeg("shared")).await;
    let shared_checksum = checksum_of(&shared);
    h.push_to(SHARED, shared);
    let id = "S1-UUID";
    h.push_to(SHARED, asset(id, "MS1"));
    let old_name = format!("2023/IMG_9999-{id}.JPG");
    write_files(
        &h,
        &[
            ("2023/IMG_9999.JPG", jpeg("personal")),
            (&old_name, jpeg("shared")),
        ],
    );
    let photos = h.photos();
    let import = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_9999.JPG"),
                jpeg("personal"),
                personal_checksum,
            ),
            (
                "PrimarySync",
                id,
                photos.join(&old_name),
                jpeg("shared"),
                shared_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 2);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 2);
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

/// The name a release before beta.4 gave A2's copy under
/// `name-size-dedup-with-suffix`: a content hash after the stem.
const HASH_NAME: &str = "2023/IMG_9999-9a3eb5f5a4bccb8a.JPG";

/// #1307: two photos named `IMG_9999.JPG`. A1's copy has the plain name;
/// A2's has [`HASH_NAME`]. The old state also recorded A2 under its size
/// name, which sorts before [`HASH_NAME`]. `size_name_file` is what is at
/// the size name now, if anything. Returns the size name.
async fn upgrade_with_a_second_record(
    h: &Harness,
    size_name_file: Option<Vec<u8>>,
    a2_deleted: bool,
) -> String {
    let plain = h.master("M1", "IMG_9999.JPG", &jpeg("plain")).await;
    let plain_checksum = checksum_of(&plain);
    h.push(plain);
    h.push(asset("A1", "M1"));
    let bytes = jpeg("hash-suffixed copy");
    let other = h.master("M2", "IMG_9999.JPG", &bytes).await;
    let other_checksum = checksum_of(&other);
    h.push(other);
    let a2 = asset("A2", "M2");
    h.push(if a2_deleted { deleted(a2) } else { a2 });
    let size_name = format!("2023/IMG_9999-{}.JPG", bytes.len());
    assert!(size_name.as_str() < HASH_NAME, "the size name sorts first");
    write_files(
        h,
        &[
            ("2023/IMG_9999.JPG", jpeg("plain")),
            (HASH_NAME, bytes.clone()),
        ],
    );
    if let Some(found) = size_name_file {
        write_files(h, &[(&size_name, found)]);
    }
    let photos = h.photos();
    let import = upgrade_from(
        h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_9999.JPG"),
                jpeg("plain"),
                plain_checksum,
            ),
            (
                "PrimarySync",
                "A2",
                photos.join(HASH_NAME),
                bytes.clone(),
                other_checksum.clone(),
            ),
            // An extra path, as `asset_metadata_paths` held it.
            (
                "PrimarySync",
                "A2",
                photos.join(&size_name),
                bytes,
                other_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 3);
    size_name
}

/// Run a cycle that must download nothing and leave every file as it was.
async fn run_changes_nothing(h: &Harness) -> CycleReport {
    let before = snapshot(&h.photos());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(
        snapshot(&h.photos()),
        before,
        "no file was added or changed"
    );
    report
}

/// A copy taken over at `path`, as [`only_row`] gives it.
fn taken_over(path: &str, wanted: bool) -> (String, String, state::FileState, bool) {
    (path.into(), String::new(), state::FileState::Done, wanted)
}

async fn imported_paths(state: &State) -> Vec<String> {
    state
        .list_imported()
        .await
        .unwrap()
        .into_iter()
        .map(|copy| copy.path)
        .collect()
}

async fn leftover_paths(state: &State) -> Vec<String> {
    state
        .list_leftovers()
        .await
        .unwrap()
        .into_iter()
        .map(|leftover| leftover.path)
        .collect()
}

/// #1307: the old state recorded a photo under two names in its folder and
/// the file under the first name is gone. The copy under the other name is
/// taken over, nothing is downloaded, and nothing is left over.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_when_another_name_recorded_for_it_is_gone() {
    let h = Harness::new().await;
    let size_name = upgrade_with_a_second_record(&h, None, false).await;

    let first = run_changes_nothing(&h).await;
    assert_eq!(first.completeness.done, 2);
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, true));
    let state = h.state().await;
    assert_eq!(
        imported_paths(&state).await,
        [size_name],
        "only the record without a file"
    );
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, true));
}

/// #1307: the file under the first recorded name changed size since, so it
/// is not the photo's copy. The copy under the other name is taken over,
/// and the changed file stays as it is, listed as a leftover.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_when_another_name_recorded_for_it_changed_size() {
    let h = Harness::new().await;
    let size_name = upgrade_with_a_second_record(&h, Some(jpeg("rewritten, longer")), false).await;

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, true));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    assert_eq!(leftover_paths(&state).await, [size_name]);
    drop(state);

    run_changes_nothing(&h).await;
}

/// An upgrade from a release that wrote metadata into its copy of
/// `IMG_0001.JPG`: the old state holds the size iCloud gave and the SHA-256
/// of the rewritten file. Returns the rewritten bytes.
async fn upgrade_with_embedded_metadata(h: &Harness) -> Vec<u8> {
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let checksum = checksum_of(&m1);
    h.push(m1);
    h.push(asset("A1", "M1"));
    let rewritten = jpeg("one, with metadata");
    write_files(h, &[("2023/IMG_0001.JPG", rewritten.clone())]);
    legacy_state(
        &h.root.path().join("state.db"),
        &account("upgrade@example.invalid"),
        &[(
            "A1",
            h.photos().join("2023/IMG_0001.JPG"),
            jpeg("one").len() as u64,
            sha256_hex(&rewritten),
            checksum,
        )],
    )
    .await;
    let import = prepare_upgrade(h).await;
    assert_eq!((import.imported, import.changed_on_disk), (1, 1));
    rewritten
}

/// A copy the previous release wrote metadata into no longer has the size
/// iCloud gave. Its recorded SHA-256 still names it, so it is taken over
/// instead of downloaded again under another name.
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_with_embedded_metadata() {
    let h = Harness::new().await;
    let rewritten = upgrade_with_embedded_metadata(&h).await;

    run_changes_nothing(&h).await;
    assert_eq!(
        only_row(&h, "A1").await,
        taken_over("2023/IMG_0001.JPG", true)
    );
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.sha256, Some(sha256_hex(&rewritten)));
    assert!(row.may_replace, "a new version may replace it");
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
}

/// Shutdown during the check of carried-over files stops it, so the cycle
/// plans nothing from sizes not checked yet. The next run finishes it.
#[tokio::test]
async fn a_stopped_check_of_carried_over_files_says_so_and_is_repeated() {
    let h = Harness::new().await;
    let rewritten = upgrade_with_embedded_metadata(&h).await;
    let state = h.state().await;
    let size = async || state.list_imported().await.unwrap()[0].size;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let checked = upgrade::settle_sizes(&state, &h.photos(), 2, &cancel).await;
    assert_eq!(checked.unwrap(), None);
    assert_eq!(size().await, jpeg("one").len() as u64);
    let checked = upgrade::settle_sizes(&state, &h.photos(), 2, &CancellationToken::new()).await;
    assert_eq!(checked.unwrap(), Some([].into()));
    assert_eq!(size().await, rewritten.len() as u64);
}

/// The drive goes away after the listing. Nothing is planned without the
/// carried-over files, so they are taken over once it is back.
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_when_the_drive_goes_away_before_planning() {
    let h = Harness::new().await;
    upgrade_with_embedded_metadata(&h).await;
    let away = h.root.path().join("unmounted");
    h.world.0.lock().unwrap().unmount_after_listing = Some((h.photos(), away.clone()));

    let report = h.run().await;
    let stopped = report.stopped.as_deref().unwrap_or_default();
    assert!(stopped.contains("went away"), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert!(!upgrade::cycle_allows_cleanup(&report));

    std::fs::rename(&away, h.photos()).unwrap();
    run_changes_nothing(&h).await;
    assert_eq!(
        only_row(&h, "A1").await,
        taken_over("2023/IMG_0001.JPG", true)
    );
}

/// kei cannot read a carried-over file whose size differs, so it cannot
/// tell whether it changed. The photo waits, also past the upgrade's
/// cleanup, instead of being downloaded beside its copy.
#[cfg(unix)]
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_kei_cannot_read_now() {
    use std::os::unix::fs::PermissionsExt as _;

    let h = Harness::new().await;
    upgrade_with_embedded_metadata(&h).await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    let mode = |bits| std::fs::set_permissions(&path, std::fs::Permissions::from_mode(bits));
    mode(0o000).unwrap();
    assert!(
        std::fs::read(&path).is_err(),
        "run as a user that file modes apply to, not root"
    );

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.zones[0].plan.waiting, 1);
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names()).await;
    assert_eq!(finished.unwrap().unwrap().leftovers, 0);
    drop(state);

    mode(0o644).unwrap();
    run_changes_nothing(&h).await;
    assert_eq!(
        only_row(&h, "A1").await,
        taken_over("2023/IMG_0001.JPG", true)
    );
}

/// A copy with embedded metadata in a library the config does not select is
/// counted like any other.
#[tokio::test]
async fn a_copy_with_embedded_metadata_in_an_unselected_library_is_counted() {
    let h = Harness::new().await;
    upgrade_with_embedded_metadata(&h).await;
    let rewritten = jpeg("shared, with metadata");
    write_files(&h, &[("2023/SHARED.JPG", rewritten.clone())]);
    h.state()
        .await
        .insert_imported(vec![state::ImportedCopy {
            path: "2023/SHARED.JPG".into(),
            zone: SHARED.into(),
            master: "S1".into(),
            rendition: "original".into(),
            size: jpeg("shared").len() as u64,
            sha256: Some(sha256_hex(&rewritten)),
            checksum: "c".into(),
            source_sha: None,
            meta_fields: None,
            meta_hash: None,
            may_replace: true,
        }])
        .await
        .unwrap();

    let report = run_changes_nothing(&h).await;
    assert_eq!(report.unselected_imported, 1);
}

/// iCloud got a new version between the previous release's last sync and
/// the upgrade: the copy with embedded metadata is replaced in place.
#[tokio::test]
async fn an_upgrade_replaces_a_copy_with_embedded_metadata_by_a_new_version() {
    let h = Harness::new().await;
    upgrade_with_embedded_metadata(&h).await;
    new_version_of_the_first_photo(&h).await;

    let report = h.run().await;
    assert_eq!(downloads(&report), 1);
    assert_eq!(h.file("2023/IMG_0001.JPG"), Some(jpeg("one v2")));
    assert_eq!(snapshot(&h.photos()).len(), 1);
}

/// A copy edited since the previous release recorded it holds other bytes,
/// so it is not taken over: it stays as it is and the photo is downloaded.
#[tokio::test]
async fn an_upgrade_does_not_take_over_a_copy_edited_after_its_metadata_was_written() {
    let h = Harness::new().await;
    upgrade_with_embedded_metadata(&h).await;
    let edited = jpeg("one, edited by hand");
    write_files(&h, &[("2023/IMG_0001.JPG", edited.clone())]);

    let report = h.run().await;
    assert_eq!(downloads(&report), 1);
    assert_eq!(h.file("2023/IMG_0001.JPG"), Some(edited));
    assert_eq!(snapshot(&h.photos()).len(), 2);
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    assert_eq!(leftover_paths(&state).await, ["2023/IMG_0001.JPG"]);
}

/// #1307 with #1166: a photo deleted in iCloud keeps its copy under the
/// other recorded name, not wanted, instead of leaving it over.
#[tokio::test]
async fn an_upgrade_keeps_a_deleted_photos_copy_when_another_name_recorded_for_it_is_gone() {
    let h = Harness::new().await;
    upgrade_with_a_second_record(&h, None, true).await;

    let first = run_changes_nothing(&h).await;
    assert_eq!(first.completeness.done, 1, "only the live photo is wanted");
    assert_eq!(only_row(&h, "A2").await, taken_over(HASH_NAME, false));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
}

/// #1307 guard: when both recorded names still hold the photo's bytes, the
/// first in path order is taken over and the other is listed as a
/// leftover, as before. Neither file changes.
#[tokio::test]
async fn an_upgrade_takes_over_one_copy_when_two_recorded_names_both_hold_it() {
    let h = Harness::new().await;
    let size_name = upgrade_with_a_second_record(&h, Some(jpeg("hash-suffixed copy")), false).await;

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A2").await, taken_over(&size_name, true));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    assert_eq!(leftover_paths(&state).await, [HASH_NAME]);
}

/// #1307: the old state recorded a photo at its planned path, where the
/// file is gone, and under another name in the same folder, where it is
/// still there. That copy is taken over instead of a new download.
#[tokio::test]
async fn an_upgrade_takes_over_a_copy_when_the_one_at_the_planned_path_is_gone() {
    let h = Harness::new().await;
    let bytes = jpeg("one");
    let master = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let checksum = checksum_of(&master);
    h.push(master);
    h.push(asset("A1", "M1"));
    let other = "2023/IMG_0001-0c1d2e3f.JPG";
    write_files(&h, &[(other, bytes.clone())]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                bytes.clone(),
                checksum.clone(),
            ),
            ("PrimarySync", "A1", photos.join(other), bytes, checksum),
        ],
    )
    .await;

    run_changes_nothing(&h).await;
    assert_eq!(only_row(&h, "A1").await, taken_over(other, true));
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    drop(state);

    run_changes_nothing(&h).await;
}

/// #1074: earlier releases saved selected smart folders from every
/// library, so an upgrade can carry over copies from a library that is not
/// selected. They are counted, the cleanup lists them as leftovers, and
/// adding the library later adopts only the files at their planned paths.
#[tokio::test]
async fn copies_carried_over_from_an_unselected_library_are_counted_then_left_over() {
    let h = Harness::new().await;
    *h.zones.lock().unwrap() = vec![SHARED.into()];
    let personal = h.master("M1", "IMG_0001.JPG", &jpeg("personal")).await;
    let personal_checksum = checksum_of(&personal);
    h.push(personal);
    h.push(asset("A1", "M1"));
    // Saved under an older name than the one current naming plans.
    let renamed = h.master("M2", "IMG_0002.JPG", &jpeg("renamed")).await;
    let renamed_checksum = checksum_of(&renamed);
    h.push(renamed);
    h.push(asset("A2", "M2"));
    // A Shared Library photo the old state recorded under the personal
    // library: the Shared Library's plan takes it over, so it is not counted.
    let shared = h.master("MS1", "IMG_9999.JPG", &jpeg("shared")).await;
    let shared_checksum = checksum_of(&shared);
    h.push_to(SHARED, shared);
    h.push_to(SHARED, asset("S1", "MS1"));
    write_files(
        &h,
        &[
            ("2023/IMG_0001.JPG", jpeg("personal")),
            ("2023/IMG_0002-old.JPG", jpeg("renamed")),
            ("2023/IMG_9999.JPG", jpeg("shared")),
        ],
    );
    let photos = h.photos();
    let import = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                jpeg("personal"),
                personal_checksum,
            ),
            (
                "PrimarySync",
                "A2",
                photos.join("2023/IMG_0002-old.JPG"),
                jpeg("renamed"),
                renamed_checksum,
            ),
            (
                "PrimarySync",
                "S1",
                photos.join("2023/IMG_9999.JPG"),
                jpeg("shared"),
                shared_checksum,
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 3);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(report.unselected_imported, 2);
    assert_eq!(snapshot(&photos), before, "no file was added or changed");
    // The runner removes the old state after this fully listed cycle.
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 2);
    drop(state);

    // Adding the library: the file at its planned path is adopted, the one
    // under the older name is downloaded again, and both old files stay.
    h.zones.lock().unwrap().insert(0, "PrimarySync".into());
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1);
    assert_eq!(report.completeness.done, 3);
    assert_eq!(report.unselected_imported, 0);
    assert_eq!(
        sorted_files(&photos),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0002-old.JPG",
            "2023/IMG_0002.JPG",
            "2023/IMG_9999.JPG"
        ]
    );
    for (path, unchanged) in &before {
        assert_eq!(
            snapshot(&photos).get(path),
            Some(unchanged),
            "{path} changed"
        );
    }

    let report = h.run().await;
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.unselected_imported, 0);
}

/// The recorded zone is not reliable, so only copies whose photo the
/// selected libraries do not hold, and whose file is still there, count.
#[tokio::test]
async fn only_copies_outside_the_selected_catalog_with_their_file_on_disk_are_counted() {
    let h = Harness::new().await;
    // A hidden photo in the selected library, with Hidden not selected: it
    // gets no copy, but it is not in another library.
    let hidden = h.master("M1", "HIDDEN.JPG", &jpeg("hidden")).await;
    let hidden_checksum = checksum_of(&hidden);
    h.push(hidden);
    h.push(with_fields(
        asset("A1", "M1"),
        json!({"isHidden": {"value": 1}}),
    ));
    write_files(
        &h,
        &[
            ("2023/HIDDEN.JPG", jpeg("hidden")),
            ("2023/ELSEWHERE.JPG", jpeg("elsewhere")),
            ("2023/REMOVED.JPG", jpeg("removed")),
            ("2023/CHANGED.JPG", jpeg("changed")),
        ],
    );
    let photos = h.photos();
    let unknown = |id: &str, name: &str| {
        (
            SHARED,
            id.to_owned(),
            photos.join(format!("2023/{name}")),
            jpeg(&name.to_lowercase().replace(".jpg", "")),
            "c".to_owned(),
        )
    };
    let copies = [
        (
            SHARED,
            "A1".to_owned(),
            photos.join("2023/HIDDEN.JPG"),
            jpeg("hidden"),
            hidden_checksum,
        ),
        unknown("X1", "ELSEWHERE.JPG"),
        unknown("X2", "REMOVED.JPG"),
        unknown("X3", "CHANGED.JPG"),
    ];
    let copies: Vec<_> = copies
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
    assert_eq!(upgrade_from(&h, &copies).await.imported, 4);
    std::fs::remove_file(photos.join("2023/REMOVED.JPG")).unwrap();
    std::fs::write(photos.join("2023/CHANGED.JPG"), b"different length").unwrap();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.unselected_imported, 1, "only ELSEWHERE.JPG");
}

/// A copy recorded under an unselected library may belong to a photo a
/// selected library has not listed yet, so nothing is counted until every
/// selected library has been listed.
#[tokio::test]
async fn carried_over_copies_are_not_counted_before_every_selected_library_is_listed() {
    let h = Harness::new().await;
    // Three records fill the first page, so the photo arrives on the second.
    h.push(album("AL1", "One"));
    h.push(album("AL2", "Two"));
    let record = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let checksum = checksum_of(&record);
    h.push(record);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        &h,
        &[(
            SHARED,
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum,
        )],
    )
    .await;

    let cancel = CancellationToken::new();
    h.world.0.lock().unwrap().cancel_after_pages = Some((1, cancel.clone()));
    let report = h.run_with(&cancel).await;
    assert!(!report.zones[0].caught_up);
    assert_eq!(report.unselected_imported, 0);
    h.world.0.lock().unwrap().cancel_after_pages = None;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 0);
    assert_eq!(report.completeness.done, 1);
    assert_eq!(report.unselected_imported, 0);
}

/// The upgrade's cleanup runs while two photos still wait for their master
/// records. Their carried-over copies stay carried over, so when the
/// masters arrive both are taken over as kei's own: the one at its planned
/// path is not adopted as a file kei did not write, and the one under an
/// older name is not downloaded again.
#[tokio::test]
async fn contract_upgrade_keeps_saved_copies_while_a_photo_waits_for_its_master() {
    let h = Harness::new().await;
    let first = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    let second = h.master("M2", "IMG_0002.JPG", &jpeg("two")).await;
    h.push(asset("A1", "M1"));
    h.push(asset("A2", "M2"));
    let older = "2023/IMG_0002-old.JPG";
    write_files(
        &h,
        &[("2023/IMG_0001.JPG", jpeg("one")), (older, jpeg("two"))],
    );
    let photos = h.photos();
    let import = upgrade_from(
        &h,
        &[
            (
                "PrimarySync",
                "A1",
                photos.join("2023/IMG_0001.JPG"),
                jpeg("one"),
                checksum_of(&first),
            ),
            (
                "PrimarySync",
                "A2",
                photos.join(older),
                jpeg("two"),
                checksum_of(&second),
            ),
        ],
    )
    .await;
    assert_eq!(import.imported, 2);
    let before = snapshot(&photos);

    let report = h.run().await;
    assert_eq!(report.zones[0].plan.waiting, 2);
    assert_eq!(downloads(&report), 0);
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert!(finished.removed_previous);
    assert_eq!(finished.leftovers, 0);
    assert_eq!(imported_paths(&state).await, ["2023/IMG_0001.JPG", older]);
    // A later cycle's cleanup has nothing to do while the photos still wait.
    assert!(
        upgrade::finish(&state, &photos, &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(imported_paths(&state).await, ["2023/IMG_0001.JPG", older]);
    drop(state);

    h.push(first);
    h.push(second);
    run_changes_nothing(&h).await;
    assert_eq!(snapshot(&photos), before);
    assert_eq!(
        only_row(&h, "A1").await,
        taken_over("2023/IMG_0001.JPG", true)
    );
    assert_eq!(only_row(&h, "A2").await, taken_over(older, true));
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h, older).await.may_replace);
    let state = h.state().await;
    assert!(
        upgrade::finish(&state, &photos, &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
    assert!(state.list_leftovers().await.unwrap().is_empty());
    drop(state);

    run_changes_nothing(&h).await;
}

/// Upgrade one photo whose master record iCloud has not sent, and run the
/// cleanup once after a cycle: its copy stays carried over.
async fn upgrade_a_photo_waiting_for_its_master(h: &Harness) {
    let master = h.master("M1", "IMG_0001.JPG", &jpeg("one")).await;
    h.push(asset("A1", "M1"));
    write_files(h, &[("2023/IMG_0001.JPG", jpeg("one"))]);
    let photos = h.photos();
    upgrade_from(
        h,
        &[(
            "PrimarySync",
            "A1",
            photos.join("2023/IMG_0001.JPG"),
            jpeg("one"),
            checksum_of(&master),
        )],
    )
    .await;
    h.run().await;
    let state = h.state().await;
    let finished = upgrade::finish(&state, &photos, &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 0);
    assert_eq!(imported_paths(&state).await, ["2023/IMG_0001.JPG"]);
}

/// A photo purged while it waited for its master record is never placed,
/// so the next cleanup lists its carried-over copy as a leftover.
#[tokio::test]
async fn an_upgrade_leaves_over_the_copy_of_a_photo_purged_while_it_waited() {
    let h = Harness::new().await;
    upgrade_a_photo_waiting_for_its_master(&h).await;
    h.push(json!({"recordName": "A1", "deleted": true}));
    h.run().await;

    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &h.zone_names())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    assert!(!state.has_imported().await.unwrap());
    assert_eq!(leftover_paths(&state).await, ["2023/IMG_0001.JPG"]);
    assert!(
        upgrade::finish(&state, &h.photos(), &h.zone_names())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}

/// A waiting photo in a library that is no longer selected is never
/// planned, so the cleanup lists its carried-over copy as a leftover.
#[tokio::test]
async fn an_upgrade_leaves_over_a_waiting_copy_once_its_library_is_not_selected() {
    let h = Harness::new().await;
    upgrade_a_photo_waiting_for_its_master(&h).await;

    let state = h.state().await;
    let finished = upgrade::finish(&state, &h.photos(), &[SHARED.to_owned()])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(finished.leftovers, 1);
    assert_eq!(leftover_paths(&state).await, ["2023/IMG_0001.JPG"]);
}
