//! Storage faults on real Linux volumes. `scripts/ci/storage-matrix.sh faults`
//! prepares each volume, names it in an environment variable and runs these
//! tests in the nightly storage job. Without the variable a test fails
//! rather than passing vacuously.

use std::io::Write as _;

use super::*;
use crate::sync_core::state::FileState;

fn volume(var: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(var).unwrap_or_else(|| panic!("{var} names a prepared volume")))
}

/// Big enough to need data blocks on any filesystem.
fn large_jpeg(tag: &str) -> Vec<u8> {
    let mut bytes = jpeg(tag);
    bytes.resize(256 * 1024, 0x5A);
    bytes
}

/// Fill the volume holding `path` until even a small write fails.
fn fill(path: &Path) {
    let mut file = std::fs::File::create(path).unwrap();
    let mut chunk = 1 << 20;
    while chunk >= 512 {
        if let Err(error) = file.write_all(&vec![0; chunk]) {
            assert_eq!(error.kind(), std::io::ErrorKind::StorageFull, "{error}");
            chunk /= 2;
        }
    }
    // Delayed allocation can report a full disk only at the flush.
    let _ = file.sync_all();
}

async fn photo(h: &Harness, name: &str, file: &str) {
    let master = h.master(&format!("M{name}"), file, &large_jpeg(name)).await;
    h.push(master);
    h.push(asset(&format!("A{name}"), &format!("M{name}")));
}

/// After a write fault: no copy and no partial file in the folder, the copy
/// still owed, and the next cycles download it once the fault is gone. A
/// `fault` of `None` is a cycle that stopped without a report of the copy; it
/// may have stopped before listing the photo, so the state may not hold it yet.
async fn assert_fault_then_recovery(h: &Harness, fault: Option<CycleReport>, clear: impl FnOnce()) {
    if let Some(report) = &fault {
        assert!(!report.complete(), "{report:?}");
        let drain = &report.zones[0].drain;
        assert_eq!((drain.downloaded, drain.failed), (0, 1), "{report:?}");
    }
    assert_eq!(sorted_files(&h.photos()), Vec::<String>::new());
    let state = h.state().await;
    match state.file_at("2023/IMG_0001.JPG").await.unwrap() {
        Some(row) => assert!(
            matches!(row.state, FileState::Pending | FileState::Failed) && row.sha256.is_none(),
            "{row:?}"
        ),
        None => assert!(fault.is_none(), "a failed copy leaves its row"),
    }
    drop(state);

    clear();
    let second = h.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(second.zones[0].drain.downloaded, 1);
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), large_jpeg("1"));
    let third = h.run().await;
    assert!(third.complete(), "{third:?}");
    assert_eq!(third.zones[0].drain.downloaded, 0);
    assert_eq!(sorted_files(&h.photos()), ["2023/IMG_0001.JPG"]);
}

#[tokio::test]
#[ignore = "needs a volume it may fill; run by scripts/ci/storage-matrix.sh faults"]
async fn storage_full_volume_fails_the_copy_and_recovers_when_space_returns() {
    let volume = volume("KEI_TEST_STORAGE_FULL");
    let mut h = Harness::new().await;
    h.photos_at = Some(volume.join("photos"));
    std::fs::create_dir(h.photos()).unwrap();
    photo(&h, "1", "IMG_0001.JPG").await;
    let filler = volume.join("filler");
    fill(&filler);

    // A full disk may fail the copy or stop the cycle, with an error or with
    // the free-space check before any copy starts; either way the state file,
    // on another volume, stays consistent.
    let fault = match h.try_run(&CancellationToken::new()).await {
        Ok(report) if report.stopped.is_some() => {
            assert_eq!(report.zones[0].drain.downloaded, 0, "{report:?}");
            None
        }
        report => report.ok(),
    };
    assert_fault_then_recovery(&h, fault, || std::fs::remove_file(&filler).unwrap()).await;
}

#[tokio::test]
#[ignore = "needs a prepared volume and a non-root user; run by scripts/ci/storage-matrix.sh faults"]
async fn storage_read_only_folder_fails_the_copy_and_recovers_when_writable() {
    use std::os::unix::fs::PermissionsExt as _;

    let mut h = Harness::new().await;
    h.photos_at = Some(volume("KEI_TEST_STORAGE_PERMISSION").join("photos"));
    std::fs::create_dir(h.photos()).unwrap();
    photo(&h, "1", "IMG_0001.JPG").await;
    let mode = |bits| std::fs::set_permissions(h.photos(), std::fs::Permissions::from_mode(bits));
    mode(0o555).unwrap();
    assert!(
        std::fs::write(h.photos().join("probe"), b"").is_err(),
        "the folder is still writable: run as a user that file modes apply to, not root"
    );

    let fault = h.run().await;
    assert_fault_then_recovery(&h, Some(fault), || mode(0o755).unwrap()).await;
}

/// The decided behaviour for a download folder on a volume that went away:
/// while the state records saved copies there, a folder that is missing,
/// empty or unreadable stops the cycle before it writes anything, and kei
/// does not create the missing folder again. One backup keeps its photos in
/// a folder on the volume, which disappears with it; the other uses the
/// mountpoint itself, which is left empty.
#[tokio::test]
#[ignore = "needs root and a mounted volume it may unmount; run by scripts/ci/storage-matrix.sh faults"]
async fn storage_lazy_unmount_between_cycles_writes_nothing_to_the_bare_mountpoint() {
    let mountpoint = volume("KEI_TEST_STORAGE_UNMOUNT");
    let mut in_folder = Harness::new().await;
    in_folder.photos_at = Some(mountpoint.join("photos"));
    std::fs::create_dir(in_folder.photos()).unwrap();
    let mut at_mountpoint = Harness::new().await;
    at_mountpoint.photos_at = Some(mountpoint.clone());
    for h in [&in_folder, &at_mountpoint] {
        photo(h, "1", "IMG_0001.JPG").await;
        let first = h.run().await;
        assert!(first.complete(), "{first:?}");
        assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), large_jpeg("1"));
    }

    // The disk or share goes away between cycles, while iCloud gains a photo.
    let status = std::process::Command::new("umount")
        .arg("-l")
        .arg(&mountpoint)
        .status()
        .unwrap();
    assert!(status.success(), "umount -l {}", mountpoint.display());
    assert_eq!(std::fs::read_dir(&mountpoint).unwrap().count(), 0);

    for (h, folder) in [(&in_folder, "missing"), (&at_mountpoint, "empty")] {
        photo(h, "2", "IMG_0002.JPG").await;
        let second = h.try_run(&CancellationToken::new()).await;
        if let Ok(report) = &second {
            assert!(
                report
                    .zones
                    .iter()
                    .all(|zone| !zone.caught_up && zone.drain.downloaded == 0),
                "a {folder} download folder: {report:?}"
            );
        }
        assert_eq!(
            std::fs::read_dir(&mountpoint)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>(),
            Vec::<std::ffi::OsString>::new(),
            "with a {folder} download folder, kei wrote into the bare mountpoint"
        );
        let state = h.state().await;
        let saved = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
        assert_eq!(saved.state, FileState::Done, "a {folder} download folder");
        assert!(
            state
                .file_at("2023/IMG_0002.JPG")
                .await
                .unwrap()
                .is_none_or(|row| row.state != FileState::Done),
            "a {folder} download folder"
        );
    }
}
