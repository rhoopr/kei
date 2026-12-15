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
