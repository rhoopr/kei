#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::*;

/// kei must abort BEFORE auth (and well before any download) when the
/// data directory has < 1 GiB free. A sync that fills the disk mid-write
/// leaves orphan `.part` files and a half-truncated final file -- the
/// worst-case for the "atomic writes" invariant.
///
/// Parameterised over the entire span around the threshold:
///   0 bytes               -> bail (extreme)
///   1023 MiB              -> bail (just below 1 GiB)
///   1 GiB exactly         -> ok (boundary is inclusive on the OK side)
///   10 GiB                -> ok (well above)
#[test]
fn run_sync_low_disk_space_aborts_before_auth() {
    let dir = std::path::Path::new("/photos/cg-20-disk");

    // Below threshold: bail.
    for &low in &[0u64, 1023 * 1024 * 1024] {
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
    for &ok in &[MIN_FREE_BYTES, 10 * 1024 * 1024 * 1024] {
        assert!(
            check_min_disk_space(ok, dir).is_ok(),
            "{ok} bytes is at or above 1 GiB; check_min_disk_space must succeed"
        );
    }
}

/// Confirm `MIN_FREE_BYTES` is exactly 1 GiB. A future
/// edit that nudges this constant changes operator-visible behavior;
/// pin the value so the change is intentional.
#[test]
fn check_min_disk_space_threshold_is_one_gib() {
    assert_eq!(MIN_FREE_BYTES, 1_073_741_824);
    assert_eq!(MIN_FREE_BYTES, 1024 * 1024 * 1024);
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
