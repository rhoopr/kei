//! Named points where a kill test stops kei.
//!
//! Only builds with the private, test-only `__test_kill_points` feature have them. In
//! every other build [`reached`] is an empty inline function, so the call
//! sites compile to nothing. With `KEI_TEST_KILL_AT=<point>` set, the first
//! task to reach that point creates the file named by `KEI_TEST_KILL_MARKER`
//! and then blocks its thread for good, so `tests/kill_recovery.rs` can kill
//! the process (SIGKILL on Unix, TerminateProcess on Windows) at exactly that
//! point and check what the next run recovers.

/// Stop here when a kill test asked for `point`.
#[cfg(feature = "__test_kill_points")]
pub(crate) fn reached(point: &str) {
    if std::env::var("KEI_TEST_KILL_AT").as_deref() != Ok(point) {
        return;
    }
    if let Some(marker) = std::env::var_os("KEI_TEST_KILL_MARKER")
        && let Err(error) = std::fs::write(marker, point)
    {
        tracing::error!(point, error = %error, "Could not write the kill-point marker");
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// Without the `__test_kill_points` feature this does nothing.
#[cfg(not(feature = "__test_kill_points"))]
#[inline(always)]
pub(crate) fn reached(_point: &str) {}

/// Whether a kill test asked replacements to take the Linux path for a
/// filesystem that cannot swap two files (`KEI_TEST_FORCE_MOVE_ASIDE=1`).
#[cfg(all(feature = "__test_kill_points", target_os = "linux"))]
pub(crate) fn force_move_aside() -> bool {
    std::env::var("KEI_TEST_FORCE_MOVE_ASIDE").as_deref() == Ok("1")
}

/// Without the `__test_kill_points` feature replacements always try a swap.
#[cfg(all(not(feature = "__test_kill_points"), target_os = "linux"))]
#[inline(always)]
pub(crate) fn force_move_aside() -> bool {
    false
}
