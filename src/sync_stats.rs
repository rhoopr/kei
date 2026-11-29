//! Per-cycle counters for metrics, notifications, the JSON report and
//! support history.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FullEnumerationReason {
    /// A library had no saved sync position, so it was listed from the start.
    NoStoredToken,
    /// iCloud rejected the saved position, so the library was listed again.
    PositionRejected,
}

impl FullEnumerationReason {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::NoStoredToken => "no_stored_token",
            Self::PositionRejected => "position_rejected",
        }
    }
}

/// Per-cycle counters from a sync run, used for the JSON report,
/// notifications, metrics and support history.
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct SyncStats {
    /// Photos in the catalog after the cycle.
    pub assets_seen: u64,
    /// Copies downloaded this cycle.
    pub downloaded: usize,
    /// Wanted copies whose last download failed.
    pub failed: usize,
    pub bytes_downloaded: u64,
    /// Copies whose metadata write failed this cycle.
    pub exif_failures: usize,
    pub elapsed_secs: f64,
    pub interrupted: bool,
    /// Bounded reason explaining why this run used full enumeration instead
    /// of incremental sync.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_enumeration_reason: Option<FullEnumerationReason>,
}
