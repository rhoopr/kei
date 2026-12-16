//! How long merged duplicates and unpicked burst frames wait for iCloud's
//! library view (#1372).
//!
//! Without a view read in full, those records wait instead of being saved.
//! A failed or short read is not tried again every cycle: the next read waits
//! a day, or until more such records are waiting than when it failed. Records
//! that keep waiting for a week are reported once a day.

use super::State;

/// Kv key prefix for the last failed read: `<unix seconds>:<waiting count>`.
const FAILED_PREFIX: &str = "library_view_failed:";
/// Kv key prefix for when records first waited, in unix seconds.
const SINCE_PREFIX: &str = "fold_waiting_since:";
/// Kv key prefix for the last warning about a long wait, in unix seconds.
const WARNED_PREFIX: &str = "fold_waiting_warned:";

const DAY: i64 = 24 * 60 * 60;
/// How long after a failed read the view is read again with nothing new.
const RETRY_AFTER: i64 = DAY;
/// How long records wait before the wait is reported.
const WARN_AFTER: i64 = 7 * DAY;
/// How often a long wait is reported.
const WARN_EVERY: i64 = DAY;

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

/// After the zone's merged and burst records were planned: note when records
/// started waiting, report a wait of a week or more once a day, and forget
/// it when none wait.
pub(super) async fn after_plan(
    state: &State,
    zone: &str,
    waiting: u64,
    now: i64,
) -> anyhow::Result<()> {
    let since_key = key(SINCE_PREFIX, zone);
    let warned_key = key(WARNED_PREFIX, zone);
    if waiting == 0 {
        state.delete_kv(&since_key).await?;
        return state.delete_kv(&warned_key).await;
    }
    let since = match state
        .get_kv(&since_key)
        .await?
        .and_then(|since| since.parse::<i64>().ok())
    {
        Some(since) => since,
        None => {
            state.set_kv(&since_key, &now.to_string()).await?;
            now
        }
    };
    if now.saturating_sub(since) < WARN_AFTER {
        return Ok(());
    }
    let warned = state
        .get_kv(&warned_key)
        .await?
        .and_then(|warned| warned.parse::<i64>().ok());
    if warned.is_some_and(|warned| now.saturating_sub(warned) < WARN_EVERY) {
        return Ok(());
    }
    tracing::warn!(
        zone,
        photos = waiting,
        days = now.saturating_sub(since) / DAY,
        "Some merged duplicates and burst frames have waited more than a week, because kei \
         cannot read iCloud's library view in full. They are not downloaded until it can, and \
         the backup is reported incomplete. kei keeps trying. If this goes on, please report it"
    );
    state.set_kv(&warned_key, &now.to_string()).await
}
