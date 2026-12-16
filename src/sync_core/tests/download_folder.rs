//! A download folder that is missing, emptied, unmounted, linked or unable to publish without
//! replacing.

use super::*;

/// Wait until the file server has received `count` media downloads, so a
/// test can act while they are in flight instead of after a guessed sleep.
#[cfg(unix)]
async fn media_requests_reach(h: &Harness, count: usize) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let seen = media_requests(h).await;
        if seen >= count {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {seen} of {count} media downloads reached the server"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_new_download_folder_gets_every_copy_not_moved_along() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    // Move one copy along by hand; the other stays behind.
    let moved = h.photos().with_file_name("moved");
    std::fs::create_dir_all(moved.join("2023")).unwrap();
    std::fs::rename(
        h.photos().join("2023/IMG_0001.JPG"),
        moved.join("2023/IMG_0001.JPG"),
    )
    .unwrap();
    *h.tweak.lock().unwrap() = Some(|config| {
        let moved = config.directory.with_file_name("moved");
        config.directory = moved.clone();
        config.paths.directory = std::sync::Arc::from(moved.as_path());
    });

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&moved),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_eq!(
        sorted_files(&h.photos()),
        ["Trip/IMG_0002.JPG"],
        "the old folder is left as it was"
    );
    let state = h.state().await;
    assert_eq!(
        super::recorded_directory(&state).await.unwrap(),
        Some(moved)
    );
    state.close().await.unwrap();
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain.downloaded, 0);
}

/// Twenty photos, planned in name order.
async fn twenty_photos(h: &Harness) {
    for index in 1..=20 {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master(
                &format!("M{index:02}"),
                &file,
                &jpeg(&format!("photo {index}")),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_missing_folder_stops_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    // The share is unmounted, and its mount point is gone with it.
    let away = h.photos().with_file_name("unmounted");
    std::fs::rename(h.photos(), &away).unwrap();
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let pages = h.pages_served();
    let media = media_requests(&h).await;

    let (location, owner) = bound_location(&h).await;
    let super::FolderAtStart::Stop(before_start) =
        super::unmounted_folder_before_start(location.clone(), owner.clone(), h.photos()).await
    else {
        panic!("startup sees the missing folder");
    };
    assert!(before_start.contains("is missing"), "{before_start}");

    let report = h.run().await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("is missing"), "{error}");
    assert!(error.contains("2 saved copies"), "{error}");
    assert!(error.contains("kei reconcile"), "{error}");
    assert_cycle_failed(&report, &error);
    assert!(!h.photos().exists(), "the folder is not created");
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    let state = h.state().await;
    let run = state.last_run().await.unwrap().unwrap();
    assert_eq!(run.outcome.as_deref(), Some("failed"));
    assert_eq!(state.completeness().await.unwrap().done, 2);
    assert_eq!(
        state
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .unwrap()
            .state,
        state::FileState::Done,
        "saved copies are not owed again"
    );
    state.close().await.unwrap();

    // The share is back: the cycle runs and saves only the new photo.
    std::fs::rename(&away, h.photos()).unwrap();
    assert_eq!(
        super::unmounted_folder_before_start(location, owner, h.photos()).await,
        super::FolderAtStart::Ready
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0003.JPG",
            "Trip/IMG_0002.JPG"
        ]
    );
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_an_empty_mount_point_stops_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    // The share is unmounted; the empty mount point stays.
    let share = h.photos().with_file_name("share");
    std::fs::rename(h.photos(), &share).unwrap();
    std::fs::create_dir(h.photos()).unwrap();
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));
    let media = media_requests(&h).await;

    let report = h.run().await;
    let error = report.stopped.clone().unwrap();
    assert!(error.contains("is empty, so it looks unmounted"), "{error}");
    assert!(error.contains("2 saved copies"), "{error}");
    assert_cycle_failed(&report, &error);
    assert!(entries(&h.photos()).is_empty(), "nothing is written there");
    assert_eq!(media_requests(&h).await, media);

    // The share is mounted again.
    std::fs::remove_dir(h.photos()).unwrap();
    std::fs::rename(&share, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1, "only the new photo");
    assert_eq!(
        sorted_files(&h.photos()),
        [
            "2023/IMG_0001.JPG",
            "2023/IMG_0003.JPG",
            "Trip/IMG_0002.JPG"
        ]
    );
    let before = snapshot(&h.photos());
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(snapshot(&h.photos()), before);
}

/// A download folder on a filesystem with neither hard links nor a
/// no-replace rename, such as exFAT on macOS, stops the cycle before iCloud
/// is read: every download would fail, and none may replace a file. Nothing
/// is written to the folder, and the copies are saved once the folder can
/// take them. The test runs on the first cycle, after a cycle it stopped,
/// and when the folder's filesystem changes, as when another drive is
/// mounted there. The macOS platform tests run the real case on an exFAT
/// disk image.
/// A linked folder inside the download folder is never followed: not the
/// album folder a copy goes straight into, and not a year folder whose
/// month folder kei would create through it. The copies stay owed and
/// fail each cycle, nothing lands outside, and once real folders take the
/// links' place the next cycle saves them.
#[cfg(unix)]
#[tokio::test]
async fn contract_publish_stays_below_download_folder_linked_folders_are_never_followed() {
    use std::os::unix::fs::symlink;

    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = "%Y/%m".into());
    library_with_album(&h).await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir(outside.path().join("year")).unwrap();
    std::fs::create_dir(outside.path().join("album")).unwrap();
    std::fs::create_dir(h.photos()).unwrap();
    symlink(outside.path().join("year"), h.photos().join("2023")).unwrap();
    symlink(outside.path().join("album"), h.photos().join("Trip")).unwrap();

    for _cycle in 0..2 {
        let report = h.run().await;
        assert!(!report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 0, "{report:?}");
        assert_eq!(sorted_files(outside.path()), Vec::<String>::new());
        assert_eq!(
            std::fs::read_dir(outside.path().join("year"))
                .unwrap()
                .count(),
            0,
            "no month folder is created through the link"
        );
        let state = h.state().await;
        let failed = state.list_files(&[state::FileState::Failed]).await.unwrap();
        assert_eq!(failed.len(), 2, "{failed:?}");
        for file in &failed {
            let error = file.last_error.as_deref().unwrap_or_default();
            assert!(error.contains("is a link"), "{}: {error}", file.path);
        }
        assert_eq!(state.completeness().await.unwrap().done, 0);
        state.close().await.unwrap();
    }

    std::fs::remove_file(h.photos().join("2023")).unwrap();
    std::fs::remove_file(h.photos().join("Trip")).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(sorted_files(outside.path()), Vec::<String>::new());
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two"));
    assert_quiet(&h, 0).await;
}

/// A download folder that is itself a link, to another disk say, is
/// followed; only the folders inside it must be real.
#[cfg(unix)]
#[tokio::test]
async fn a_download_folder_that_is_a_link_is_followed() {
    let h = Harness::new().await;
    *h.tweak.lock().unwrap() = Some(|config| config.paths.folder_structure = String::new());
    library_with_album(&h).await;
    let disk = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(disk.path(), h.photos()).unwrap();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_eq!(
        sorted_files(disk.path()),
        ["IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    assert_quiet(&h, 0).await;
}

#[tokio::test]
async fn contract_download_folder_must_publish_without_replacing_stops_the_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    // A new backup: the folder does not exist yet, so its parent is tested.
    assert!(!h.photos().exists());
    let refused = crate::download::file::refuse_publication_for_tests(h.photos().parent().unwrap());
    let pages = h.pages_served();
    let media = media_requests(&h).await;
    let report = h.run().await;
    let error = report.stopped.clone().unwrap();
    assert!(
        error.contains("cannot save a file without risking replacing one already there"),
        "{error}"
    );
    assert_cycle_failed(&report, &error);
    assert_eq!(h.pages_served(), pages, "iCloud is not read");
    assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
    assert!(!h.photos().exists(), "the folder is not created");
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    state.close().await.unwrap();
    // A stopped cycle tests again.
    let report = h.run().await;
    assert_eq!(report.stopped.as_deref(), Some(error.as_str()));

    drop(refused);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 2);
    assert_quiet(&h, 0).await;

    // Another drive mounted at the folder that cannot take copies.
    #[cfg(unix)]
    {
        let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
        h.push(m3);
        h.push(asset("A3", "M3"));
        let media = media_requests(&h).await;
        let before = snapshot(&h.photos());
        let device = crate::fs_util::device_id(&h.photos()).unwrap();
        crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
        let refused = crate::download::file::refuse_publication_for_tests(&h.photos());
        let report = h.run().await;
        assert_eq!(report.stopped.as_deref(), Some(error.as_str()));
        assert_cycle_failed(&report, &error);
        assert_eq!(media_requests(&h).await, media, "nothing is downloaded");
        assert_eq!(snapshot(&h.photos()), before, "nothing is written there");
        assert_eq!(h.state().await.completeness().await.unwrap().done, 2);

        drop(refused);
        crate::fs_util::set_test_device(&h.photos(), None);
        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        assert_eq!(report.zones[0].drain.downloaded, 1, "only the new photo");
        assert_eq!(
            sorted_files(&h.photos()),
            [
                "2023/IMG_0001.JPG",
                "2023/IMG_0003.JPG",
                "Trip/IMG_0002.JPG"
            ]
        );
        assert_quiet(&h, 0).await;
    }
}

#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_lets_copies_deleted_on_purpose_sync_on() {
    let h = Harness::new().await;
    twenty_photos(&h).await;
    assert!(h.run().await.complete());
    // Every copy but one is deleted on purpose.
    let files = sorted_files(&h.photos());
    let keep = files[10].clone();
    for file in &files {
        if *file != keep {
            std::fs::remove_file(h.photos().join(file)).unwrap();
        }
    }

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.stopped, None);
    // A normal sync does not check saved copies; `kei reconcile` does.
    assert_eq!(report.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()), std::slice::from_ref(&keep));
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(sorted_files(&h.photos()), [keep]);
}

/// An importer such as Immich or PhotoPrism that moves photos out of the
/// download folder leaves its year and album folders behind. That folder is
/// not empty, so syncing carries on, as it did before the check.
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_lets_an_importer_empty_the_folders() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    for file in sorted_files(&h.photos()) {
        std::fs::remove_file(h.photos().join(file)).unwrap();
    }
    assert_eq!(entries(&h.photos()), ["2023", "Trip"]);
    let m3 = h.master("M3", "IMG_0003.JPG", &jpeg("three")).await;
    h.push(m3);
    h.push(asset("A3", "M3"));

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.stopped, None);
    assert_eq!(report.zones[0].drain.downloaded, 1, "only the new photo");
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0003.JPG"]);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0003.JPG"]);
}

/// The folder goes away while downloads run: kei does not create it again
/// on the local disk, stops the cycle, and finishes once it is back.
// Unix only: the test simulates the unmount by renaming the download folder
// while downloads hold files open in it, and Windows refuses to rename a
// folder with open files. The Windows test below removes a drive instead.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_folder_unmounted_mid_cycle_is_not_recreated()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    for index in 3..=12 {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master_delayed(
                &format!("M{index:02}"),
                &file,
                &jpeg(&file),
                std::time::Duration::from_millis(800),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
    let away = h.photos().with_file_name("unmounted");
    let before = media_requests(&h).await;
    let unmount = async {
        // Each download takes 800 ms, so the first is still writing.
        media_requests_reach(&h, before + 1).await;
        std::fs::rename(h.photos(), &away).unwrap();
    };
    let (report, ()) = tokio::join!(h.run(), unmount);
    let problem = report.stopped.clone().expect("the cycle stops");
    assert!(problem.contains("went away during the sync"), "{problem}");
    assert!(!h.photos().exists(), "the folder is not created again");
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    state.close().await.unwrap();

    std::fs::rename(&away, h.photos()).unwrap();
    // Copies that failed mid-write are retried on the next cycle.
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 12);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// Every zone listed to the end, then the download folder went away during
/// downloads. The upgrade cleanup must wait: it would find none of the
/// carried-over files and lose the list of leftovers. The next full cycle
/// lets it run.
#[cfg(unix)]
#[tokio::test]
async fn contract_upgrade_cleanup_requires_validated_state_waits_after_a_stopped_cycle() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    let first = h.run().await;
    assert!(upgrade::cycle_allows_cleanup(&first), "{first:?}");
    for index in 3..=6 {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master_delayed(
                &format!("M{index:02}"),
                &file,
                &jpeg(&file),
                std::time::Duration::from_millis(800),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
    let away = h.photos().with_file_name("unmounted");
    let before = media_requests(&h).await;
    let unmount = async {
        media_requests_reach(&h, before + 1).await;
        std::fs::rename(h.photos(), &away).unwrap();
    };
    let (stopped, ()) = tokio::join!(h.run(), unmount);
    assert!(stopped.stopped.is_some(), "{stopped:?}");
    assert!(
        stopped
            .zones
            .iter()
            .all(|zone| zone.caught_up && zone.error.is_none() && !zone.indexing),
        "every zone listed, so only the stop holds the cleanup back: {stopped:?}"
    );
    assert!(!upgrade::cycle_allows_cleanup(&stopped));

    std::fs::rename(&away, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert!(upgrade::cycle_allows_cleanup(&report));
}

/// A drive letter that `subst` maps to a folder, removed when dropped.
#[cfg(windows)]
struct SubstDrive(char);

/// The name of the folder a [`SubstDrive`] maps, so a mapping left by an
/// aborted run can be told apart from the user's own.
#[cfg(windows)]
const SUBST_FOLDER: &str = "kei-subst-drive";

#[cfg(windows)]
impl SubstDrive {
    /// Map the last free letter from D to Z to `folder`, which is named
    /// [`SUBST_FOLDER`]. Mappings an aborted run left to a deleted folder of
    /// that name are removed first.
    fn map(folder: &Path) -> Self {
        assert!(folder.ends_with(SUBST_FOLDER), "{}", folder.display());
        let mut mapped = HashSet::new();
        for (letter, target) in subst_mappings() {
            if target.ends_with(SUBST_FOLDER) && !target.exists() && subst(letter, "/d".as_ref()) {
                continue;
            }
            mapped.insert(letter);
        }
        let free = ('D'..='Z')
            .rev()
            .find(|letter| !mapped.contains(letter) && !Path::new(&format!("{letter}:\\")).exists())
            .expect("a drive letter is free");
        assert!(subst(free, folder.as_os_str()), "subst maps {free}:");
        Self(free)
    }

    fn root(&self) -> PathBuf {
        PathBuf::from(format!("{}:\\", self.0))
    }
}

#[cfg(windows)]
impl Drop for SubstDrive {
    fn drop(&mut self) {
        subst(self.0, "/d".as_ref());
    }
}

/// Run `subst <letter>: <arg>`, as a user maps or removes a drive.
#[cfg(windows)]
fn subst(letter: char, arg: &std::ffi::OsStr) -> bool {
    std::process::Command::new("subst")
        .arg(format!("{letter}:"))
        .arg(arg)
        .status()
        .is_ok_and(|status| status.success())
}

/// The letters `subst` has mapped, and their folders. It lists each as
/// `Z:\: => C:\folder`.
#[cfg(windows)]
fn subst_mappings() -> Vec<(char, PathBuf)> {
    let output = std::process::Command::new("subst").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (drive, target) = line.split_once(" => ")?;
            let letter = drive.chars().next()?.to_ascii_uppercase();
            Some((letter, PathBuf::from(target.trim())))
        })
        .collect()
}

/// The Windows form of the test above: the download folder is on a drive
/// letter, and the drive goes away while downloads run and a saved copy on
/// it is open. `subst` stands in for the removed drive.
#[cfg(windows)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_drive_removed_mid_cycle_is_not_recreated()
 {
    let mut h = Harness::new().await;
    let backing = h.root.path().join(SUBST_FOLDER);
    std::fs::create_dir(&backing).unwrap();
    let drive = SubstDrive::map(&backing);
    h.photos_at = Some(drive.root().join("photos"));
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    assert_eq!(
        sorted_files(&backing.join("photos")),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "the copies went through the drive letter"
    );
    delayed_photos(&h, 3, 12, 800).await;
    let open = std::fs::File::open(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    let letter = drive.0;
    let requested = media_requests(&h).await;
    let remove = async {
        // Remove the drive once the first new download is under way.
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while media_requests(&h).await == requested {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a download starts");
        let removed = tokio::task::spawn_blocking(move || subst(letter, "/d".as_ref()))
            .await
            .unwrap();
        assert!(removed, "subst removes a drive with open files");
    };
    let (report, ()) = tokio::join!(h.run(), remove);
    drop(open);
    let problem = report.stopped.clone().expect("the cycle stops");
    assert!(problem.contains("went away during the sync"), "{problem}");
    // The folder behind the drive holds only what the first cycle
    // published: no new folder, no new copy and no partial file.
    assert_eq!(entries(&backing), ["photos"]);
    assert_eq!(entries(&backing.join("photos")), ["2023", "Trip"]);
    assert_eq!(
        sorted_files(&backing.join("photos")),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"]
    );
    let state = h.state().await;
    assert_eq!(
        state.last_run().await.unwrap().unwrap().outcome.as_deref(),
        Some("failed")
    );
    state.close().await.unwrap();

    // The drive is back: copies that failed mid-write are retried.
    assert!(subst(letter, backing.as_os_str()), "map the drive again");
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 12);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[tokio::test]
async fn the_startup_folder_check_reads_only_its_own_account() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let (location, _owner) = bound_location(&h).await;
    std::fs::rename(h.photos(), h.photos().with_file_name("unmounted")).unwrap();
    let other = AccountOwner::configured("other@example.invalid", "com");
    assert_eq!(
        super::unmounted_folder_before_start(location.clone(), other, h.photos()).await,
        super::FolderAtStart::Unknown,
        "another account's state is no proof of a new backup"
    );
    let missing = access::Location {
        legacy: h.root.path().join("none.db"),
        current: h.root.path().join("none.sync.db"),
    };
    assert_eq!(
        super::unmounted_folder_before_start(
            missing,
            AccountOwner::configured("me@example.invalid", "com"),
            h.photos()
        )
        .await,
        super::FolderAtStart::Ready,
        "no state: a new backup"
    );
}

/// Photos `first..=last`, each download taking `delay`.
async fn delayed_photos(h: &Harness, first: usize, last: usize, delay: u64) {
    for index in first..=last {
        let file = format!("IMG_{index:04}.JPG");
        let record = h
            .master_delayed(
                &format!("M{index:02}"),
                &file,
                &jpeg(&file),
                std::time::Duration::from_millis(delay),
            )
            .await;
        h.push(record);
        h.push(asset(&format!("A{index:02}"), &format!("M{index:02}")));
    }
}

/// The folder goes away while every download is already writing: each one
/// fails on its own and the drain finishes, and the cycle still stops.
// Unix only: the test simulates the unmount by renaming the download folder
// while downloads hold files open in it, and Windows refuses to rename a
// folder with open files.
// `contract_download_folder_must_hold_saved_copies_a_drive_removed_mid_cycle_is_not_recreated`
// covers a removed Windows drive.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_folder_gone_after_every_download_started_stops_the_cycle()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    delayed_photos(&h, 3, 4, 800).await;
    let away = h.photos().with_file_name("unmounted");
    let before = media_requests(&h).await;
    let unmount = async {
        // Both downloads have started and each takes 800 ms.
        media_requests_reach(&h, before + 2).await;
        std::fs::rename(h.photos(), &away).unwrap();
    };
    let (report, ()) = tokio::join!(h.run(), unmount);
    assert!(
        report
            .stopped
            .as_deref()
            .is_some_and(|problem| problem.contains("went away")),
        "{report:?}"
    );
    assert!(!h.photos().exists(), "the folder is not created again");

    std::fs::rename(&away, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 4);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// An empty mount point replaces the drive while downloads run: the folder
/// still exists, but on another filesystem, so no folder is created in it.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_folder_on_another_filesystem_mid_cycle_gets_nothing()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    delayed_photos(&h, 3, 12, 800).await;
    let device = crate::fs_util::device_id(&h.photos()).unwrap_or(0);
    let before = media_requests(&h).await;
    let unmount = async {
        // Each download takes 800 ms, so the first is still writing.
        media_requests_reach(&h, before + 1).await;
        crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
    };
    let (report, ()) = tokio::join!(h.run(), unmount);
    crate::fs_util::set_test_device(&h.photos(), None);
    assert!(
        report
            .stopped
            .as_deref()
            .is_some_and(|problem| problem.contains("went away")),
        "{report:?}"
    );
    // Downloads that had not started stay owed.
    assert!(report.completeness.pending > 0, "{report:?}");

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(sorted_files(&h.photos()).len(), 12);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// Something wrote into the mount point after an unmount, so the folder is
/// not empty, but it is on another filesystem than the last cycle saw and
/// holds none of the saved copies: the cycle stops.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_mount_point_on_another_filesystem_stops_the_cycle()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let share = h.photos().with_file_name("share");
    std::fs::rename(h.photos(), &share).unwrap();
    std::fs::create_dir_all(h.photos().join("Trip")).unwrap();
    let device = crate::fs_util::device_id(&share).unwrap_or(0);
    crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
    let report = h.run().await;
    crate::fs_util::set_test_device(&h.photos(), None);
    let problem = report.stopped.clone().expect("the cycle stops");
    assert!(problem.contains("another filesystem"), "{problem}");
    assert_eq!(entries(&h.photos()), ["Trip"], "nothing is written there");

    // The share is mounted again.
    std::fs::remove_dir_all(h.photos()).unwrap();
    std::fs::rename(&share, h.photos()).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain, drain::DrainStats::default());
}

/// A share mounted again under a new filesystem id, as NFS and FUSE mounts
/// can be, still holds the saved copies, so syncing carries on and the new
/// id is remembered.
#[cfg(unix)]
#[tokio::test]
async fn contract_download_folder_must_hold_saved_copies_a_remount_with_a_new_id_keeps_syncing() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert!(h.run().await.complete());
    let device = crate::fs_util::device_id(&h.photos()).unwrap_or(0);
    crate::fs_util::set_test_device(&h.photos(), Some(device + 1));
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.stopped, None);
    let state = h.state().await;
    assert_eq!(
        state.get_kv(super::DEVICE_KEY).await.unwrap(),
        Some((device + 1).to_string())
    );
    state.close().await.unwrap();
    crate::fs_util::set_test_device(&h.photos(), None);
    let quiet = h.run().await;
    assert!(quiet.complete());
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

#[test]
fn an_unreadable_download_folder_is_worded_by_its_error() {
    let (problem, advice) =
        super::unreadable_folder(&std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    assert!(problem.contains("permission denied"), "{problem}");
    assert!(advice.contains("PUID"), "{advice}");
    assert!(
        !advice.contains("reconcile") && !advice.contains("mounted"),
        "{advice}"
    );
    let (problem, advice) = super::unreadable_folder(&std::io::Error::other("stale file handle"));
    assert!(problem.contains("stale file handle"), "{problem}");
    assert!(
        advice.contains("mounted") && !advice.contains("reconcile"),
        "{advice}"
    );
}
