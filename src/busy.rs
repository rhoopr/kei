//! How often iCloud refused kei as busy: HTTP 429 or 503, or a CloudKit
//! answer that asks kei to try again later. kei waits and retries each one;
//! a cycle reports how many it saw, so a user can tell a slow or failed sync
//! caused by Apple's limits from one caused by anything else.

use std::sync::atomic::{AtomicU64, Ordering};

static REFUSALS: AtomicU64 = AtomicU64::new(0);

/// CloudKit `serverErrorCode`s that mean "busy, try again later".
const BUSY_CLOUDKIT_CODES: [&str; 3] = ["THROTTLED", "RETRY_LATER", "TRY_AGAIN_LATER"];

/// Whether an HTTP status means iCloud refused kei as busy.
pub(crate) const fn is_busy_status(status: u16) -> bool {
    matches!(status, 429 | 503)
}

/// Whether a CloudKit `serverErrorCode` means iCloud refused kei as busy.
pub(crate) fn is_busy_code(code: &str) -> bool {
    BUSY_CLOUDKIT_CODES
        .iter()
        .any(|busy| busy.eq_ignore_ascii_case(code))
}

/// Count one refusal.
pub(crate) fn refused() {
    REFUSALS.fetch_add(1, Ordering::Relaxed);
}

/// Count one response, if its status says iCloud was busy.
pub(crate) fn observe_status(status: u16) {
    if is_busy_status(status) {
        refused();
    }
}

/// Refusals counted since kei started. A cycle reports the difference
/// between its end and its start.
pub(crate) fn refusals() -> u64 {
    REFUSALS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_429_503_and_cloudkit_throttling_count_as_busy() {
        assert!(is_busy_status(429));
        assert!(is_busy_status(503));
        for status in [200, 401, 404, 421, 500, 502] {
            assert!(!is_busy_status(status), "{status}");
        }
        assert!(is_busy_code("THROTTLED"));
        assert!(is_busy_code("retry_later"));
        assert!(!is_busy_code("CAS_OP_LOCK"));
        assert!(!is_busy_code("ZONE_NOT_FOUND"));

        let before = refusals();
        observe_status(503);
        observe_status(500);
        assert!(refusals() > before);
    }
}
