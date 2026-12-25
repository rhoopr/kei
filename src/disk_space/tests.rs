#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::*;

/// The free-space check refuses less than 1 GiB and names the minimum:
/// filling the disk mid-write leaves partial files behind. Exactly 1 GiB is
/// enough.
#[test]
fn check_min_disk_space_rejects_less_than_one_gib() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let dir = std::path::Path::new("/photos/cg-20-disk");

    // Below threshold: bail.
    for &low in &[0, 1023 * 1024 * 1024, GIB - 1] {
        let r = check_min_disk_space(low, dir);
        assert!(
            r.is_err(),
            "{low} bytes is below 1 GiB; check_min_disk_space must bail"
        );
        let msg = format!("{:#}", r.expect_err("expected Err"));
        assert!(
            msg.contains("Not enough disk space"),
            "error message must call out the disk-space reason; got: {msg}"
        );
        assert!(
            msg.contains("at least 1 GiB"),
            "error message must state the minimum so operators know what to free; got: {msg}"
        );
    }

    // At and above threshold: ok.
    for &ok in &[GIB, 10 * GIB] {
        assert!(
            check_min_disk_space(ok, dir).is_ok(),
            "{ok} bytes is at or above 1 GiB; check_min_disk_space must succeed"
        );
    }
}

/// A filesystem that gives no size is not a full one. `/proc` is such a
/// filesystem, as some network mounts are.
#[cfg(target_os = "linux")]
#[test]
fn a_filesystem_without_a_size_is_not_full() {
    assert_eq!(available_disk_space(std::path::Path::new("/proc")), None);
}

/// The write probe never opens a file already in the download folder: a
/// file or link at the old fixed probe name keeps its bytes and its target,
/// and no probe is left behind.
#[tokio::test]
async fn download_folder_probe_is_new_and_unique() {
    let dir = tempfile::tempdir().expect("tempdir");
    let existing = dir.path().join(".kei_probe");
    std::fs::write(&existing, b"user bytes").expect("write existing");
    #[cfg(unix)]
    let target = {
        let target = dir.path().join("target.bin");
        std::fs::write(&target, b"link target").expect("write target");
        std::os::unix::fs::symlink(&target, dir.path().join(".kei_probe-link")).expect("symlink");
        target
    };

    // Only the free-space check may fail here.
    let _ = check_download_folder(dir.path()).await;

    assert_eq!(
        std::fs::read(&existing).expect("read existing"),
        b"user bytes"
    );
    #[cfg(unix)]
    assert_eq!(std::fs::read(&target).expect("read target"), b"link target");
    let probes: Vec<_> = std::fs::read_dir(dir.path())
        .expect("read_dir")
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.ends_with(WRITE_PROBE_SUFFIX))
        })
        .collect();
    assert!(probes.is_empty(), "probe left behind: {probes:?}");
}
