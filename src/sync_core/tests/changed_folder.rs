//! A changed download folder setting: kei follows it only when the new folder holds the saved
//! copies.

use super::*;

/// Points the download folder setting at `new-folder` beside the photos.
fn use_new_folder(h: &Harness) -> PathBuf {
    *h.tweak.lock().unwrap() = Some(new_folder);
    h.photos().with_file_name("new-folder")
}

/// The copies [`library_with_album`] saves.
const SAVED: [&str; 2] = ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"];

/// The cycle stopped for a changed folder setting before reading iCloud or
/// touching either folder, and kei still records the old folder with its
/// saved copies.
async fn assert_change_refused(h: &Harness, report: &CycleReport, pages: usize, media: usize) {
    assert_change_refused_with(h, report, pages, media, &SAVED).await;
}

/// [`assert_change_refused`] for a library that saved `saved`.
async fn assert_change_refused_with(
    h: &Harness,
    report: &CycleReport,
    pages: usize,
    media: usize,
    saved: &[&str],
) {
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(
        error.contains(&format!("{} saved copies", saved.len())),
        "{error}"
    );
    // Every refusal offers `kei reconcile`, except for a file kei cannot
    // check: reconcile would stop on the same file.
    assert_eq!(
        error.contains("kei reconcile"),
        !error.contains("has a file kei cannot check"),
        "{error}"
    );
    assert!(
        error.contains(&h.photos().display().to_string()),
        "names the old folder: {error}"
    );
    assert_cycle_failed(report, &error);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(h).await, media, "nothing is downloaded");
    assert_eq!(
        sorted_files(&h.photos()),
        saved,
        "the old folder is left as it was"
    );
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(h.photos()),
        "the old folder stays recorded"
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!(
        (
            completeness.done,
            completeness.modified,
            completeness.pending
        ),
        (u64::try_from(saved.len()).unwrap(), 0, 0)
    );
    state.close().await.unwrap();
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_that_does_not_exist_stops()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    let (location, owner) = bound_location(&h).await;
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await
    else {
        panic!("startup sees the missing folder");
    };
    assert!(before_start.contains("does not exist"), "{before_start}");
    assert!(before_start.contains("2 saved copies"), "{before_start}");
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("does not exist"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;
    assert!(!moved.exists(), "the new folder is not created");
    // Nothing was recorded, so the next cycle stops the same way.
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
    assert_change_refused(&h, &again, pages, media).await;
    assert!(!moved.exists());

    // Starting over: `kei reconcile` against the configured folder owes
    // every copy again, which leaves no saved copy to look for.
    let state = h.state().await;
    let missing = super::missing_saved_copies(&state, &moved).await.unwrap();
    assert_eq!(missing.len(), 2);
    assert_eq!(state.owe_again_at(missing, Vec::new()).await.unwrap(), 2);
    state.close().await.unwrap();
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, moved.clone()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved)
    );
    state.close().await.unwrap();
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_without_the_copies_stops()
{
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(&moved).unwrap();
    let (location, owner) = bound_location(&h).await;
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    // An empty folder, such as an unmounted mount point, stops at startup.
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await
    else {
        panic!("startup sees the empty folder");
    };
    assert!(before_start.contains("is empty"), "{before_start}");
    let report = h.run().await;
    assert!(
        report.stopped.as_deref().unwrap().contains("is empty"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;

    // A folder with other files, such as a mistyped path, needs every copy
    // looked for, so only the cycle stops.
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::write(moved.join("2023/IMG_9999.JPG"), b"someone else's").unwrap();
    std::fs::write(moved.join("notes.txt"), b"notes").unwrap();
    assert_eq!(
        super::unmounted_folder_before_start(location.clone(), owner.clone(), moved.clone()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("holds none of them"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_9999.JPG", "notes.txt"],
        "the new folder is left as it was"
    );

    // Setting the folder back syncs on as before.
    *h.tweak.lock().unwrap() = None;
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, h.photos()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
}

/// A path kei cannot look at in the new folder stops the cycle like any
/// other folder problem instead of failing it, so watch mode keeps running.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_kei_cannot_check_stops() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(&moved).unwrap();
    // A folder that links to itself: looking up a photo below it fails
    // with an error that is not "not found". Root can read anything, so a
    // permission error cannot stand in for it here.
    std::os::unix::fs::symlink("2023", moved.join("2023")).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("has a file kei cannot check"), "{error}");
    assert!(error.contains("2023/IMG_0001.JPG"), "{error}");
    assert!(error.contains("mounted and responding"), "{error}");
    assert_change_refused(&h, &report, pages, media).await;
    let again = h.run().await;
    assert_eq!(
        again.stopped, report.stopped,
        "the next cycle stops the same way"
    );
    assert_change_refused(&h, &again, pages, media).await;
    // `kei reconcile` stops on the same file, which is why the message
    // does not offer it.
    let state = h.state().await;
    let error = super::changed_folder(&state, &moved).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("2023/IMG_0001.JPG"),
        "{error:#}"
    );
    state.close().await.unwrap();
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_shutdown_ends_the_look_in_a_changed_folder()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(moved.join("notes.txt"), b"notes").unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let cancel = CancellationToken::new();
    cancel.cancel();
    let report = h.run_with(&cancel).await;
    assert!(report.interrupted, "{report:?}");
    assert_eq!(report.stopped, None);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("interrupted")
    );
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(h.photos()),
        "nothing is recorded"
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!((completeness.done, completeness.pending), (2, 0));
    state.close().await.unwrap();

    // The next run looks again, and stops for the folder.
    let report = h.run().await;
    assert!(
        report
            .stopped
            .as_deref()
            .unwrap()
            .contains("holds none of them"),
        "{report:?}"
    );
    assert_change_refused(&h, &report, pages, media).await;
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_lets_a_moved_backup_sync_on() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::rename(h.photos(), &moved).unwrap();
    let (location, owner) = bound_location(&h).await;
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, moved.clone()).await,
        super::FolderAtStart::Ready
    );
    let media = media_requests(&h).await;

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, media);
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    assert_eq!(state.completeness().await.unwrap().done, 2);
    state.close().await.unwrap();
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
}

/// #1325: a folder that holds other photos at some of the saved copies'
/// paths, such as a camera import or another backup with the same layout,
/// is not a moved backup.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_with_other_photos_at_the_saved_paths_stops()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    let other = jpeg("another camera's photo");
    std::fs::write(moved.join("2023/IMG_0001.JPG"), &other).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("holds none of them"), "{error}");
    assert!(
        error.contains("different from the copies kei saved"),
        "{error}"
    );
    assert_change_refused(&h, &report, pages, media).await;
    assert_eq!(sorted_files(&moved), ["2023/IMG_0001.JPG"]);
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        other
    );
    // Nothing was recorded, so the next cycle stops the same way.
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
    assert_change_refused(&h, &again, pages, media).await;

    // `kei reconcile` against the configured folder uses it as it is: the
    // file that differs is kept and counted as locally modified, and the
    // missing copy is owed again, with the folder recorded at once.
    let state = h.state().await;
    let (previous, look) = super::changed_folder(&state, &moved)
        .await
        .unwrap()
        .expect("the folder setting changed");
    assert_eq!(previous, h.photos().display().to_string());
    assert_eq!(look.missing, ["Trip/IMG_0002.JPG"]);
    assert_eq!(look.changed, ["2023/IMG_0001.JPG"]);
    assert_eq!(
        super::use_folder(&state, &moved, look.missing, look.changed)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    state.close().await.unwrap();

    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        other
    );
    assert_eq!(
        std::fs::read(moved.join("Trip/IMG_0002.JPG")).unwrap(),
        jpeg("two")
    );
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "the old folder is left as it was"
    );
    let quiet = h.run().await;
    assert_eq!(quiet.stopped, None, "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(quiet.completeness.modified, 1);
    assert_eq!(
        std::fs::read(moved.join("2023/IMG_0001.JPG")).unwrap(),
        other
    );
}

/// #1325: in a moved backup, a file whose length is not the length of the
/// copy kei saved, such as one another program rewrote, is kept as it is
/// and counted as locally modified instead of as a saved copy.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_moved_backup_keeps_a_changed_file_as_locally_modified()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let moved = use_new_folder(&h);
    std::fs::rename(h.photos(), &moved).unwrap();
    let edited = jpeg("two, tagged by another program");
    std::fs::write(moved.join("Trip/IMG_0002.JPG"), &edited).unwrap();
    let media = media_requests(&h).await;

    let report = h.run().await;
    assert_eq!(report.stopped, None, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved.clone())
    );
    let completeness = state.completeness().await.unwrap();
    assert_eq!(
        (
            completeness.done,
            completeness.modified,
            completeness.pending
        ),
        (1, 1, 0)
    );
    state.close().await.unwrap();
    assert_eq!(
        std::fs::read(moved.join("Trip/IMG_0002.JPG")).unwrap(),
        edited
    );

    let quiet = h.run().await;
    assert_eq!(quiet.stopped, None, "{quiet:?}");
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
    assert_eq!(quiet.completeness.modified, 1);
    assert_eq!(
        std::fs::read(moved.join("Trip/IMG_0002.JPG")).unwrap(),
        edited
    );
}

/// #1325: one file that matches by chance does not make a folder full of
/// other photos a moved backup.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_changed_folder_with_more_files_that_differ_than_match_stops()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    assert!(h.run().await.complete());
    let saved = [
        "2023/IMG_0001.JPG",
        "2023/IMG_0003.JPG",
        "Trip/IMG_0002.JPG",
    ];
    assert_eq!(sorted_files(&h.photos()), saved);
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::create_dir_all(moved.join("Trip")).unwrap();
    // The same length as the saved copy, so it matches.
    std::fs::write(moved.join("2023/IMG_0001.JPG"), jpeg("eno")).unwrap();
    std::fs::write(moved.join("2023/IMG_0003.JPG"), jpeg("someone's three")).unwrap();
    std::fs::write(moved.join("Trip/IMG_0002.JPG"), jpeg("someone's two")).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("2 differ"), "{error}");
    assert!(error.contains("only 1 matches"), "{error}");
    assert_change_refused_with(&h, &report, pages, media, &saved).await;
    assert_eq!(
        sorted_files(&moved),
        saved,
        "the new folder is left as it was"
    );
    let again = h.run().await;
    assert_eq!(again.stopped, report.stopped);
}

/// A copy that matches by length does not vouch for copies kei found in
/// place: those have no length kei can trust, so a sample of them is
/// hashed even when the lengths alone would accept the folder.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_hashes_copies_found_in_place_even_when_lengths_match()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    // Two copies are found in place with the length iCloud gives.
    std::fs::create_dir_all(h.photos().join("2023")).unwrap();
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), jpeg("eno")).unwrap();
    std::fs::write(h.photos().join("2023/IMG_0003.JPG"), jpeg("eerht")).unwrap();
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    assert_eq!(first.zones[0].drain.adopted, 2, "{first:?}");
    let saved = [
        "2023/IMG_0001.JPG",
        "2023/IMG_0003.JPG",
        "Trip/IMG_0002.JPG",
    ];
    let moved = use_new_folder(&h);
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::create_dir_all(moved.join("Trip")).unwrap();
    // The downloaded copy matches by length; the found ones have their
    // lengths but other bytes.
    std::fs::write(moved.join("Trip/IMG_0002.JPG"), jpeg("owt")).unwrap();
    std::fs::write(moved.join("2023/IMG_0001.JPG"), jpeg("one")).unwrap();
    std::fs::write(moved.join("2023/IMG_0003.JPG"), jpeg("three")).unwrap();
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().expect("the cycle stops");
    assert!(error.contains("2 differ"), "{error}");
    assert_change_refused_with(&h, &report, pages, media, &saved).await;
}

/// #1325 follow-up: kei always hashes the sample, keeps hashing while the
/// sample is mixed and the folder is not yet shown to match, and stops at
/// the file and byte limits.
#[test]
fn hashing_a_changed_folder_stops_when_it_can_tell_or_at_its_limits() {
    let look = |matched: usize, changed: usize| super::FolderLook {
        matched,
        changed: vec![String::new(); changed],
        ..super::FolderLook::default()
    };
    let sample = |compared, matched, read| super::ByteSample {
        compared,
        matched,
        rest: 0,
        read,
    };
    let sample_size = super::HASH_SAMPLE;
    let mixed = sample(sample_size, 4, 0);
    // The sample itself is always hashed.
    assert!(!sample(3, 0, 0).enough(3, &look(0, 9)));
    // Unanimous samples decide; a mixed one goes on until the folder's
    // matches reach its differences.
    assert!(sample(sample_size, sample_size, 0).enough(sample_size, &look(8, 20)));
    assert!(sample(sample_size, 0, 0).enough(sample_size, &look(1, 20)));
    assert!(!mixed.enough(sample_size, &look(4, 9)));
    assert!(mixed.enough(sample_size, &look(9, 9)));
    // Copies left unhashed count at the sample's rate both ways: a mixed
    // sample with many left goes on even when the hashed side balances.
    let rest = super::ByteSample {
        rest: 100,
        ..sample(sample_size, 2, 0)
    };
    assert!(!rest.enough(sample_size, &look(9, 9)));
    assert!(rest.enough(sample_size, &look(60, 9)));
    // The limits end a mixed sample.
    assert!(mixed.enough(super::HASH_LIMIT_FILES, &look(4, 9)));
    assert!(sample(sample_size, 4, super::HASH_LIMIT_BYTES).enough(sample_size, &look(4, 9)));
    // The copies left unhashed are expected to match at the sample's rate.
    let rated = super::ByteSample { rest: 100, ..mixed };
    assert_eq!(rated.expected(), 50);
    assert_eq!(super::ByteSample::default().expected(), 0);
}

#[test]
fn a_changed_folder_that_cannot_be_read_is_worded_by_its_error() {
    let problem = super::new_folder_stop(
        Path::new("/new"),
        "/old",
        3,
        "cannot be read: permission denied",
        Some("Check that the user kei runs as can read and write it (in Docker, PUID and PGID)."),
    );
    assert!(
        problem.starts_with(
            "The download folder changed from /old to /new, but /new cannot be read: permission denied."
        ),
        "{problem}"
    );
    assert!(problem.contains("PUID"), "{problem}");
    assert!(!problem.contains("reconcile"), "{problem}");
    let problem = super::new_folder_stop(Path::new("/new"), "/old", 3, "is empty", None);
    assert!(
        problem.contains("3 saved copies recorded in /old"),
        "{problem}"
    );
    assert!(
        problem.contains("set [download].directory back to /old"),
        "{problem}"
    );
    assert!(problem.contains("kei reconcile"), "{problem}");
}
