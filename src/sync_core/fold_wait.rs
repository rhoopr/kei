//! How long merged duplicates and unpicked burst frames wait for iCloud's
//! library view (#1372).
//!
//! Without a view read in full, those records wait instead of being saved.
//! A failed or short read is not tried again every cycle: the next read waits
//! a day, or until more such records are waiting than when it failed.

use super::State;

/// Kv key prefix for the last failed read: `<unix seconds>:<waiting count>`.
const FAILED_PREFIX: &str = "library_view_failed:";

/// Seconds after a failed read before the view is read again with nothing
/// new.
const RETRY_AFTER: i64 = 24 * 60 * 60;

fn key(prefix: &str, zone: &str) -> String {
    format!("{prefix}{zone}")
}

/// Whether to skip reading the view this cycle: a read failed less than a
/// day ago and no more records wait than then.
pub(super) async fn backing_off(state: &State, zone: &str, now: i64) -> anyhow::Result<bool> {
    let Some(failed) = state.get_kv(&key(FAILED_PREFIX, zone)).await? else {
        return Ok(false);
    };
    let Some((at, waiting)) = failed
        .split_once(':')
        .and_then(|(at, waiting)| Some((at.parse::<i64>().ok()?, waiting.parse::<u64>().ok()?)))
    else {
        return Ok(false);
    };
    if now.saturating_sub(at) >= RETRY_AFTER {
        return Ok(false);
    }
    Ok(state.may_be_left_out_waiting(zone).await? <= waiting)
}

/// Record a read that failed or came up short.
pub(super) async fn read_failed(state: &State, zone: &str, now: i64) -> anyhow::Result<()> {
    let waiting = state.may_be_left_out_waiting(zone).await?;
    state
        .set_kv(&key(FAILED_PREFIX, zone), &format!("{now}:{waiting}"))
        .await
}

/// Forget an earlier failed read once one is read in full.
pub(super) async fn read_ok(state: &State, zone: &str) -> anyhow::Result<()> {
    state.delete_kv(&key(FAILED_PREFIX, zone)).await
}
