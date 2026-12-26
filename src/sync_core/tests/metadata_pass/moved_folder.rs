//! A changed download folder holding copies kei rewrote with embedded metadata.

use super::*;

/// Embeds metadata, as [`rating`] does, into `new-folder` beside the
/// photos.
fn rating_in_new_folder(config: &mut CoreConfig) {
    rating(config);
    super::new_folder(config);
}

/// #1325: a copy kei rewrote with embedded metadata no longer has the
/// length iCloud gave, so a changed folder is checked by the bytes of a
/// few copies instead. A file with the length iCloud gave, such as the
/// same photo in another backup without metadata, is not kei's copy.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_checks_copies_kei_rewrote_by_their_bytes()
{
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(rating);
    let m1 = h.master("M1", "IMG_0001.JPG", &small_jpeg()).await;
    h.push(m1);
    h.push(favorite("A1", "M1", true));
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].metadata.written, 1, "{first:?}");
    let saved = h.file("2023/IMG_0001.JPG").unwrap();
    assert_ne!(saved, small_jpeg(), "the rating was embedded");

    *h.tweak.lock().unwrap() = Some(rating_in_new_folder);
    let moved = h.photos().with_file_name("new-folder");
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::write(moved.join("2023/IMG_0001.JPG"), small_jpeg()).unwrap();
    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("holds none of them"), "{error}");
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        small_jpeg()
    );
    let state = h.state().await;
    assert_eq!(
        super::super::recorded_directory(&state).await.unwrap(),
        Some(h.photos())
    );
    state.close().await.unwrap();

    // The backup itself, moved, holds the bytes kei recorded.
    std::fs::remove_dir_all(&moved).unwrap();
    std::fs::rename(h.photos(), &moved).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].metadata.written, 0, "{report:?}");
    assert_eq!(report.zones[0].metadata.modified, 0, "{report:?}");
    let state = h.state().await;
    assert_eq!(
        super::super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    assert_eq!(state.completeness().await.unwrap().done, 1);
    state.close().await.unwrap();
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        saved
    );
}

/// #1325: copies kei rewrote count too when the lengths alone would
/// stop a moved backup: a few files another program changed do not
/// outvote the copies only their bytes can confirm.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_compares_rewritten_copies_before_refusing()
{
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(rating);
    for (master, asset_name, name) in [("M1", "A1", "IMG_0001.JPG"), ("M2", "A2", "IMG_0002.JPG")] {
        let m = h.master(master, name, &small_jpeg()).await;
        h.push(m);
        h.push(favorite(asset_name, master, true));
    }
    for (master, asset_name, name, tag) in [
        ("M3", "A3", "IMG_0003.JPG", "three"),
        ("M4", "A4", "IMG_0004.JPG", "four"),
        ("M5", "A5", "IMG_0005.JPG", "five"),
    ] {
        let m = h.master(master, name, &jpeg(tag)).await;
        h.push(m);
        h.push(asset(asset_name, master));
    }
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].metadata.written, 2, "{first:?}");

    *h.tweak.lock().unwrap() = Some(rating_in_new_folder);
    let moved = h.photos().with_file_name("new-folder");
    std::fs::rename(h.photos(), &moved).unwrap();
    // Two of the three copies kei can check by length were changed.
    std::fs::write(moved.join("2023/IMG_0003.JPG"), jpeg("three, retagged")).unwrap();
    std::fs::write(moved.join("2023/IMG_0004.JPG"), jpeg("four, retagged")).unwrap();
    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    let state = h.state().await;
    assert_eq!(
        super::super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!((completeness.done, completeness.modified), (3, 2));
    state.close().await.unwrap();
}

/// A library of `rewritten` photos kei embeds a rating into, so only
/// their bytes identify them, and `downloaded` photos it keeps as
/// downloaded, synced into the photos folder. Returns the downloaded
/// copies' paths and their tags.
async fn rewritten_and_downloaded(
    h: &Harness,
    rewritten: usize,
    downloaded: usize,
) -> (Vec<String>, Vec<String>) {
    *h.tweak.lock().unwrap() = Some(rating);
    for n in 0..rewritten {
        let (master, name) = (format!("RM{n}"), format!("IMG_1{n:03}.JPG"));
        let m = h.master(&master, &name, &small_jpeg()).await;
        h.push(m);
        h.push(favorite(&format!("RA{n}"), &master, true));
    }
    let mut paths = Vec::new();
    let mut tags = Vec::new();
    for n in 0..downloaded {
        let (master, name, tag) = (
            format!("DM{n}"),
            format!("IMG_2{n:03}.JPG"),
            format!("downloaded {n}"),
        );
        let m = h.master(&master, &name, &jpeg(&tag)).await;
        h.push(m);
        h.push(asset(&format!("DA{n}"), &master));
        paths.push(format!("2023/{name}"));
        tags.push(tag);
    }
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(
        first.zones[0].metadata.written,
        u64::try_from(rewritten).unwrap(),
        "{first:?}"
    );
    (paths, tags)
}

/// The paths of the copies [`rewritten_and_downloaded`] rewrote.
fn rewritten_paths(rewritten: usize) -> Vec<String> {
    (0..rewritten)
        .map(|n| format!("2023/IMG_1{n:03}.JPG"))
        .collect()
}

/// Moves the photos folder to `new-folder` and points the config at it.
fn move_rewritten_backup(h: &Harness) -> PathBuf {
    *h.tweak.lock().unwrap() = Some(rating_in_new_folder);
    let moved = h.photos().with_file_name("new-folder");
    std::fs::rename(h.photos(), &moved).unwrap();
    moved
}

/// #1325 follow-up: more files that differ by length than the copies
/// kei hashes do not stop a moved backup when every hashed copy matches.
/// The copies left unhashed count as matching too.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_counts_unhashed_rewritten_copies_when_every_hashed_one_matches()
 {
    let h = Harness::new().await;
    let (downloaded, tags) = rewritten_and_downloaded(&h, 12, 10).await;
    let moved = move_rewritten_backup(&h);
    for (path, tag) in downloaded.iter().zip(&tags) {
        std::fs::write(moved.join(path), jpeg(&format!("{tag}, retagged"))).unwrap();
    }
    let before = snapshot(&moved);

    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].metadata.written, 0, "{report:?}");
    let state = h.state().await;
    assert_eq!(
        super::super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!((completeness.done, completeness.modified), (12, 10));
    state.close().await.unwrap();
    let after: Vec<_> = snapshot(&moved)
        .into_iter()
        .map(|(p, (b, _))| (p, b))
        .collect();
    let before: Vec<_> = before.into_iter().map(|(p, (b, _))| (p, b)).collect();
    assert_eq!(after, before, "no file was written");

    let quiet = h.run().await;
    assert_eq!(quiet.stopped, None, "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(quiet.completeness.modified, 10);
}

/// #1325 follow-up: when most hashed copies match but not all, the copies
/// left unhashed do not count: the files kei compared decide.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_decides_by_the_compared_files_when_the_sample_is_mixed()
 {
    let h = Harness::new().await;
    let (downloaded, tags) = rewritten_and_downloaded(&h, 12, 3).await;
    let moved = move_rewritten_backup(&h);
    for (path, tag) in downloaded.iter().zip(&tags) {
        std::fs::write(moved.join(path), jpeg(&format!("{tag}, retagged"))).unwrap();
    }
    // Shorter than the rest, so they are among the 8 hashed.
    for path in &rewritten_paths(3) {
        std::fs::write(moved.join(path), b"short").unwrap();
    }

    // 5 match and 6 differ, with 4 left unhashed.
    let before = snapshot(&moved);
    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("6 differ"), "{error}");
    assert!(error.contains("only 5 match"), "{error}");
    assert!(error.contains("did not compare the other 4"), "{error}");
    assert!(error.contains("Of the 8 files like them"), "{error}");
    assert!(error.contains("compare, 3 differ"), "{error}");
    assert_eq!(snapshot(&moved), before, "the new folder is left as it was");

    // With one of them as kei saved it, 6 match and 5 differ.
    std::fs::write(moved.join(&downloaded[0]), jpeg(&tags[0])).unwrap();
    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    let state = h.state().await;
    assert_eq!(
        super::super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!((completeness.done, completeness.modified), (10, 5));
    state.close().await.unwrap();
    for path in &rewritten_paths(3) {
        assert_eq!(std::fs::read(moved.join(path)).unwrap(), b"short");
    }
}

/// #1325 follow-up: when the hashed copies differ, the copies left unhashed
/// count as differing too, so files that match by length do not outvote
/// them, and the message says kei did not compare them.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_says_which_rewritten_copies_it_did_not_compare()
 {
    let h = Harness::new().await;
    rewritten_and_downloaded(&h, 12, 10).await;
    let moved = move_rewritten_backup(&h);
    for path in &rewritten_paths(12) {
        std::fs::write(moved.join(path), b"another photo").unwrap();
    }
    let before = snapshot(&moved);

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("8 differ"), "{error}");
    assert!(error.contains("only 10 match"), "{error}");
    assert!(error.contains("did not compare the other 4"), "{error}");
    assert!(error.contains("compare, 8 differ"), "{error}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(snapshot(&moved), before, "the new folder is left as it was");
    let state = h.state().await;
    assert_eq!(
        super::super::recorded_directory(&state).await.unwrap(),
        Some(h.photos())
    );
    state.close().await.unwrap();
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
}
