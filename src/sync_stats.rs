//! Per-cycle counters for metrics, notifications, the JSON report and
//! support history.

/// User-facing category of a planned copy, shared by dry-run summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum CopyKind {
    Original,
    Edit,
    Alternative,
    LiveVideo,
    Other,
}

impl CopyKind {
    /// Classify a stored rendition name into its user-facing copy kind.
    pub(crate) fn from_rendition(rendition: &str) -> Self {
        match rendition {
            "original" => Self::Original,
            "adjusted" | "live_adjusted" => Self::Edit,
            "alternative" => Self::Alternative,
            "live_original" => Self::LiveVideo,
            _ => Self::Other,
        }
    }

    /// Plain-language singular label for one copy.
    pub(crate) const fn singular(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Edit => "edit",
            Self::Alternative => "RAW/JPEG pair",
            Self::LiveVideo => "Live Photo video",
            Self::Other => "other file",
        }
    }
}

/// What a dry run would download, by kind of copy, so the size of a first
/// sync after an upgrade is clear before it starts (#1262).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct PlannedDownloads {
    pub(crate) bytes: u64,
    pub(crate) originals: u64,
    /// Current edits, of photos and of Live Photo videos.
    pub(crate) edits: u64,
    /// RAW+JPEG alternatives.
    pub(crate) alternatives: u64,
    /// Original Live Photo videos.
    pub(crate) live_videos: u64,
    pub(crate) other: u64,
}

impl PlannedDownloads {
    /// Record one planned copy given its stored rendition name and byte size.
    pub(crate) fn record(&mut self, rendition: &str, size: u64) {
        self.bytes = self.bytes.saturating_add(size);
        let count = match CopyKind::from_rendition(rendition) {
            CopyKind::Original => &mut self.originals,
            CopyKind::Edit => &mut self.edits,
            CopyKind::Alternative => &mut self.alternatives,
            CopyKind::LiveVideo => &mut self.live_videos,
            CopyKind::Other => &mut self.other,
        };
        *count += 1;
    }

    /// Total planned copies given as `(rendition, size)`, using the rendition
    /// names the state stores.
    pub(crate) fn of<'a>(copies: impl IntoIterator<Item = (&'a str, u64)>) -> Self {
        let mut totals = Self::default();
        for (rendition, size) in copies {
            totals.record(rendition, size);
        }
        totals
    }

    fn kind_parts(&self) -> (u64, Vec<String>) {
        let kinds = [
            (self.originals, "originals"),
            (self.edits, "edits"),
            (self.alternatives, "RAW/JPEG pairs"),
            (self.live_videos, "Live Photo videos"),
            (self.other, "other files"),
        ];
        let count = kinds.iter().map(|(count, _)| count).sum();
        let parts = kinds
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, kind)| format!("{kind}: {count}"))
            .collect();
        (count, parts)
    }

    /// Approximate total size and per-kind counts (e.g.
    /// `30.0 MB: originals: 1, edits: 2`), or `None` when empty.
    pub(crate) fn breakdown(&self) -> Option<String> {
        let (count, parts) = self.kind_parts();
        if count == 0 {
            return None;
        }
        Some(format!(
            "{}: {}",
            approximate_size(self.bytes),
            parts.join(", ")
        ))
    }

    /// What a dry run found, for the friendly display.
    pub(crate) fn summary(&self) -> String {
        let (count, parts) = self.kind_parts();
        if count == 0 {
            return "Dry run: nothing to download. No files or state were changed.".to_owned();
        }
        format!(
            "Dry run: a sync would download {}, {} ({}). No files or state were changed.",
            crate::personality::narration::files(count),
            approximate_size(self.bytes),
            parts.join(", ")
        )
    }
}

/// A byte count in decimal units with one decimal place, such as `61.8 GB`.
pub(crate) fn approximate_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    #[allow(
        clippy::cast_precision_loss,
        reason = "a display size to one decimal place"
    )]
    let mut value = bytes as f64 / 1000.0;
    let mut unit = UNITS[0];
    for next in &UNITS[1..] {
        // 999.95 and above would print as `1000.0`.
        if value < 999.95 {
            break;
        }
        value /= 1000.0;
        unit = next;
    }
    format!("{value:.1} {unit}")
}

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
    /// Wanted copies whose last download failed, after the cycle. A copy
    /// that keeps failing is counted every cycle.
    pub failed: usize,
    pub bytes_downloaded: u64,
    /// Metadata writes that failed, were refused for the file's layout, or
    /// are waiting, this cycle. A refused write is counted every cycle.
    pub exif_failures: usize,
    /// Copies kei could not save this cycle. Feeds
    /// `kei_sync_failed_total`; not in the report or the notification
    /// script, which keep `failed`.
    #[serde(skip)]
    pub failed_this_cycle: u64,
    /// Metadata writes that failed this cycle, not counting refused or
    /// waiting ones. Feeds `kei_sync_exif_failures_total`; not in the report
    /// or the notification script, which keep `exif_failures`.
    #[serde(skip)]
    pub metadata_failed: u64,
    pub elapsed_secs: f64,
    pub interrupted: bool,
    /// Times iCloud refused kei as busy this cycle (HTTP 429 or 503, or a
    /// CloudKit answer to try again later). kei waited and retried each.
    pub rate_limited: u64,
    /// Bounded reason explaining why this run used full enumeration instead
    /// of incremental sync.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_enumeration_reason: Option<FullEnumerationReason>,
}

#[cfg(test)]
mod planned_download_tests {
    #[test]
    fn planned_downloads_count_each_kind_of_copy() {
        let totals = super::PlannedDownloads::of([
            ("original", 3_000_000),
            ("adjusted", 2_000_000),
            ("live_adjusted", 1_000_000),
            ("alternative", 20_000_000),
            ("live_original", 4_000_000),
            ("medium", 100),
        ]);
        assert_eq!(
            totals,
            super::PlannedDownloads {
                bytes: 30_000_100,
                originals: 1,
                edits: 2,
                alternatives: 1,
                live_videos: 1,
                other: 1,
            }
        );
        assert_eq!(
            totals.breakdown().as_deref(),
            Some(
                "30.0 MB: originals: 1, edits: 2, RAW/JPEG pairs: 1, Live Photo videos: 1, other files: 1"
            )
        );
        assert_eq!(super::PlannedDownloads::default().breakdown(), None);
        assert_eq!(
            super::CopyKind::from_rendition("original").singular(),
            "original"
        );
        assert_eq!(
            super::CopyKind::from_rendition("adjusted").singular(),
            "edit"
        );
        assert_eq!(
            super::CopyKind::from_rendition("live_adjusted").singular(),
            "edit"
        );
        assert_eq!(
            super::CopyKind::from_rendition("alternative").singular(),
            "RAW/JPEG pair"
        );
        assert_eq!(
            super::CopyKind::from_rendition("live_original").singular(),
            "Live Photo video"
        );
        assert_eq!(
            super::CopyKind::from_rendition("medium").singular(),
            "other file"
        );
        assert_eq!(
            totals.summary(),
            "Dry run: a sync would download 6 files, 30.0 MB (originals: 1, edits: 2, \
             RAW/JPEG pairs: 1, Live Photo videos: 1, other files: 1). No files or state were \
             changed."
        );
        assert_eq!(
            super::PlannedDownloads::default().summary(),
            "Dry run: nothing to download. No files or state were changed."
        );
    }

    #[test]
    fn approximate_size_uses_decimal_units() {
        assert_eq!(super::approximate_size(0), "0 bytes");
        assert_eq!(super::approximate_size(999), "999 bytes");
        assert_eq!(super::approximate_size(1_500), "1.5 KB");
        assert_eq!(super::approximate_size(999_949), "999.9 KB");
        assert_eq!(super::approximate_size(999_960), "1.0 MB");
        assert_eq!(super::approximate_size(999_960_000_000), "1.0 TB");
        assert_eq!(super::approximate_size(61_800_000_000), "61.8 GB");
        assert_eq!(super::approximate_size(5_000_000_000_000_000), "5000.0 TB");
    }
}
