//! New iCloud versions replace a copy only while it holds the bytes kei recorded.

use super::*;

#[tokio::test]
async fn contract_replace_requires_recorded_bytes_new_versions_replace_only_untouched_files() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let edited = h.photos().join("Trip/IMG_0002.JPG");
    std::fs::write(&edited, jpeg("edited locally")).unwrap();

    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.modified, 1, "{report:?}");
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("edited locally"));
    assert_eq!(sorted_files(&h.photos()).len(), 2);
}

/// #1308: a locally modified copy whose file holds the bytes kei recorded
/// again is kei's again. The next cycle saves the version it held back, and
/// the cycle after that has nothing to do.
#[tokio::test]
async fn a_locally_modified_copy_restored_to_its_recorded_bytes_is_updated_again() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("Trip/IMG_0002.JPG");
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, jpeg("edited locally")).unwrap();
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    let report = h.run().await;
    assert_eq!(report.zones[0].drain.modified, 1);
    assert_eq!(
        row_at(&h, "Trip/IMG_0002.JPG").await.state,
        state::FileState::Modified
    );

    // Still changed: kept, nothing downloaded.
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("edited locally"));

    // Restored: the held-back version replaces it.
    std::fs::write(&path, &saved).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two v2"));
    let row = row_at(&h, "Trip/IMG_0002.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("two v2"))));
    assert_eq!(sorted_files(&h.photos()).len(), 2);

    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), jpeg("two v2"));
}

/// On a filesystem that cannot swap two files, such as an SMB share on
/// macOS, a new version replaces the copy by moving the old one aside
/// first, instead of failing every cycle. Nothing is left beside it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn contract_replace_requires_recorded_bytes_without_swaps_a_new_version_moves_the_old_aside()
{
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let files = sorted_files(&h.photos());
    let _refused = crate::download::file::refuse_swaps_for_tests(&h.photos());
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.failed, 0, "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(sorted_files(&h.photos()), files);
    let quiet = h.run().await;
    assert_eq!(quiet.zones[0].drain, drain::DrainStats::default());
}

/// A replacement that finished before kei stopped is recorded only after
/// its folder is synced, as any publication is. While the folder cannot be
/// synced, the copy stays owed; once it can, the next cycle records the new
/// version without downloading it.
#[tokio::test]
async fn contract_restart_resumes_owed_work_a_finished_replacement_is_recorded_after_its_folder_syncs()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    // A replacement published the new version, then kei stopped before
    // recording it.
    std::fs::write(h.photos().join("2023/IMG_0001.JPG"), jpeg("one v2")).unwrap();
    edit_state(
        &h,
        "UPDATE files SET pending_sha = ?1 WHERE path = '2023/IMG_0001.JPG'",
        rusqlite::params![sha256_hex(&jpeg("one v2"))],
    );
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    let requests = media_requests(&h).await;

    let failing = crate::fs_util::fail_folder_syncs_for_tests(&h.photos().join("2023"));
    let report = h.run().await;
    drop(failing);
    assert_eq!(report.zones[0].drain.downloaded, 0, "{report:?}");
    assert_eq!(report.zones[0].drain.failed, 1, "{report:?}");
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one"))));

    edit_state(
        &h,
        "UPDATE files SET retry_at = NULL WHERE path = '2023/IMG_0001.JPG'",
        [],
    );
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(media_requests(&h).await, requests, "nothing was downloaded");
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one v2"))));
    assert_eq!(row.pending_sha, None);
}

/// #1308: a locally modified copy kei did not write stays locally modified
/// when its file holds the recorded bytes again; only the user hands it to
/// kei (#1048).
#[tokio::test]
async fn a_restored_copy_kei_did_not_write_is_not_taken_back() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("Trip/IMG_0002.JPG");
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, jpeg("edited locally")).unwrap();
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    h.run().await;
    edit_state(
        &h,
        "UPDATE files SET may_replace = 0 WHERE path = ?1",
        ["Trip/IMG_0002.JPG"],
    );
    std::fs::write(&path, &saved).unwrap();

    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert_eq!(report.zones[0].drain.held, 0);
    assert_eq!(h.file("Trip/IMG_0002.JPG").unwrap(), saved);
    assert_eq!(
        row_at(&h, "Trip/IMG_0002.JPG").await.state,
        state::FileState::Modified
    );
}

/// #1308: a locally modified copy whose file is gone stays locally
/// modified; only a file holding the recorded bytes is taken back.
#[tokio::test]
async fn a_missing_locally_modified_copy_is_not_taken_back() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("Trip/IMG_0002.JPG");
    std::fs::write(&path, jpeg("edited locally")).unwrap();
    let m2 = h.master("M2", "IMG_0002.JPG", &jpeg("two v2")).await;
    h.push(m2);
    h.run().await;
    std::fs::remove_file(&path).unwrap();

    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1, "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 0);
    assert!(!path.exists());
    assert_eq!(
        row_at(&h, "Trip/IMG_0002.JPG").await.state,
        state::FileState::Modified
    );
}

/// On a Linux filesystem that cannot swap two files, a new version's
/// replacement moves the old copy aside first. When a run stopped with it
/// there, the next cycle finishes the job. With nothing at the copy's path,
/// the old copy goes back and the new version then replaces it. With the new
/// version already in place, the old copy goes because it holds the bytes
/// the row recorded, and the new version is recorded without a request.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn contract_replace_requires_recorded_bytes_a_stopped_move_aside_is_finished_next_cycle() {
    use sha2::Digest as _;
    let aside = |copy: &Path| {
        let name = copy.file_name().unwrap().as_encoded_bytes();
        copy.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)))
    };
    for installed in [false, true] {
        let h = Harness::new().await;
        library_with_album(&h).await;
        h.run().await;
        let files = sorted_files(&h.photos());
        let copy = h.photos().join("2023/IMG_0001.JPG");
        let moved = aside(&copy);
        std::fs::rename(&copy, &moved).unwrap();
        if installed {
            std::fs::write(&copy, jpeg("one v2")).unwrap();
            edit_state(
                &h,
                "UPDATE files SET pending_sha = ?1 WHERE path = '2023/IMG_0001.JPG'",
                rusqlite::params![sha256_hex(&jpeg("one v2"))],
            );
        }
        let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
        h.push(m1);
        let requests = media_requests(&h).await;

        let report = h.run().await;
        assert!(report.complete(), "{report:?}");
        // A replacement found finished counts as saved, with no request.
        assert_eq!(report.zones[0].drain.downloaded, 1);
        assert_eq!(
            media_requests(&h).await - requests,
            usize::from(!installed),
            "installed={installed}"
        );
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
        assert!(!moved.exists(), "installed={installed}");
        let row = row_at(&h, "2023/IMG_0001.JPG").await;
        assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one v2"))));
        assert_eq!(row.pending_sha, None);
        assert_eq!(sorted_files(&h.photos()), files);

        let quiet = h.run().await;
        assert_eq!(quiet.zones[0].drain.downloaded, 0);
        assert_eq!(sorted_files(&h.photos()), files);
    }
}

/// A file an interrupted replacement left beside a copy, that kei cannot
/// identify, blocks replacing the copy. A new version then waits without a
/// download, every cycle, instead of being downloaded and refused. Once the
/// file is gone, the next cycle downloads and saves the new version.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_new_version_waits_without_downloading_while_an_unidentified_file_blocks_it() {
    use sha2::Digest as _;
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let copy = h.photos().join("2023/IMG_0001.JPG");
    let name = copy.file_name().unwrap().as_encoded_bytes();
    let left = copy.with_file_name(format!(".kei-moved-aside-{:x}", sha2::Sha256::digest(name)));
    std::fs::write(&left, b"bytes no row recorded").unwrap();
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    let last_error = || {
        rusqlite::Connection::open(h.root.path().join("state.sync.db"))
            .unwrap()
            .query_row(
                "SELECT last_error FROM files WHERE path = '2023/IMG_0001.JPG'",
                [],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
    };

    for _ in 0..2 {
        let requests = media_requests(&h).await;
        let report = h.run().await;
        assert_eq!(media_requests(&h).await, requests, "nothing downloaded");
        assert_eq!(report.zones[0].drain.downloaded, 0);
        assert_eq!(report.zones[0].drain.failed, 0);
        assert_eq!(report.zones[0].drain.waiting, 1);
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
        assert_eq!(std::fs::read(&left).unwrap(), b"bytes no row recorded");
        assert_eq!(
            last_error().as_deref(),
            Some(super::drain::BLOCKED_BY_MOVED_ASIDE)
        );
    }

    std::fs::remove_file(&left).unwrap();
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
}

#[tokio::test]
async fn confirmed_damage_is_replaced_by_the_next_sync_only_while_unchanged() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    std::fs::write(&path, b"\xFF\xD8\xFF\xE0damaged").unwrap();
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    // What `reconcile --confirm-damage` records: the exact damaged bytes.
    state
        .owe_again(row.id, Some(&sha256_hex(b"\xFF\xD8\xFF\xE0damaged")))
        .await
        .unwrap();
    drop(state);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));

    // A file edited again after confirmation is kept.
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    state
        .owe_again(row.id, Some(&sha256_hex(b"confirmed")))
        .await
        .unwrap();
    drop(state);
    let report = h.run().await;
    assert_eq!(report.completeness.modified, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
}

#[tokio::test]
async fn contract_temp_file_delete_requires_durable_ownership_a_replacement_published_before_a_crash_settles_its_displaced_copy()
 {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let m1 = h.master("M1", "IMG_0001.JPG", &jpeg("one v2")).await;
    h.push(m1);
    // The new version landed, then kei stopped before recording it.
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
    state
        .set_pending(row.id, &sha256_hex(&jpeg("one v2")), None)
        .await
        .unwrap();
    drop(state);
    let copy = h.photos().join("2023/IMG_0001.JPG");
    std::fs::write(&copy, jpeg("one v2")).unwrap();
    // The exchange left the displaced old copy at a staging path for this
    // destination: the `.swap` name beside the `.part` path on Linux and
    // macOS, a `.repair-backup` beside it on Windows. An earlier kei left it
    // at the `.part` path. Another staging file holds other bytes.
    let staging =
        crate::download::core_io::staging_path_for_tests(&copy, &row.checksum, ".kei-part");
    let mut backup = staging.clone().into_os_string();
    backup.push(".repair-backup");
    let backup = PathBuf::from(backup);
    let other = crate::download::core_io::staging_path_for_tests(&copy, "AAAA", ".kei-part");
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let swap = crate::download::file::swap_path_for_tests(&staging);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    std::fs::write(&swap, jpeg("one")).unwrap();
    std::fs::write(&staging, jpeg("one")).unwrap();
    std::fs::write(&backup, jpeg("one")).unwrap();
    std::fs::write(&other, jpeg("partial download")).unwrap();

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    // The displaced copies held the bytes the row recorded, so they go;
    // the staging file with other bytes stays.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    assert!(!swap.exists(), "the swapped-out copy is removed");
    assert!(!staging.exists(), "the displaced copy is removed");
    assert!(!backup.exists(), "the displaced backup is removed");
    assert_eq!(std::fs::read(&other).unwrap(), jpeg("partial download"));
    let row = h
        .state()
        .await
        .file_at("2023/IMG_0001.JPG")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.sha256, Some(sha256_hex(&jpeg("one v2"))));
    assert_quiet(&h, 0).await;
    assert_eq!(std::fs::read(&other).unwrap(), jpeg("partial download"));
}

/// #1048: a read-only copy is never replaced, even one kei downloaded. It
/// waits without downloading anything until it is writable again. A copy
/// is read-only without its owner write bit on Unix, and with the
/// read-only attribute on Windows.
#[tokio::test]
async fn contract_read_only_copy_is_never_replaced_a_new_version_waits_until_it_is_writable() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    assert_eq!(downloads(&h.run().await), 2);
    let path = h.photos().join("2023/IMG_0001.JPG");
    set_read_only(&path, true);

    new_version_of_the_first_photo(&h).await;
    let media = media_requests(&h).await;
    let report = h.run().await;
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    assert_eq!(report.zones[0].drain.held, 1);
    assert_eq!(report.completeness.modified, 0);
    assert_eq!(media_requests(&h).await, media);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    assert_eq!(
        held(&h).await,
        state::HeldCopies {
            not_written_by_kei: 0,
            read_only: 1
        }
    );
    assert_quiet(&h, 1).await;
    assert_eq!(held(&h).await.read_only, 1);

    set_read_only(&path, false);
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;
}

/// #1048: a hardlinked copy is replaced like any other. The replacement is
/// a new file at the path, so the other links keep the old bytes.
#[cfg(unix)]
#[tokio::test]
async fn a_hardlinked_copy_is_replaced_and_its_other_links_keep_their_bytes() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let link = h.photos().with_file_name("elsewhere.jpg");
    std::fs::hard_link(h.photos().join("2023/IMG_0001.JPG"), &link).unwrap();

    new_version_of_the_first_photo(&h).await;
    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    assert_eq!(std::fs::read(&link).unwrap(), jpeg("one"));
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;
}

/// #1048: a file kept as not written by kei that is then deleted is saved
/// again: reconcile and verify still see it, and the next sync downloads
/// the current version to its path.
#[tokio::test]
async fn a_kept_file_that_is_deleted_is_downloaded_again() {
    let h = Harness::new().await;
    found_in_place(&h).await;
    new_version_of_the_first_photo(&h).await;
    assert_eq!(h.run().await.zones[0].drain.held, 1);
    std::fs::remove_file(h.photos().join("2023/IMG_0001.JPG")).unwrap();
    let state = h.state().await;
    assert_eq!(
        missing_saved_copies(&state, &h.photos()).await.unwrap(),
        ["2023/IMG_0001.JPG"]
    );
    drop(state);

    let report = h.run().await;
    assert!(report.complete(), "{report:?}");
    assert_eq!(report.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one v2"));
    let row = row_at(&h, "2023/IMG_0001.JPG").await;
    assert_eq!(row.state, state::FileState::Done);
    assert!(row.may_replace);
    assert_eq!(held(&h).await, state::HeldCopies::default());
    assert_quiet(&h, 0).await;
}

/// #1048: a copy made read-only while its new version downloads is kept;
/// the download is discarded rather than published over it.
#[tokio::test]
async fn contract_read_only_copy_is_never_replaced_once_it_turns_read_only_during_its_download() {
    let h = Harness::new().await;
    library_with_album(&h).await;
    h.run().await;
    let path = h.photos().join("2023/IMG_0001.JPG");
    let m1 = h
        .master_delayed(
            "M1",
            "IMG_0001.JPG",
            &jpeg("one v2"),
            std::time::Duration::from_millis(500),
        )
        .await;
    h.push(m1);
    let media = media_requests(&h).await;

    let chmod = async {
        // The batch was prepared once its download has been requested.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while media_requests(&h).await == media {
            assert!(tokio::time::Instant::now() < deadline, "a download starts");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        set_read_only(&path, true);
    };
    let (report, ()) = tokio::join!(h.run(), chmod);
    assert_eq!(backup_reasons(&report), [("needs_you", 1)], "{report:?}");
    let drain = report.zones[0].drain;
    assert_eq!((drain.held, drain.downloaded, drain.failed), (1, 0, 0));
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), jpeg("one"));
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "Trip/IMG_0002.JPG"],
        "the download was discarded"
    );
    assert_eq!(held(&h).await.read_only, 1);
    assert_quiet(&h, 1).await;
}
