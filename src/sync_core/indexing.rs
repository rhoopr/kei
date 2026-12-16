//! iCloud's indexing state, read once per zone per cycle.
//!
//! `changes/zone` is read whatever the state is. While iCloud says it is
//! still indexing (RUNNING), smart folders that come from its search index
//! (Screenshots, Selfies and the like) wait, and since Apple does not say
//! whether a listing taken then is complete, the zone is listed once more
//! from the start when indexing stops running. Some accounts report `FAILED`
//! or no state for good while the library reads normally; that is treated as
//! unavailable rather than as indexing, so it neither holds the cycle
//! incomplete nor waits for a FINISHED that may never come. When the check
//! itself fails and the listing still reads changes, those changes may have
//! been read while iCloud was indexing, so a full listing is owed as after
//! RUNNING.

use crate::icloud::error::ICloudError;
use crate::icloud::photos::PhotoLibrary;

use super::State;

/// Kv key prefix; the zone name follows.
const KEY_PREFIX: &str = "indexing_relist:";
/// The zone was observed while iCloud was indexing; a full listing is owed.
const OWED: &str = "owed";
/// That full listing has started. A restart continues it from its position.
const STARTED: &str = "started";
/// The check failed and the zone is being listed. Written before any page
/// is committed, so a run stopped after reading changes it could not check
/// still owes the full listing.
const UNCHECKED: &str = "unchecked";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Indexing {
    Finished,
    /// iCloud said it is still indexing (RUNNING).
    NotFinished,
    /// iCloud reported a state kei does not recognize, such as `FAILED`, or
    /// none. Listing carries on as if indexing were finished.
    Unavailable(&'static str),
    /// The check itself failed. A full listing is owed only if the zone's
    /// listing read changes this cycle; see [`after_observe`].
    Unknown,
}

impl Indexing {
    pub(super) async fn check(library: &PhotoLibrary) -> Self {
        match library.check_indexing_once().await {
            Ok(true) => Self::Finished,
            Ok(false) => Self::NotFinished,
            Err(ICloudError::IndexingUnavailable(reason)) => Self::Unavailable(reason),
            Err(error) => {
                tracing::debug!(
                    zone = library.zone_name(),
                    error = %error,
                    "Could not read iCloud's indexing state"
                );
                Self::Unknown
            }
        }
    }
}

fn key(zone: &str) -> String {
    format!("{KEY_PREFIX}{zone}")
}

/// Record what this cycle's indexing state means for the zone's listing,
/// before the zone is observed. Starts the owed full listing when indexing
/// has finished.
pub(super) async fn before_observe(
    state: &State,
    zone: &str,
    indexing: Indexing,
) -> anyhow::Result<()> {
    let key = key(zone);
    match indexing {
        Indexing::NotFinished => {
            tracing::warn!(
                zone,
                "iCloud is still indexing this library; listing it anyway. Smart folders such as \
                 Screenshots wait, and the library is listed again once indexing finishes"
            );
            state.set_kv(&key, OWED).await?;
        }
        Indexing::Finished | Indexing::Unavailable(_) => {
            if let Indexing::Unavailable(reason) = indexing {
                tracing::warn!(
                    zone,
                    reason,
                    "iCloud did not report its photo index as ready; listing and downloading continue"
                );
            }
            if matches!(state.get_kv(&key).await?.as_deref(), Some(OWED | UNCHECKED)) {
                tracing::info!(
                    zone,
                    "iCloud is no longer indexing this library; listing it again from the start"
                );
                state.relist(zone).await?;
                state.set_kv(&key, STARTED).await?;
            }
        }
        Indexing::Unknown => match state.get_kv(&key).await?.as_deref() {
            // A run stopped after it read changes it could not check.
            Some(UNCHECKED) => state.set_kv(&key, OWED).await?,
            Some(_) => {}
            None => state.set_kv(&key, UNCHECKED).await?,
        },
    }
    Ok(())
}

/// Clear the obligation once the full listing after indexing reached the
/// end. When the check failed but the listing read changes (`read_records`),
/// owe a full listing, unless one is owed or under way already; the marker
/// [`before_observe`] wrote keeps that owed if the run stops first. Returns
/// whether a full listing is still owed because of indexing.
pub(super) async fn after_observe(
    state: &State,
    zone: &str,
    indexing: Indexing,
    caught_up: bool,
    read_records: bool,
) -> anyhow::Result<bool> {
    let key = key(zone);
    let owed = state.get_kv(&key).await?;
    match indexing {
        Indexing::Finished | Indexing::Unavailable(_) => {
            if caught_up && owed.as_deref() == Some(STARTED) {
                state.delete_kv(&key).await?;
                return Ok(false);
            }
        }
        Indexing::Unknown => {
            if owed.as_deref() == Some(UNCHECKED) {
                if read_records {
                    tracing::info!(
                        zone,
                        "kei could not check whether iCloud is still indexing this library. It lists \
                         the library again from the start once iCloud reports indexing is done"
                    );
                    state.set_kv(&key, OWED).await?;
                    return Ok(true);
                }
                state.delete_kv(&key).await?;
                return Ok(false);
            }
        }
        Indexing::NotFinished => {}
    }
    Ok(owed.is_some())
}
