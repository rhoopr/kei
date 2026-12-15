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
/// still owed, and the next cycles download it once the fault is gone.
async fn assert_fault_then_recovery(h: &Harness, fault: Option<CycleReport>, clear: impl FnOnce()) {
    if let Some(report) = &fault {
        assert!(!report.complete(), "{report:?}");
        let drain = &report.zones[0].drain;
        assert_eq!((drain.downloaded, drain.failed), (0, 1), "{report:?}");
    }
    assert_eq!(sorted_files(&h.photos()), Vec::<String>::new());
    let state = h.state().await;
    let row = state.file_at("2023/IMG_0001.JPG").await.unwrap();
    assert!(
        row.as_ref().map_or(fault.is_none(), |row| {
            matches!(row.state, FileState::Pending | FileState::Failed) && row.sha256.is_none()
        }),
        "a failed copy stays owed; a cycle stopped before listing has no row yet: {row:?}"
    );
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

    // A full disk fails the copy or stops the cycle, at the free-space check or
    // with an error; either way the state file, on another volume, stays consistent.
    let fault = h.try_run(&CancellationToken::new()).await;
    let fault = fault.ok().filter(|report| report.stopped.is_none());
    assert_fault_then_recovery(&h, fault, || std::fs::remove_file(&filler).unwrap()).await;
}

/// A full data folder (`KEI_DATA_DIR`, `/config` in Docker) stops the cycle,
/// and kei names the folder instead of SQLite's error. Opening the state
/// needs room for SQLite's shared-memory file and the cycle records what it
/// saves: either fails. Saved progress stays intact, and the next cycles
/// finish once space returns.
#[tokio::test]
#[ignore = "needs a volume it may fill; run by scripts/ci/storage-matrix.sh faults"]
async fn storage_full_data_folder_names_the_folder_and_recovers_when_space_returns() {
    let data = volume("KEI_TEST_STORAGE_DATA_FULL").join("data");
    std::fs::create_dir(&data).unwrap();
    let mut h = Harness::new().await;
    h.state_at = Some(data.join("state.sync.db"));
    photo(&h, "1", "IMG_0001.JPG").await;
    let first = h.run().await;
    assert!(first.complete(), "{first:?}");
    photo(&h, "2", "IMG_0002.JPG").await;
    let filler = data.join("filler");
    fill(&filler);

    let error = h
        .try_run(&CancellationToken::new())
        .await
        .expect_err("a full data folder stops the cycle");
    let full = crate::sync_core::data_folder_full::check(error, Some(&data))
        .await
        .unwrap();
    assert_eq!(full.folder, data);
    // SQLite's word alone is not trusted: the probe confirms SQLITE_FULL too.
    let sqlite_full = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(13), None);
    let full = crate::sync_core::data_folder_full::check(sqlite_full.into(), Some(&data))
        .await
        .unwrap();
    assert_eq!(full.folder, data);
    assert!(
        !std::fs::read_dir(&data).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".kei-space-probe")),
        "the free-space probe was left behind"
    );
    assert_eq!(h.file("2023/IMG_0001.JPG").unwrap(), large_jpeg("1"));

    std::fs::remove_file(&filler).unwrap();
    let db = rusqlite::Connection::open(data.join("state.sync.db")).unwrap();
    let check: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(check, "ok");
    drop(db);
    let second = h.run().await;
    assert!(second.complete(), "{second:?}");
    assert_eq!(second.zones[0].drain.downloaded, 1, "{second:?}");
    assert_eq!(h.file("2023/IMG_0002.JPG").unwrap(), large_jpeg("2"));
    let third = h.run().await;
    assert!(third.complete(), "{third:?}");
    assert_eq!(third.zones[0].drain.downloaded, 0, "{third:?}");
    assert_eq!(
        sorted_files(&h.photos()),
        ["2023/IMG_0001.JPG", "2023/IMG_0002.JPG"]
    );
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
