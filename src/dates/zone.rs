//! Host-local wall clocks as instants, with chrono's edges at clock changes.
//!
//! A date filter with a time, such as `2025-01-02T14:30:00`, names a wall
//! clock on this computer. chrono 0.4 accepted it only when it named exactly
//! one instant, and so does kei. chrono drew the edges of a clock change one
//! second differently from jiff:
//!
//! - The first wall clock of a skipped hour (02:00:00 when clocks jump to
//!   03:00) named the instant of the change. jiff calls it skipped.
//! - The first wall clock after a repeated hour (03:00:00 when clocks fall
//!   back to 02:00) named two instants. jiff calls it unique.
//!
//! Both come from chrono reading the old offset as still in force at the
//! instant of the change. This module keeps that rule so a filter that loaded
//! before still loads and selects the same photos.
//!
//! The module depends only on jiff so its results can be compared with
//! chrono's outside the kei tree.

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};

/// The one instant `civil` names in `zone`, or `None` when it names none or
/// two.
pub(crate) fn local_instant_in(zone: &TimeZone, civil: DateTime) -> Option<Timestamp> {
    let mut candidates: Vec<Timestamp> = match zone.to_ambiguous_timestamp(civil).offset() {
        jiff::tz::AmbiguousOffset::Unambiguous { offset } => {
            vec![offset.to_timestamp(civil).ok()?]
        }
        jiff::tz::AmbiguousOffset::Gap { .. } => Vec::new(),
        jiff::tz::AmbiguousOffset::Fold { before, after } => {
            vec![before.to_timestamp(civil).ok()?, after.to_timestamp(civil).ok()?]
        }
    };
    // A change near this wall clock whose old offset maps `civil` onto the
    // instant of the change also counts, as it did for chrono.
    let approx = jiff::tz::Offset::UTC.to_timestamp(civil).ok()?;
    let start = approx
        .checked_sub(SignedDuration::from_hours(48))
        .unwrap_or(Timestamp::MIN);
    for transition in zone.following(start) {
        let at = transition.timestamp();
        if at > approx.checked_add(SignedDuration::from_hours(48)).unwrap_or(Timestamp::MAX) {
            break;
        }
        let Ok(just_before) = at.checked_sub(SignedDuration::from_nanos(1)) else {
            continue;
        };
        let old = zone.to_offset(just_before);
        // chrono counted this instant even when the wall clock already names
        // it, so a change that keeps the offset makes that second ambiguous.
        if old.to_timestamp(civil).ok() == Some(at) {
            candidates.push(at);
        }
    }
    match candidates.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}
