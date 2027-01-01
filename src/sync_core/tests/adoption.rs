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
/// name whose bytes match neither photo (#1321, #1452).
async fn two_photos_one_name_and_size(h: &Harness) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let (a, b, other) = (jpeg("aaaa"), jpeg("bbbb"), jpeg("xxxx"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(h, &[("2023/IMG_0001.JPG", other.clone())]);
    (a, b, other)
}

/// The saved files that hold `bytes`.
fn files_holding(h: &Harness, bytes: &[u8]) -> Vec<String> {
    sorted_files(&h.photos())
        .into_iter()
        .filter(|file| h.file(file).as_deref() == Some(bytes))
        .collect()
}

/// #1321 / #1452: when a file at a planned name matches neither of two photos
/// sharing the name and size, neither photo adopts it: it stays as it is,
/// untracked, and both photos are downloaded under other names.
#[tokio::test]
#[tracing_test::traced_test]
async fn contract_adoption_needs_one_claimant_two_photos_with_one_name_and_size_are_both_downloaded()
 {
    let h = Harness::new().await;
    let (a, b, other) = two_photos_one_name_and_size(&h).await;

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
    assert_eq!(
        h.file("2023/IMG_0001.JPG").unwrap(),
        other,
        "left as it was"
    );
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

/// #1321 / #1452: once two photos left an unproven file alone, a third photo
/// with the same name and size whose checksum also does not match does not
/// adopt it either. Its path is free by then, since no row holds it.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_third_photo_does_not_adopt_the_file_left_alone() {
    let h = Harness::new().await;
    let (_, _, other) = two_photos_one_name_and_size(&h).await;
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
    assert_eq!(
        h.file("2023/IMG_0001.JPG").unwrap(),
        other,
        "left as it was"
    );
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

/// #1321 / #1452: the first photo was planned in an earlier batch, here another
/// library's, so its claim is a row waiting to be hashed. When the file matches
/// neither photo, the claim is given up and both are downloaded.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_claim_planned_earlier_in_the_cycle_is_given_up() {
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let (a, b, other) = (jpeg("aaaa"), jpeg("bbbb"), jpeg("xxxx"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push_to(SHARED, m2);
    h.push_to(SHARED, asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", other.clone())]);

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
    assert_eq!(files_holding(&h, &b), ["2023/IMG_0001-8.JPG"]);
    assert_eq!(files_holding(&h, &other), ["2023/IMG_0001.JPG"]);
    let quiet = h.run().await;
    assert!(quiet.complete(), "{quiet:?}");
    assert_eq!(downloads(&quiet), 0);
    assert_eq!(sorted_files(&h.photos()).len(), 3);
}

/// #1321 / #1452: sync adopted an unproven file on its own in an earlier cycle,
/// and the second photo is listed later. When the file matches neither photo,
/// the first photo's claim is given up, both download their own bytes, and the
/// file is left as it was.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_photo_listed_later_contests_a_file_sync_found() {
    let h = Harness::new().await;
    let (a, b, other) = (jpeg("aaaa"), jpeg("bbbb"), jpeg("xxxx"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", other.clone())]);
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
    assert_eq!(files_holding(&h, &b), ["2023/IMG_0001-8.JPG"]);
    assert_eq!(files_holding(&h, &other), ["2023/IMG_0001.JPG"]);
    let row = row_at(&h, "2023/IMG_0001-M1.JPG").await;
    assert_eq!(
        (row.asset.as_str(), row.state),
        ("A1", state::FileState::Done)
    );
    assert_eq!(row.sha256.as_deref(), Some(sha256_hex(&a).as_str()));
    assert!(row.may_replace);
    assert_quiet(&h, 0).await;
}

/// #1321 / #1452: `kei import-existing` never adopts or hands over a contested
/// file whose bytes match neither photo.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_import_existing_never_hands_over_a_contested_file() {
    let h = Harness::new().await;
    let (_a, _b, other) = two_photos_one_name_and_size(&h).await;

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
        other,
        "unproven contested file stayed untouched"
    );
    assert_eq!(files_holding(&h, &v2), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(sorted_files(&h.photos()).len(), 2);
    assert_quiet(&h, 0).await;
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), other);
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

/// An unproven file sync found in place and the user then handed to kei with
/// `kei import-existing` is not a claim by name and size: kei may replace
/// it, as it may a copy it downloaded or carried over. A photo listed later
/// with the same name and size takes another name and leaves it.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_a_copy_the_user_handed_over_is_not_contested() {
    let h = Harness::new().await;
    let (a, b, other) = (jpeg("aaaa"), jpeg("bbbb"), jpeg("xxxx"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", other.clone())]);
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
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1, "only the new photo");
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), other);
    assert_quiet(&h, 0).await;
}

/// #1452 PR 3: a file sync finds at a planned path whose bytes match iCloud's
/// `fileChecksum` is proven to be that photo, so kei records `source_sha = sha256`
/// and `may_replace = 1`. Later iCloud versions replace it while untouched,
/// without holding it as "not written by kei; needs you", and local edits
/// afterwards are still protected by `REPLACE_REQUIRES_RECORDED_BYTES`.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_checksum_proven_file_is_owned_by_kei()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("one"))]);

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(
        (
            first.zones[0].drain.adopted,
            first.zones[0].drain.downloaded
        ),
        (1, 1)
    );
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert!(row.may_replace, "proven iCloud bytes grant ownership");
    let expected_sha = sha256_hex(&jpeg("one"));
    assert_eq!(row.sha256.as_deref(), Some(expected_sha.as_str()));
    let source_sha: Option<String> = rusqlite::Connection::open(h.state_path())
        .unwrap()
        .query_row(
            "SELECT source_sha FROM files WHERE path = '2023/IMG_0001.JPG'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(source_sha.as_deref(), Some(expected_sha.as_str()));
    assert_eq!(held(&h).await, state::HeldCopies::default());

    // A newer version in iCloud replaces the proven file while untouched.
    new_version_of_the_first_photo(&h).await;
    let updated = h.run().await;
    assert!(updated.complete(), "{updated:?}");
    assert_eq!(updated.zones[0].drain.held, 0);
    assert_eq!(updated.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;

    // A local edit afterwards is still protected by REPLACE_REQUIRES_RECORDED_BYTES.
    write_files(&h, &[("2023/IMG_0001.JPG", jpeg("edited"))]);
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v3")).await;
    h.push(m1);
    let kept = h.run().await;
    assert_eq!(kept.zones[0].drain.downloaded, 0);
    assert_eq!(kept.completeness.modified, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("edited"));
    assert_eq!(held(&h).await, state::HeldCopies::default());
}

/// #1452 PR 3: an unrecognized iCloud checksum format (not 21 bytes starting
/// with `0x01`) cannot prove ownership, so a file sync finds in place keeps
/// `may_replace = 0` and `source_sha = NULL` and is held as not written by kei.
#[tokio::test]
async fn contract_adopted_copy_replace_requires_explicit_import_unknown_checksum_format_keeps_hold()
{
    let h = Harness::new().await;
    let bytes = jpeg("one");
    let mut m1 = h.master("M1", "IMG_0001.JPG", &bytes).await;
    let mut bogus = [0x42_u8; 21];
    bogus[0] = 0x02;
    m1["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        json!(base64::engine::general_purpose::STANDARD.encode(bogus));
    h.push(m1);
    h.push(asset("A1", "M1"));
    write_files(&h, &[("2023/IMG_0001.JPG", bytes.clone())]);

    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.adopted, 1);
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert!(!row.may_replace, "unknown checksum format must fail closed");
    let source_sha: Option<String> = rusqlite::Connection::open(h.state_path())
        .unwrap()
        .query_row(
            "SELECT source_sha FROM files WHERE path = '2023/IMG_0001.JPG'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(source_sha.is_none());

    new_version_of_the_first_photo(&h).await;
    let second = h.run().await;
    assert_eq!(second.zones[0].drain.held, 1);
    assert_eq!(held(&h).await.not_written_by_kei, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), bytes);
}

/// #1452 PR 3: when two photos share a name and size in the same batch and the
/// file on disk matches one photo's iCloud checksum, that photo adopts the file
/// and the other photo takes a collision name (or adopts its own collision file).
#[tokio::test]
async fn contract_adoption_needs_one_claimant_matching_checksum_settles_same_batch_and_collision_name()
 {
    // Case 1: newcomer (A2) matches the file at the plain path.
    let h = Harness::new().await;
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push(m2);
    h.push(asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", b.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.adopted, drain.downloaded), (1, 1), "{report:?}");
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(&h),
        [
            ("A1".to_owned(), "2023/IMG_0001-M1.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001.JPG".to_owned()),
        ]
    );
    assert_eq!(h.file("2023/IMG_0001-M1.JPG").unwrap(), a);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), b);
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert_eq!(sorted_files(&h.photos()).len(), 2);
    assert_quiet(&h, 0).await;

    // Case 2: holder (A1) matches the plain path AND newcomer (A2) matches its
    // collision name (`IMG_0001-8.JPG`): both adopt with zero downloads.
    let h2 = Harness::new().await;
    let m1 = h2.master("M1", "IMG_0001.JPG", &a).await;
    h2.push(m1);
    h2.push(asset("A1", "M1"));
    let m2 = h2.master("M2", "IMG_0001.JPG", &b).await;
    h2.push(m2);
    h2.push(asset("A2", "M2"));
    write_files(
        &h2,
        &[
            ("2023/IMG_0001.JPG", a.clone()),
            ("2023/IMG_0001-8.JPG", b.clone()),
        ],
    );

    let report2 = h2.run().await;
    assert!(report2.complete(), "{report2:?}");
    assert_eq!(
        (
            report2.zones[0].drain.adopted,
            report2.zones[0].drain.downloaded
        ),
        (2, 0),
        "{report2:?}"
    );
    assert_eq!(report2.zones[0].plan.contested, 0);
    assert_eq!(
        row_paths(&h2),
        [
            ("A1".to_owned(), "2023/IMG_0001.JPG".to_owned()),
            ("A2".to_owned(), "2023/IMG_0001-8.JPG".to_owned()),
        ]
    );
    assert!(row_at(&h2, "2023/IMG_0001.JPG").await.may_replace);
    assert!(row_at(&h2, "2023/IMG_0001-8.JPG").await.may_replace);
    assert_quiet(&h2, 0).await;
}

/// #1452 PR 3: contested files are also settled by checksum across libraries
/// (earlier batch in the same cycle) and across cycles (when cycle 1 adopted
/// the file unproven and cycle 2 lists the real owner).
#[tokio::test]
async fn contract_adoption_needs_one_claimant_matching_checksum_settles_across_libraries_and_cycles()
 {
    let (a, b) = (jpeg("aaaa"), jpeg("bbbb"));

    // Cross-library in one cycle: A1 in PrimarySync, A2 in SharedSync, disk has b.
    let h = Harness::new().await;
    h.zones.lock().unwrap().push(SHARED.into());
    let m1 = h.master("M1", "IMG_0001.JPG", &a).await;
    h.push(m1);
    h.push(asset("A1", "M1"));
    let m2 = h.master("M2", "IMG_0001.JPG", &b).await;
    h.push_to(SHARED, m2);
    h.push_to(SHARED, asset("A2", "M2"));
    write_files(&h, &[("2023/IMG_0001.JPG", b.clone())]);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(downloads(&report), 1, "{report:?}");
    assert_eq!(
        report
            .zones
            .iter()
            .map(|zone| zone.drain.adopted)
            .sum::<u64>(),
        1
    );
    assert_eq!(files_holding(&h, &a), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(files_holding(&h, &b), ["2023/IMG_0001.JPG"]);
    let a2_row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(a2_row.asset, "A2");
    assert!(a2_row.may_replace);

    // Cross-cycle: cycle 1 has only A1 while disk holds A2's bytes `b` (unproven).
    // Cycle 2 lists A2: A1 moves to IMG_0001-M1.JPG and downloads `a`; A2 adopts
    // IMG_0001.JPG with zero duplicate download.
    let h2 = Harness::new().await;
    let m1 = h2.master("M1", "IMG_0001.JPG", &a).await;
    h2.push(m1);
    h2.push(asset("A1", "M1"));
    write_files(&h2, &[("2023/IMG_0001.JPG", b.clone())]);
    let first = h2.run().await;
    assert_eq!(first.zones[0].drain.adopted, 1);
    let unproven = row_at(&h2, "2023/IMG_0001.JPG").await;
    assert_eq!(unproven.asset, "A1");
    assert!(!unproven.may_replace);

    let m2 = h2.master("M2", "IMG_0001.JPG", &b).await;
    h2.push(m2);
    h2.push(asset("A2", "M2"));
    let second = h2.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(
        (
            second.zones[0].drain.adopted,
            second.zones[0].drain.downloaded
        ),
        (1, 1),
        "{second:?}"
    );
    assert_eq!(files_holding(&h2, &a), ["2023/IMG_0001-M1.JPG"]);
    assert_eq!(files_holding(&h2, &b), ["2023/IMG_0001.JPG"]);
    let owned = row_at(&h2, "2023/IMG_0001.JPG").await;
    assert_eq!(owned.asset, "A2");
    assert!(owned.may_replace);
    assert_quiet(&h2, 0).await;
}

/// #1452 PR 3: a third photo whose checksum matches a contested file adopts it
/// whether it arrives in the same batch or in a later cycle, while `import-existing`
/// also adopts the proven owner and unknown checksum formats still fail closed.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_third_photo_and_import_existing_settle_by_checksum() {
    let (a, b, c) = (jpeg("aaaa"), jpeg("bbbb"), jpeg("cccc"));

    // 1. Same batch: A1, A2, A3 all share IMG_0001.JPG; disk holds A3's bytes `c`.
    let h = Harness::new().await;
    for (m, asst, bytes) in [("M1", "A1", &a), ("M2", "A2", &b), ("M3", "A3", &c)] {
        let master = h.master(m, "IMG_0001.JPG", bytes).await;
        h.push(master);
        h.push(asset(asst, m));
    }
    write_files(&h, &[("2023/IMG_0001.JPG", c.clone())]);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(
        (
            report.zones[0].drain.adopted,
            report.zones[0].drain.downloaded
        ),
        (1, 2),
        "{report:?}"
    );
    assert_eq!(report.zones[0].plan.contested, 0);
    assert_eq!(row_at(&h, "2023/IMG_0001.JPG").await.asset, "A3");
    assert!(row_at(&h, "2023/IMG_0001.JPG").await.may_replace);
    assert_eq!(sorted_files(&h.photos()).len(), 3);
    assert_quiet(&h, 0).await;

    // 2. Later cycle: cycle 1 has A1 and A2 leaving `c` alone; cycle 2 lists A3,
    //    which proves `c` via `same_size_copy_beside` and adopts it with 0 downloads.
    let h2 = Harness::new().await;
    for (m, asst, bytes) in [("M1", "A1", &a), ("M2", "A2", &b)] {
        let master = h2.master(m, "IMG_0001.JPG", bytes).await;
        h2.push(master);
        h2.push(asset(asst, m));
    }
    write_files(&h2, &[("2023/IMG_0001.JPG", c.clone())]);
    let first = h2.run().await;
    assert_eq!(
        (
            first.zones[0].drain.adopted,
            first.zones[0].drain.downloaded
        ),
        (0, 2)
    );
    let m3 = h2.master("M3", "IMG_0001.JPG", &c).await;
    h2.push(m3);
    h2.push(asset("A3", "M3"));
    let second = h2.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(
        (
            second.zones[0].drain.adopted,
            second.zones[0].drain.downloaded
        ),
        (1, 0),
        "{second:?}"
    );
    assert_eq!(row_at(&h2, "2023/IMG_0001.JPG").await.asset, "A3");
    assert!(row_at(&h2, "2023/IMG_0001.JPG").await.may_replace);
    assert_quiet(&h2, 0).await;

    // 3. `import-existing`: A1 (a), A2 (b), disk holds `b` -> A2 adopts, A1 stays pending.
    let h3 = Harness::new().await;
    let m1 = h3.master("M1", "IMG_0001.JPG", &a).await;
    h3.push(m1);
    h3.push(asset("A1", "M1"));
    let m2 = h3.master("M2", "IMG_0001.JPG", &b).await;
    h3.push(m2);
    h3.push(asset("A2", "M2"));
    write_files(&h3, &[("2023/IMG_0001.JPG", b.clone())]);
    let (import, _) = import_existing(&h3).await;
    assert_eq!((import.zones[0].drain.adopted, downloads(&import)), (1, 0));
    assert_eq!(import.completeness.pending, 1);
    assert_eq!(row_at(&h3, "2023/IMG_0001.JPG").await.asset, "A2");
    assert!(row_at(&h3, "2023/IMG_0001.JPG").await.may_replace);

    // 4. Unknown checksum format (0x02) on contested path fails closed.
    let h4 = Harness::new().await;
    let mut m1 = h4.master("M1", "IMG_0001.JPG", &a).await;
    let mut m2 = h4.master("M2", "IMG_0001.JPG", &b).await;
    let mut ck1 = [0x11_u8; 21];
    ck1[0] = 0x02;
    let mut ck2 = [0x22_u8; 21];
    ck2[0] = 0x02;
    m1["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        json!(base64::engine::general_purpose::STANDARD.encode(ck1));
    m2["fields"]["resOriginalRes"]["value"]["fileChecksum"] =
        json!(base64::engine::general_purpose::STANDARD.encode(ck2));
    h4.push(m1);
    h4.push(asset("A1", "M1"));
    h4.push(m2);
    h4.push(asset("A2", "M2"));
    write_files(&h4, &[("2023/IMG_0001.JPG", b.clone())]);
    let unknown = h4.run().await;
    assert_eq!(
        (
            unknown.zones[0].drain.adopted,
            unknown.zones[0].drain.downloaded
        ),
        (0, 2)
    );
    assert_eq!(unknown.zones[0].plan.contested, 1);

    // 5. A contested file reached through a symlinked folder inside the download
    //    directory fails closed and is never adopted even when its bytes match.
    #[cfg(unix)]
    {
        let h5 = Harness::new().await;
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("IMG_0001.JPG"), &b).unwrap();
        std::fs::create_dir_all(h5.photos()).unwrap();
        std::os::unix::fs::symlink(outside.path(), h5.photos().join("2023")).unwrap();
        let m1 = h5.master("M1", "IMG_0001.JPG", &a).await;
        let m2 = h5.master("M2", "IMG_0001.JPG", &b).await;
        h5.push(m1);
        h5.push(asset("A1", "M1"));
        h5.push(m2);
        h5.push(asset("A2", "M2"));
        let report = h5.run().await;
        assert_eq!(report.zones[0].drain.adopted, 0, "{report:?}");
        assert_eq!(report.zones[0].plan.contested, 1, "{report:?}");
    }
}

/// Regression test (#1508): when an earlier cycle left a contested file alone,
/// and a later cycle plans a non-matching photo before the matching owner and
/// another record of the same version in one batch, the matching owner clears
/// `taken.contested` so `plan.contested` stays 0 and the duplicate record takes
/// a collision name instead of hitting a UNIQUE path error.
#[tokio::test]
async fn contract_adoption_needs_one_claimant_later_cycle_batch_clears_contested_for_proven_owner()
{
    let (a, b, c, d) = (jpeg("aaaa"), jpeg("bbbb"), jpeg("cccc"), jpeg("dddd"));

    // Cycle 1: A1 (a) and A2 (b) contest IMG_0001.JPG holding d -> leave it untracked.
    let h = Harness::new().await;
    for (m, asst, bytes) in [("M1", "A1", &a), ("M2", "A2", &b)] {
        let master = h.master(m, "IMG_0001.JPG", bytes).await;
        h.push(master);
        h.push(asset(asst, m));
    }
    write_files(&h, &[("2023/IMG_0001.JPG", d.clone())]);
    let first = h.run().await;
    assert_eq!(
        (
            first.zones[0].drain.adopted,
            first.zones[0].drain.downloaded
        ),
        (0, 2),
        "{first:?}"
    );
    assert_eq!(first.zones[0].plan.contested, 1);

    // Cycle 2: one batch has A3 (c, mismatch), A4 (d, proven owner), and A5 (d,
    // another record of the same version). A4 adopts IMG_0001.JPG, A3 and A5
    // download to collision names, and `plan.contested` is 0.
    let m3 = h.master("M3", "IMG_0001.JPG", &c).await;
    let m4 = h.master("M4", "IMG_0001.JPG", &d).await;
    let m5 = h.master("M5", "IMG_0001.JPG", &d).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    h.push(m4);
    h.push(asset("A4", "M4"));
    h.push(m5);
    h.push(asset("A5", "M5"));

    let second = h.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(
        (
            second.zones[0].drain.adopted,
            second.zones[0].drain.downloaded
        ),
        (1, 2),
        "{second:?}"
    );
    assert_eq!(second.zones[0].plan.contested, 0, "{second:?}");
    let owned = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(owned.asset, "A4");
    assert!(owned.may_replace);
    assert_eq!(sorted_files(&h.photos()).len(), 5);
    assert_quiet(&h, 0).await;
}
