//! Files sync finds in place: adoption by name and size, contested claims, and hand-over through
//! `import-existing`.

use super::*;

/// A file of another size at a photo's path is not that photo: it is left as
/// it is, and the photo is saved under a collision name.
#[tokio::test]
async fn an_existing_file_with_the_same_size_is_adopted() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    std::fs::create_dir_all(h.photos().join("2023")).unwrap();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    std::fs::create_dir_all(h.photos().join("Trip")).unwrap();
    std::fs::write(h.photos().join("Trip/IMG_0002.JPG"), jpeg("other")).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.adopted, 1);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("other"));
    // The suffix is the photo's size: four marker bytes and "two".
    assert_eq!(h.file("Trip/IMG_0002-7.JPG").unwrap(), jpeg("two"));
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "Trip/IMG_0002-7.JPG",
            "Trip/IMG_0002.JPG"
        ]
    );
}

/// A file found in place that kei had not hashed yet when a new version
/// arrived, as when the cycle that found it stopped first, is kept and
/// reported as not written by kei, like an adopted file with a new version.
/// It is never downloaded over and does not fail every cycle.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_a_new_version_before_adoption_keeps_the_found_file()
 {
    let h = Harness::new().await;
    found_in_place(&h).await;
    edit_state(
        &h,
        "UPDATE files SET state = 'adopt', sha256 = NULL WHERE path = ?1",
        ["2023/IMG_0001.JPG"],
    );
    new_version_of_the_first_photo(&h).await;
    let media = media_requests(&h).await;

    for _ in 0..2 {
        let report = h.run().await;
        assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
        assert_eq!(report.zones[0].drain.failed, 0, "{report:?}");
        assert_eq!(media_requests(&h).await, media, "nothing was downloaded");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
        let row = row_at(&h, "2023/IMG_0001.JPG").await;
        assert_eq!(row.state, state::FileState::Modified);
        assert!(!row.may_replace);
        assert_eq!(
            row.sha256.as_deref(),
            Some(sha256_hex(&jpeg("uno")).as_str())
        );
    }
    assert_eq!(held(&h).await.not_written_by_kei, 1);
}

/// #1048: a file sync found in place keeps its bytes when iCloud publishes a
/// new version. Nothing is downloaded for it, then or on later cycles, it is
/// not a failure, and every restart reports it as not written by kei.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_a_new_version_keeps_the_found_file()
{
    let h = Harness::new().await;
    found_in_place(&h).await;
    assert!(!row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h, "Trip/IMG_0002.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let media = media_requests(&h).await;
    let report = h.run().await;
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    assert_eq!(last_outcome(&h).await.as_deref(), Some("incomplete"));
    assert_eq!(
        super::runner::cycle_status(&report, false),
        "success",
        "a held copy is not a failure"
    );
    let drain = report.zones[0].drain;
    assert_eq!((drain.held, drain.downloaded, drain.failed), (1, 0, 0));
    assert_eq!(report.health_problem(), None);
    assert_eq!(
        report.completeness.modified, 0,
        "not counted as locally modified"
    );
    assert_eq!(media_requests(&h).await, media, "nothing was downloaded");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "no partial download is left"
    );
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Modified);
    assert_eq!(
        row.sha256.as_deref(),
        Some(sha256_hex(&jpeg("uno")).as_str())
    );
    assert_eq!(
        held(&h).await,
        state::HeldCopies {
            not_written_by_kei: 1,
            read_only: 0
        }
    );

    assert_quiet(&h, 1).await;
    assert_eq!(held(&h).await.not_written_by_kei, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
}

/// #1048: with `edited_as_primary`, a plain filename sync found in place
/// keeps its bytes when the photo is edited; the original is still saved
/// beside it.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_the_plain_name_keeps_a_found_file()
{
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| {
        config.paths.edited_naming = crate::types::EditedNaming::Primary;
    });
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("original")).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("origin@l"))]);
    assert_eq!(h.run().await.zones[0].drain.adopted, 1);

    let edited = edited_asset(&h, "A1", "M1", &jpeg("edit one")).await;
    h.push(edited);
    let report = h.run().await;
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    assert_eq!(report.zones[0].drain.held, 1);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("origin@l"));
    assert_eq!(
        h.file("2023/IMG_0001_original.JPG").unwrap(),
        jpeg("original")
    );
    assert_eq!(held(&h).await.not_written_by_kei, 1);
    assert_quiet(&h, 1).await;
}

/// #1048: `kei import-existing` hands kei the files sync found in place
/// earlier. The version kept back is then downloaded over them, while they
/// still hold the bytes kei recorded.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_import_existing_hands_found_files_to_kei()
 {
    let h = Harness::new().await;
    found_in_place(&h).await;
    new_version_of_the_first_photo(&h).await;
    assert_eq!(h.run().await.zones[0].drain.held, 1);

    let (import, granted) = import_existing(&h).await;
    assert_eq!(downloads(&import), 0);
    // The copy downloaded by kei had the permission already.
    assert_eq!(
        granted,
        state::Granted {
            copies: 1,
            released: 1
        }
    );
    assert_eq!(held(&h).await, state::HeldCopies::default());

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert!(row.may_replace);
    assert_eq!(
        row.sha256.as_deref(),
        Some(sha256_hex(&jpeg("one v2")).as_str())
    );
    assert_quiet(&h, 0).await;
    assert_eq!(import_existing(&h).await.1, state::Granted::default());
}

/// #1048: a file `kei import-existing` adopts is kei's to update.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_a_file_import_existing_adopts_follows_new_versions()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("uno"))]);
    let (import, granted) = import_existing(&h).await;
    assert_eq!((import.zones[0].drain.adopted, downloads(&import)), (1, 0));
    assert_eq!(granted, state::Granted::default(), "adopted as kei's");
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_quiet(&h, 0).await;
}

/// #1048: `kei reconcile --confirm-damage` hands one file sync found in
/// place to kei, so the next sync replaces exactly the confirmed bytes.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_confirmed_damage_hands_over_one_copy()
 {
    let h = Harness::new().await;
    found_in_place(&h).await;
    new_version_of_the_first_photo(&h).await;
    assert_eq!(h.run().await.zones[0].drain.held, 1);

    // `kei reconcile --inspect-path` and `--confirm-damage` with the
    // fingerprint it printed.
    let path = h.photos().join("2023/IMG_0001.JPG");
    let token = format!("{}:7", sha256_hex(&jpeg("uno")));
    let state = h.state().await;
    crate::commands::reconcile::inspect(&state, &h.photos(), &path, Some(&token))
        .await
        .unwrap();
    drop(state);
    assert_eq!(held(&h).await, state::HeldCopies::default());

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert_quiet(&h, 0).await;
}

/// #1048: a copy the previous release carried over is kei's, even when kei
/// had to hash it on takeover.
#[tokio::test]
async fn a_carried_over_copy_hashed_on_takeover_still_follows_new_versions() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("uno"))]);
    let state = h.state().await;
    state
        .insert_imported(vec![state::ImportedCopy {
            path: "2023/IMG_0001.JPG".into(),
            zone: "PrimarySync".into(),
            master: "M1".into(),
            rendition: "original".into(),
            size: 7,
            sha256: None,
            checksum: "old".into(),
            source_sha: None,
            meta_fields: None,
            meta_hash: None,
            may_replace: true,
        }])
        .await
        .unwrap();
    drop(state);
    let first = h.run().await;
    assert_eq!(first.zones[0].drain.adopted, 1);
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
}

/// #1048: a state file from before the permission existed cannot tell a
/// file sync found in place from one kei downloaded, so its copies keep
/// being replaced by new versions as before.
#[tokio::test]
async fn a_file_found_in_place_before_schema_five_still_follows_new_versions() {
    let h = Harness::new().await;
    found_in_place(&h).await;
    // The same rows as a schema 4 build recorded them.
    rusqlite::Connection::open(h.root.path().join("state.sync.db"))
        .unwrap()
        .execute_batch(
            "ALTER TABLE files DROP COLUMN held;
             ALTER TABLE files DROP COLUMN may_replace;
             ALTER TABLE imported DROP COLUMN may_replace;
             PRAGMA user_version = 4;",
        )
        .unwrap();
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_quiet(&h, 0).await;
}

/// #1048: `kei reset state` keeps a file sync found in place the user's.
#[tokio::test]
async fn a_reset_keeps_a_file_sync_found_in_place_the_users() {
    let h = Harness::new().await;
    let owner = account("reset@example.invalid");
    bind_harness(&h, &owner).await;
    found_in_place(&h).await;
    let reset = upgrade::reset(
        &harness_location(&h),
        &owner,
        None,
        reset_lock(&harness_location(&h)),
    )
    .await
    .unwrap();
    assert_eq!(reset.carried, 2);
    let taken = h.run().await;
    assert_eq!(downloads(&taken), 0);
    assert!(!row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h, "Trip/IMG_0002.JPG").await.may_replace);

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.held, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("uno"));
}

/// Two photos named `IMG_0001.JPG` with the same size, and a file at that
/// name that holds the second one's bytes (#1321).
async fn two_photos_one_name_and_size(h: &Harness) -> (Vec<u8>, Vec<u8>) {
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(h, &[("2023/IMG_0001.JPG", b.clone())]);
    (a, b)
}

/// The saved files that hold `bytes`.
fn files_holding(h: &Harness, bytes: &[u8]) -> Vec<String> {
    sorted_files(&h.photos())
        .into_iter()
        .filter(|file| h.file(file).as_deref() == Some(bytes))
        .collect()
}

/// #1321: a file at a planned name was adopted for the first of two photos
/// that share the name and size, so the other photo's bytes stood in for it
/// and it was never downloaded. Neither photo adopts the file now: it stays
/// as it is, untracked, and both photos are downloaded under other names.
#[tokio::test]
#[tracing_test::traced_test]
async fn contract_adoption_needs_one_claimant_two_photos_with_one_name_and_size_are_both_downloaded()
 {
    let h = Harness::new().await;
    let (a, b) = two_photos_one_name_and_size(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (0, 2), "{report:?}");
    assert_eq!(report.zones[0].plan.contested, 1);
    assert!(logs_contain("could belong to more than one photo"));
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001-M1.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001-M1.JPG").unwrap(), a);
    assert_eq!(h.file("2023/IMG_0001-8.JPG").unwrap(), b);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b, "left as it was");
    assert!(
        h.state()
            .await
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .is_none(),
        "no photo claims the file"
    );
    for path in ["2023/IMG_0001-M1.JPG", "2023/IMG_0001-8.JPG"] {
        let row = row_at(&h, path).await;
        assert_eq!(row.state, state::FileState::Done);
        assert!(row.may_replace, "kei downloaded {path}");
    }

    let files = sorted_files(&h.photos());
    assert_eq!(files.len(), 3, "{files:?}");
    assert_quiet(&h, 0).await;
    assert_eq!(sorted_files(&h.photos()), files);
}

/// #1321: once two photos left a file alone, a third photo with the same
/// name and size, listed in a later cycle, does not adopt it either. Its
/// path is free by then, since no row holds it.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_third_photo_does_not_adopt_the_file_left_alone() {
    let h = Harness::new().await;
    let (_, b) = two_photos_one_name_and_size(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");

    let c = jpeg("cccc");
    let m3 = h.master("M3", "IMG_0001.JPG", &c).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (0, 1), "{report:?}");
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001-M1.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
            ("A3".to_owned(), "2023/IMG_0001-M3.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001-M3.JPG").unwrap(), c);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b, "left as it was");
    assert!(
        h.state()
            .await
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .is_none(),
        "no photo claims the file"
    );
    assert_quiet(&h, 0).await;
}

/// #1321: the first photo was planned in an earlier batch, here another
/// library's, so its claim is a row waiting to be hashed.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_claim_planned_earlier_in_the_cycle_is_given_up() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push_to(SHARED, m2);
    h.push_to(SHARED, asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", b.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 2, "{report:?}");
    assert_eq!(
        report
            .zones
            .iter()
            .map(|zone| zone.drain.adopted)
            .sum::<u64>(),
        0
    );
    assert_eq!(files_holding(&h, &a), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(
        files_holding(&h, &b),
        ["2023/IMG_0001-8.JPG", "2023/IMG_0001.JPG"]
    );
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(sorted_files(&h.photos()).len(), 3);
}

/// #1321: sync adopted the file on its own in an earlier cycle, and the
/// second photo is listed later. The first photo's claim is given up, its
/// own bytes are downloaded, and the file is left as it was.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_photo_listed_later_contests_a_file_sync_found() {
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", b.clone())]);
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.adopted, 1);
    let found = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(found.asset, "A1");
    assert!(!found.may_replace);

    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (0, 2), "{report:?}");
    assert_eq!(files_holding(&h, &a), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(
        files_holding(&h, &b),
        ["2023/IMG_0001-8.JPG", "2023/IMG_0001.JPG"]
    );
    let row = row_at(&h, "2023/IMG_0001-M1.JPG").await;
    assert_eq!(
        (row.asset.as_str(), row.state),
        ("A1", state::FileState::Done)
    );
    assert_eq!(row.sha256.as_deref(), Some(sha256_hex(&a).as_str()));
    assert!(row.may_replace);
    assert_quiet(&h, 0).await;
}

/// #1321: `kei import-existing` adopted the file for the first photo and
/// could replace it afterwards. With the second photo deleted in iCloud and
/// a new version of the first, the next sync replaced the only local copy
/// of the second photo. Now the import adopts the file for neither, and the
/// sync leaves it as it was.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_import_existing_never_hands_over_a_contested_file() {
    let h = Harness::new().await;
    let (_a, b) = two_photos_one_name_and_size(&h).await;

    let (import, granted) = import_existing(&h).await;
    assert_eq!(
        (import.zones[0].drain.adopted, downloads(&import)),
        (0, 0),
        "{import:?}"
    );
    assert_eq!(granted, state::Granted::default());
    assert_eq!(import.completeness.pending, 2, "both photos are owed");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);

    // The second photo is deleted in iCloud and the first gets a new
    // version before the next sync.
    h.push(with_fields(
        asset("A2", "M2"),
        json!({"isDeleted": {"value": 1}}),
    ));
    let v2 = jpeg("aaaa v2");
    let m1 = h.master("M1", "IMG_0001.JPG", &v2).await;
    h.push(m1);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
    assert_eq!(
        h.file("2023/IMG_0001.JPG").unwrap(),
        b,
        "the second photo's only local copy"
    );
    assert_eq!(files_holding(&h, &v2), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(sorted_files(&h.photos()).len(), 2);
    assert_quiet(&h, 0).await;
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b);
}

/// A photo saved twice in iCloud is two records of one version: iCloud
/// gives both the same checksum. The file is that version's bytes whichever
/// record adopts it, so it is still adopted, as before #1321.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_two_records_of_one_version_still_adopt() {
    let h = Harness::new().await;
    let bytes = jpeg("same");
    let m1 = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let mut m2 = h.master("M2", "IMG_0001.JPG", &bytes).await;
    m2["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        m1["fields"]["resOriginalRes"]["value"]["fileChecksum"].clone();
    h.push(m1);
    h.push(asset("A1", "M1"));
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", bytes.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (1, 1), "{report:?}");
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_quiet(&h, 0).await;
}

/// The first photo kept its copy at the plain name, uncontested, and the
/// second photo was downloaded under another name.
fn assert_kept_and_new_photo_renamed(h: &Harness, report: &CycleReport, kept: &[u8]) {
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(report), 1, "only the new photo");
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), kept);
}

/// A copy the previous release recorded for its photo is not a claim by
/// name and size, so a new photo with the same name and size leaves it
/// saved (`UPGRADE_KEEPS_SAVED_COPIES`).
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_carried_over_copy_is_not_contested() {
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    let checksum = checksum_of(&m1);
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", a.clone())]);
    let state = h.state().await;
    state
        .insert_imported(vec![state::ImportedCopy {
            path: "2023/IMG_0001.JPG".into(),
            zone: "PrimarySync".into(),
            master: "M1".into(),
            rendition: "original".into(),
            size: 8,
            sha256: Some(sha256_hex(&a)),
            checksum,
            source_sha: None,
            meta_fields: None,
            meta_hash: None,
            may_replace: true,
        }])
        .await
        .unwrap();
    drop(state);

    let report = h.run().await;
    assert_kept_and_new_photo_renamed(&h, &report, &a);
}

/// A copy kei downloaded is not a claim by name and size, so a photo listed
/// later with the same name and size takes another name and leaves it.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_copy_kei_downloaded_is_not_contested() {
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let first = h.run().await;
    assert_eq!(first.zones[0].drain.downloaded, 1, "{first:?}");

    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    let report = h.run().await;
    assert_kept_and_new_photo_renamed(&h, &report, &a);
    assert_eq!(h.file("2023/IMG_0001-8.JPG").unwrap(), b);
    assert_quiet(&h, 0).await;
}

/// A file sync found in place and the user then handed to kei with
/// `kei import-existing` is not a claim by name and size either.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_copy_the_user_handed_over_is_not_contested() {
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", a.clone())]);
    let first = h.run().await;
    assert_eq!(first.zones[0].drain.adopted, 1, "{first:?}");
    assert!(!row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    let (_, granted) = import_existing(&h).await;
    assert_eq!(granted.copies, 1);
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);

    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    let report = h.run().await;
    assert_kept_and_new_photo_renamed(&h, &report, &a);
    assert_quiet(&h, 0).await;
}
