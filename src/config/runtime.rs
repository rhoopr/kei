//! Resolved runtime policy types and date-bound semantics.

use crate::dates::{Date, Timestamp};
use crate::password::SecretString;
use crate::types::{Domain, FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum MediaKind {
    Photos,
    Videos,
    LivePhotos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum MediaExclusion {
    Photos,
    Videos,
    LivePhotoStills,
    LivePhotoVideos,
}

impl MediaExclusion {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Photos => "photos",
            Self::Videos => "videos",
            Self::LivePhotoStills => "live-photo-stills",
            Self::LivePhotoVideos => "live-photo-videos",
        }
    }
    pub(crate) fn live_mode(exclusions: &[Self]) -> LivePhotoMode {
        match (
            exclusions.contains(&Self::LivePhotoStills),
            exclusions.contains(&Self::LivePhotoVideos),
        ) {
            (false, false) => LivePhotoMode::Both,
            (false, true) => LivePhotoMode::ImageOnly,
            (true, false) => LivePhotoMode::VideoOnly,
            (true, true) => LivePhotoMode::Skip,
        }
    }

    pub(crate) fn from_selection(media: MediaSelection, live: LivePhotoMode) -> Vec<Self> {
        [
            (!media.photos, Self::Photos),
            (!media.videos, Self::Videos),
            (
                !media.live_photos
                    || matches!(live, LivePhotoMode::Skip | LivePhotoMode::VideoOnly),
                Self::LivePhotoStills,
            ),
            (
                !media.live_photos
                    || matches!(live, LivePhotoMode::Skip | LivePhotoMode::ImageOnly),
                Self::LivePhotoVideos,
            ),
        ]
        .into_iter()
        .filter_map(|(excluded, kind)| excluded.then_some(kind))
        .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MediaSelection {
    pub photos: bool,
    pub videos: bool,
    pub live_photos: bool,
}

impl Default for MediaSelection {
    fn default() -> Self {
        Self::all()
    }
}

impl MediaSelection {
    pub(crate) const fn all() -> Self {
        Self {
            photos: true,
            videos: true,
            live_photos: true,
        }
    }

    pub(crate) const fn skip_videos(self) -> bool {
        !self.videos
    }

    pub(crate) const fn skip_photos(self) -> bool {
        !self.photos
    }

    pub(crate) const fn is_all(self) -> bool {
        self.photos && self.videos && self.live_photos
    }

    pub(crate) fn to_kinds(self) -> Vec<MediaKind> {
        [
            (self.photos, MediaKind::Photos),
            (self.videos, MediaKind::Videos),
            (self.live_photos, MediaKind::LivePhotos),
        ]
        .into_iter()
        .filter_map(|(enabled, kind)| enabled.then_some(kind))
        .collect()
    }
}

#[derive(Debug)]
pub struct AuthConfig {
    pub username: String,
    pub password: Option<SecretString>,
    pub password_file: Option<PathBuf>,
    pub password_command: Option<String>,
    pub cookie_directory: PathBuf,
    pub domain: Domain,
    pub save_password: bool,
}

#[derive(Debug)]
pub struct DownloadSettings {
    pub directory: PathBuf,
    pub folder_structure: String,
    pub folder_structure_albums: String,
    pub folder_structure_smart_folders: String,
    pub threads_num: u16,
    pub bandwidth_limit: Option<u64>,
    pub no_progress_bar: bool,
}

#[derive(Debug)]
pub struct FilterConfig {
    pub selection: crate::selection::Selection,
    pub media: MediaSelection,
    pub skip_created_before: Option<CreatedDateFilter>,
    pub skip_created_after: Option<CreatedDateFilter>,
    pub persistent_skip_created_before: Option<String>,
    pub persistent_skip_created_after: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreatedDateFilter {
    Instant(Timestamp),
    CaptureDate(Date),
}

impl CreatedDateFilter {
    pub(crate) fn excludes_before(self, created_at: Timestamp, capture_date: Date) -> bool {
        match self {
            Self::Instant(boundary) => created_at < boundary,
            Self::CaptureDate(boundary) => capture_date < boundary,
        }
    }

    pub(crate) fn excludes_after(self, created_at: Timestamp, capture_date: Date) -> bool {
        match self {
            Self::Instant(boundary) => created_at > boundary,
            Self::CaptureDate(boundary) => capture_date > boundary,
        }
    }

    /// True when the two bounds admit no asset at all, whatever capture
    /// offset it carries.
    ///
    /// Bounds of the same form compare exactly. A capture date names a span of
    /// instants rather than one, because the filter compares each asset's
    /// capture-local date, so a mixed window is judged against the widest
    /// capture offset kei accepts. Reporting a workable window as impossible would
    /// be worse than staying quiet about a narrow contradictory one.
    pub(crate) fn is_strictly_after(self, other: Self) -> bool {
        match (self, other) {
            (Self::Instant(before), Self::Instant(after)) => before > after,
            (Self::CaptureDate(before), Self::CaptureDate(after)) => before > after,
            (Self::CaptureDate(before), Self::Instant(after)) => {
                Self::earliest_instant_on(before) > after
            }
            (Self::Instant(before), Self::CaptureDate(after)) => {
                Self::first_instant_after(after).is_some_and(|end| before >= end)
            }
        }
    }

    /// Widest capture offset kei uses, in seconds. A capture-local calendar
    /// day therefore spans this much beyond the UTC day on each side.
    const WIDEST_OFFSET_SECONDS: i64 = crate::dates::WIDEST_OFFSET_SECONDS as i64;

    /// Earliest instant an asset can carry and still fall on `date` in
    /// capture-local time.
    fn earliest_instant_on(date: Date) -> Timestamp {
        Self::utc_midnight(date)
            .and_then(|midnight| {
                midnight
                    .checked_sub(jiff::SignedDuration::from_secs(Self::WIDEST_OFFSET_SECONDS))
                    .ok()
            })
            .unwrap_or(Timestamp::MIN)
    }

    /// Midnight UTC at the start of `date`. `None` only at the edge of the
    /// representable calendar.
    fn utc_midnight(date: Date) -> Option<Timestamp> {
        jiff::tz::Offset::UTC
            .to_timestamp(date.to_datetime(jiff::civil::Time::midnight()))
            .ok()
    }

    /// First instant that can no longer fall on `date` in capture-local time.
    /// `None` only at the end of the representable calendar, where declining
    /// to warn is the safe answer.
    fn first_instant_after(date: Date) -> Option<Timestamp> {
        Self::utc_midnight(date.tomorrow().ok()?)?
            .checked_add(jiff::SignedDuration::from_secs(Self::WIDEST_OFFSET_SECONDS))
            .ok()
    }
}

/// Diagnostic rendering only. Each bound names its form, because the two forms
/// compare differently and a message about a contradictory window is only
/// readable once the reader knows which one they gave.
impl std::fmt::Display for CreatedDateFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Instant(boundary) => {
                write!(f, "instant {}", boundary.strftime("%Y-%m-%dT%H:%M:%SZ"))
            }
            Self::CaptureDate(boundary) => write!(f, "capture date {boundary}"),
        }
    }
}

/// One way the resolved selection leaves part of the iCloud library out of
/// the backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeReason {
    /// `albums` names albums, or is `["none"]`.
    NamedAlbums,
    /// `albums` excludes albums with `!name`.
    AlbumExclusions,
    /// `unfiled = false`: photos outside albums are not saved.
    UnfiledOff,
    /// `smart_folders` selects smart folders.
    SmartFolders,
    /// `exclude` leaves out a kind of media or half of Live Photos.
    Excludes,
    /// `skip_created_before` or `skip_created_after` is set.
    DateRange,
    /// `libraries` leaves out the personal library or a library kei knows.
    LibraryNotSelected,
    /// The personal library links to photos in a Shared Library that is not
    /// selected.
    UnselectedSharedLibrary { photos: u64 },
}

impl ScopeReason {
    /// Stable machine name, as `report.json` writes it.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::NamedAlbums => "named_albums",
            Self::AlbumExclusions => "album_exclusions",
            Self::UnfiledOff => "unfiled_off",
            Self::SmartFolders => "smart_folders",
            Self::Excludes => "excludes",
            Self::DateRange => "date_range",
            Self::LibraryNotSelected => "library_not_selected",
            Self::UnselectedSharedLibrary { .. } => "unselected_shared_library",
        }
    }

    /// The photo count the reason carries, when kei knows it.
    pub(crate) const fn photos(self) -> Option<u64> {
        match self {
            Self::UnselectedSharedLibrary { photos } => Some(photos),
            _ => None,
        }
    }
}

impl std::fmt::Display for ScopeReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NamedAlbums => f.write_str("named albums"),
            Self::AlbumExclusions => f.write_str("album exclusions"),
            Self::UnfiledOff => f.write_str("photos outside albums are not saved"),
            Self::SmartFolders => f.write_str("smart folder selection"),
            Self::Excludes => f.write_str("excluded media"),
            Self::DateRange => f.write_str("date range"),
            Self::LibraryNotSelected => f.write_str("a library is not selected"),
            Self::UnselectedSharedLibrary { photos: 1 } => {
                f.write_str("a Shared Library that is not selected holds 1 photo")
            }
            Self::UnselectedSharedLibrary { photos } => write!(
                f,
                "a Shared Library that is not selected holds {photos} photos"
            ),
        }
    }
}

/// Whether the selection covers the whole iCloud library, as far as kei
/// knows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) reasons: Vec<ScopeReason>,
}

impl Scope {
    pub(crate) fn is_whole(&self) -> bool {
        self.reasons.is_empty()
    }

    /// Stable machine name, as `report.json` writes it.
    pub(crate) fn as_str(&self) -> &'static str {
        if self.is_whole() {
            "whole_library"
        } else {
            "partial"
        }
    }
}

impl std::fmt::Display for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_whole() {
            return f.write_str("whole library");
        }
        f.write_str("partial: ")?;
        for (index, reason) in self.reasons.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{reason}")?;
        }
        Ok(())
    }
}

impl Config {
    /// How the resolved selection narrows a sync below a full sweep of the
    /// selected libraries. This is the one owner of that question: a
    /// `--refresh-metadata` repair refuses when it is not empty, and the
    /// backup scope starts from it.
    ///
    /// Only what the selection resolves to counts: `albums = ["all"]` and
    /// `smart_folders = ["none"]` are the defaults whether written or not.
    /// Excluding either half of Live Photos narrows it too, though the media
    /// selection still counts Live Photos as selected.
    pub(crate) fn selection_narrowing(&self) -> Vec<ScopeReason> {
        use crate::selection::{AlbumSelector, SmartFolderSelector};
        let filters = &self.filters;
        let mut reasons = Vec::new();
        match &filters.selection.albums {
            AlbumSelector::All { excluded } if excluded.is_empty() => {}
            AlbumSelector::All { .. } => reasons.push(ScopeReason::AlbumExclusions),
            AlbumSelector::None | AlbumSelector::Named { .. } => {
                reasons.push(ScopeReason::NamedAlbums);
            }
        }
        if !filters.selection.unfiled {
            reasons.push(ScopeReason::UnfiledOff);
        }
        if !matches!(filters.selection.smart_folders, SmartFolderSelector::None) {
            reasons.push(ScopeReason::SmartFolders);
        }
        if !filters.media.is_all()
            || self.photos.live_photo_mode != crate::types::LivePhotoMode::Both
        {
            reasons.push(ScopeReason::Excludes);
        }
        if filters.skip_created_before.is_some() || filters.skip_created_after.is_some() {
            reasons.push(ScopeReason::DateRange);
        }
        reasons
    }

    /// True when the resolved selection narrows a sync below a full sweep of
    /// the selected libraries, so a `--refresh-metadata` repair cannot
    /// revisit every downloaded asset in scope.
    pub(crate) fn narrows_enumeration(&self) -> bool {
        !self.selection_narrowing().is_empty()
    }

    /// What the backup covers: the selection's narrowing, plus libraries
    /// left out. A library counts as not selected when the selection leaves
    /// out the personal library or one of `known_zones`, the libraries kei
    /// has recorded or resolved; an exclusion that matches no known library
    /// changes nothing. `unselected_shared` counts photos in a Shared Library
    /// that is not selected, through the personal library's stand-ins for
    /// them; kei learns of a Shared Library it never synced only that way.
    pub(crate) fn backup_scope(&self, unselected_shared: u64, known_zones: &[String]) -> Scope {
        let mut reasons = self.selection_narrowing();
        let libraries = &self.filters.selection.libraries;
        if !libraries.selects_zone(crate::icloud::photos::PRIMARY_ZONE_NAME)
            || known_zones.iter().any(|zone| !libraries.selects_zone(zone))
        {
            reasons.push(ScopeReason::LibraryNotSelected);
        }
        if unselected_shared > 0 {
            reasons.push(ScopeReason::UnselectedSharedLibrary {
                photos: unselected_shared,
            });
        }
        Scope { reasons }
    }
}

#[derive(Debug)]
pub struct PhotoConfig {
    pub live_photo_mode: LivePhotoMode,
    pub live_photo_mov_filename_policy: LivePhotoMovFilenamePolicy,
    pub edited_naming: crate::types::EditedNaming,
    pub file_match_policy: FileMatchPolicy,
    pub keep_unicode_in_filenames: bool,
}

#[derive(Debug)]
pub struct WatchConfig {
    pub interval: Option<u64>,
    pub notify_systemd: bool,
}

#[derive(Debug)]
pub struct NotificationConfig {
    pub script: Option<PathBuf>,
}

#[derive(Debug)]
pub struct ReportConfig {
    pub json: Option<PathBuf>,
}

#[derive(Debug)]
pub struct ServerConfig {
    pub port: u16,
    pub bind: std::net::IpAddr,
}

#[derive(Debug)]
pub struct UiConfig {
    pub personality_mode: crate::personality::Mode,
    pub friendly_request: Option<bool>,
}

pub use super::metadata::MetadataConfig;

#[derive(Debug)]
pub struct RuntimeConfig {
    pub(crate) config_path: Option<PathBuf>,
    pub dry_run: bool,
    pub only_print_filenames: bool,
    pub refresh_metadata: bool,
    pub repair_capture_timestamps: bool,
}

/// Application configuration.
///
/// Fields are ordered for optimal memory layout:
/// - Heap types first (String, `PathBuf`, Vec, `Option<String>`)
/// - `DateTime` fields (12-16 bytes each)
/// - 8-byte primitives (u64, `Option<u64>`)
/// - 4-byte primitives (u32, `Option<u32>`)
/// - 2-byte primitives (u16)
/// - 1-byte enums
/// - All booleans grouped at the end
pub struct Config {
    pub auth: AuthConfig,
    pub download: DownloadSettings,
    pub filters: FilterConfig,
    pub photos: PhotoConfig,
    pub watch: WatchConfig,
    pub notifications: NotificationConfig,
    pub report: ReportConfig,
    pub server: ServerConfig,
    pub ui: UiConfig,
    pub metadata: MetadataConfig,
    pub runtime: RuntimeConfig,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("username", &self.auth.username)
            .field("password", &"<redacted>")
            .field("directory", &self.download.directory)
            .field("domain", &self.auth.domain)
            .field("cookie_directory", &self.auth.cookie_directory)
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

/// Parse a fixed date-only capture boundary or host-local datetime.
pub(crate) fn parse_created_date_filter(s: &str) -> anyhow::Result<CreatedDateFilter> {
    parse_created_date_filter_in(s, &jiff::tz::TimeZone::system())
}

/// [`parse_created_date_filter`] with a date and time read in `zone`.
fn parse_created_date_filter_in(
    s: &str,
    zone: &jiff::tz::TimeZone,
) -> anyhow::Result<CreatedDateFilter> {
    if s.ends_with('d') {
        anyhow::bail!(
            "Relative dates such as 30d are no longer supported. Use a fixed date (YYYY-MM-DD) or a date and time in this computer's time zone (YYYY-MM-DDTHH:MM:SS), or remove this date limit from [filters] or the command line."
        );
    }
    // `%Y` also reads `25` as the year 0025, which would keep or leave out
    // every photo; ask for the year in full instead.
    let full_year = s
        .split_once('-')
        .is_some_and(|(year, _)| year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()));
    if !full_year {
        anyhow::bail!(
            "'{s}' is not a date kei understands. Write the year in full: use a fixed date like 2025-01-02, or a date and time in this computer's time zone like 2025-01-02T14:30:00, or remove this date limit."
        );
    }
    if let Ok(date) = jiff::civil::Date::strptime("%Y-%m-%d", s) {
        return Ok(CreatedDateFilter::CaptureDate(date));
    }
    if let Ok(civil) = jiff::civil::DateTime::strptime("%Y-%m-%dT%H:%M:%S", s) {
        return crate::dates::instant_in(zone, civil)
            .map(CreatedDateFilter::Instant)
            .ok_or_else(|| anyhow::anyhow!(
                "'{s}' falls in an hour that this computer's clock skips or repeats for daylight saving time, so kei cannot tell which moment you mean. Use a time outside that hour, or a date like 2025-01-02."
            ));
    }
    anyhow::bail!(
        "'{s}' is not a date kei understands. Use a fixed date like 2025-01-02, or a date and time in this computer's time zone like 2025-01-02T14:30:00, or remove this date limit."
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Config, CreatedDateFilter, Scope, ScopeReason, parse_created_date_filter,
        parse_created_date_filter_in,
    };
    use crate::config::input::TomlConfig;
    use crate::config::test_support::{default_globals, default_password, default_sync};
    use jiff::civil::date;

    /// Midnight UTC at the start of the given day.
    fn utc_midnight(year: i16, month: i8, day: i8) -> crate::dates::Timestamp {
        jiff::tz::Offset::UTC
            .to_timestamp(date(year, month, day).at(0, 0, 0, 0))
            .unwrap()
    }

    /// A time in an hour a daylight saving change skips or repeats is
    /// refused with a message that says so, not one that asks for the format
    /// the user already typed. The hour around it is accepted.
    #[test]
    fn a_time_in_a_skipped_or_repeated_hour_is_refused_as_a_daylight_saving_time() {
        let new_york = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        for text in [
            "2025-03-09T02:00:00",
            "2025-03-09T02:30:00",
            "2025-11-02T01:30:00",
        ] {
            let error = parse_created_date_filter_in(text, &new_york)
                .unwrap_err()
                .to_string();
            assert!(error.contains("daylight saving time"), "{text}: {error}");
            assert!(!error.contains("is not a date kei understands"), "{error}");
        }
        for text in [
            "2025-03-09T01:59:59",
            "2025-03-09T03:00:00",
            "2025-11-02T02:00:00",
        ] {
            assert!(matches!(
                parse_created_date_filter_in(text, &new_york).unwrap(),
                CreatedDateFilter::Instant(_)
            ));
        }
    }

    /// A year without 4 digits is refused: `25-01-02` read as the year 0025
    /// would keep, or leave out, every photo.
    #[test]
    fn a_date_limit_needs_the_year_in_full() {
        for text in [
            "25-01-02",
            "025-01-02",
            "25-01-02T14:30:00",
            "20251-01-02",
            "2025/01/02",
        ] {
            let error = parse_created_date_filter(text).unwrap_err().to_string();
            assert!(error.contains("Write the year in full"), "{text}: {error}");
        }
        assert_eq!(
            parse_created_date_filter("0025-01-02").unwrap(),
            CreatedDateFilter::CaptureDate(date(25, 1, 2)),
            "a year written with 4 digits is taken as written"
        );
    }

    #[test]
    fn test_parse_date_marks_calendar_boundaries() {
        assert_eq!(
            parse_created_date_filter("2025-01-15").unwrap(),
            CreatedDateFilter::CaptureDate(date(2025, 1, 15))
        );
        assert!(matches!(
            parse_created_date_filter("2025-01-15T00:00:00").unwrap(),
            CreatedDateFilter::Instant(_)
        ));
    }
    /// Both limits are inclusive. A date compares the photo's capture date
    /// as shown where it was taken, so a photo at 00:00 or 23:59:59.999 on
    /// the limit's day is kept; a date and time compares the instant, and a
    /// photo taken exactly at it is kept.
    #[test]
    fn date_limits_keep_photos_on_the_limit_itself() {
        let at = |text: &str, offset: i32| {
            let instant: crate::dates::Timestamp = text.parse().unwrap();
            let offset = crate::dates::capture_offset(offset).unwrap();
            (
                instant,
                crate::dates::LocalTime::new(instant, offset).date(),
            )
        };
        let before = CreatedDateFilter::CaptureDate(date(2025, 1, 15));
        let after = CreatedDateFilter::CaptureDate(date(2025, 1, 15));
        // Capture-local midnight at +09:00 is 15:00 UTC the day before.
        let (instant, day) = at("2025-01-14T15:00:00Z", 32_400);
        assert!(!before.excludes_before(instant, day));
        let (instant, day) = at("2025-01-14T14:59:59.999Z", 32_400);
        assert!(before.excludes_before(instant, day));
        // 23:59:59.999 at -05:00 on the 15th is 04:59:59.999 UTC on the 16th.
        let (instant, day) = at("2025-01-16T04:59:59.999Z", -18_000);
        assert!(!after.excludes_after(instant, day));
        let (instant, day) = at("2025-01-16T05:00:00Z", -18_000);
        assert!(after.excludes_after(instant, day));

        let boundary = utc_midnight(2025, 1, 15);
        let instant = CreatedDateFilter::Instant(boundary);
        let day = date(2025, 1, 15);
        assert!(!instant.excludes_before(boundary, day));
        assert!(!instant.excludes_after(boundary, day));
        let just_before = boundary - jiff::SignedDuration::from_millis(1);
        let just_after = boundary + jiff::SignedDuration::from_millis(1);
        assert!(instant.excludes_before(just_before, day));
        assert!(instant.excludes_after(just_after, day));
    }

    /// The contradictory-window warning reads back to whoever wrote the
    /// config, so each bound has to name the form it took rather than leaning
    /// on Rust's derived `Debug`.
    #[test]
    fn filter_bounds_render_their_form_for_diagnostics() {
        assert_eq!(
            CreatedDateFilter::CaptureDate(date(2025, 6, 1)).to_string(),
            "capture date 2025-06-01"
        );
        assert_eq!(
            CreatedDateFilter::Instant(utc_midnight(2025, 1, 1)).to_string(),
            "instant 2025-01-01T00:00:00Z"
        );
    }
    #[test]
    fn test_parse_datetime_iso() {
        let CreatedDateFilter::Instant(dt) =
            parse_created_date_filter("2025-06-15T14:30:00").unwrap()
        else {
            panic!("datetime must resolve to an instant");
        };
        let local = crate::dates::LocalTime::in_host_zone(dt).civil();
        assert_eq!(local, date(2025, 6, 15).at(14, 30, 0, 0));
    }
    #[test]
    fn test_parse_negative_interval_rejected() {
        assert!(parse_created_date_filter("-5d").is_err());
        assert!(parse_created_date_filter("-1d").is_err());
    }
    #[test]
    fn narrows_enumeration_false_for_default_full_sweep() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        assert!(!cfg.narrows_enumeration());
    }
    #[test]
    fn retired_count_cannot_create_runtime_policy() {
        assert!(toml::from_str::<TomlConfig>("[filters]\nrecent = 500\n").is_err());
    }
    #[test]
    fn narrows_enumeration_true_for_date_window() {
        let toml: TomlConfig =
            toml::from_str("[filters]\nskip_created_before = \"2024-01-01\"\n").unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(cfg.narrows_enumeration());
    }
    #[test]
    fn narrows_enumeration_true_for_media_subset() {
        let toml: TomlConfig = toml::from_str(
            "[filters]\nexclude = ['videos', 'live-photo-stills', 'live-photo-videos']\n",
        )
        .unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(cfg.narrows_enumeration());
    }
    /// Written defaults select the same as omitted keys, before and after
    /// `kei config show` drops them from the saved file.
    #[test]
    fn narrows_enumeration_false_for_written_default_selectors() {
        for text in [
            "[filters]\nalbums = [\"all\"]\n",
            "[filters]\nsmart_folders = [\"none\"]\n",
            "[filters]\nalbums = [\"all\"]\nsmart_folders = [\"none\"]\nunfiled = true\n",
        ] {
            let toml: TomlConfig = toml::from_str(text).unwrap();
            let cfg = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&toml),
            )
            .unwrap();
            assert!(!cfg.narrows_enumeration(), "{text}");
            let saved = toml::to_string(&cfg.to_toml()).unwrap();
            let reloaded = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&toml::from_str(&saved).unwrap()),
            )
            .unwrap();
            assert!(!reloaded.narrows_enumeration(), "{saved}");
        }
    }
    #[test]
    fn narrows_enumeration_true_for_album_restrictions() {
        for albums in ["[\"none\"]", "[\"all\", \"!Family\"]", "[\"!Family\"]"] {
            let toml: TomlConfig =
                toml::from_str(&format!("[filters]\nalbums = {albums}\n")).unwrap();
            let cfg = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&toml),
            )
            .unwrap();
            assert!(cfg.narrows_enumeration(), "{albums}");
        }
    }
    #[test]
    fn narrows_enumeration_true_for_one_live_photo_component() {
        for exclude in ["['live-photo-videos']", "['live-photo-stills']"] {
            let toml: TomlConfig =
                toml::from_str(&format!("[filters]\nexclude = {exclude}\n")).unwrap();
            let cfg = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&toml),
            )
            .unwrap();
            assert!(cfg.filters.media.is_all(), "{exclude}");
            assert!(cfg.narrows_enumeration(), "{exclude}");
        }
    }
    #[test]
    fn narrows_enumeration_true_for_album_selection() {
        let toml: TomlConfig = toml::from_str("[filters]\nalbums = [\"Vacation\"]\n").unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(cfg.narrows_enumeration());
    }
    #[test]
    fn narrows_enumeration_true_without_unfiled_pass() {
        let toml: TomlConfig = toml::from_str("[filters]\nunfiled = false\n").unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(cfg.narrows_enumeration());
    }
    fn scope_of(text: &str, unselected_shared: u64) -> Scope {
        scope_with_zones(text, unselected_shared, &[])
    }
    fn scope_with_zones(text: &str, unselected_shared: u64, zones: &[&str]) -> Scope {
        let toml: TomlConfig = toml::from_str(text).unwrap();
        Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap()
        .backup_scope(
            unselected_shared,
            &zones
                .iter()
                .map(|zone| (*zone).to_owned())
                .collect::<Vec<_>>(),
        )
    }
    /// The backup scope starts from the same narrowing `--refresh-metadata`
    /// refuses on, then adds libraries left out.
    #[test]
    fn backup_scope_names_each_way_the_selection_leaves_photos_out() {
        assert_eq!(scope_of("", 0).to_string(), "whole library");
        assert_eq!(scope_of("", 0).as_str(), "whole_library");
        assert_eq!(
            scope_of("[filters]\nalbums = [\"all\"]\nlibraries = [\"all\"]\n", 0).to_string(),
            "whole library"
        );
        for (text, reason) in [
            ("[filters]\nalbums = [\"Trip\"]\n", ScopeReason::NamedAlbums),
            ("[filters]\nalbums = [\"none\"]\n", ScopeReason::NamedAlbums),
            (
                "[filters]\nalbums = [\"!Trip\"]\n",
                ScopeReason::AlbumExclusions,
            ),
            ("[filters]\nunfiled = false\n", ScopeReason::UnfiledOff),
            (
                "[filters]\nsmart_folders = [\"Favorites\"]\n",
                ScopeReason::SmartFolders,
            ),
            ("[filters]\nexclude = ['videos']\n", ScopeReason::Excludes),
            (
                "[filters]\nexclude = ['live-photo-videos']\n",
                ScopeReason::Excludes,
            ),
            (
                "[filters]\nskip_created_after = \"2024-01-01\"\n",
                ScopeReason::DateRange,
            ),
            (
                "[filters]\nlibraries = [\"shared\"]\n",
                ScopeReason::LibraryNotSelected,
            ),
            (
                "[filters]\nlibraries = [\"!primary\", \"shared\"]\n",
                ScopeReason::LibraryNotSelected,
            ),
        ] {
            let scope = scope_of(text, 0);
            assert_eq!(scope.reasons, [reason], "{text}");
            assert_eq!(scope.as_str(), "partial", "{text}");
        }
        // An exclusion counts only against a library kei knows of.
        let shared = "SharedSync-A1B2C3D4-0000-0000-0000-000000000000";
        let excluding = "[filters]\nlibraries = [\"all\", \"!shared\"]\n";
        assert!(scope_with_zones(excluding, 0, &["PrimarySync"]).is_whole());
        assert_eq!(
            scope_with_zones(excluding, 0, &["PrimarySync", shared]).reasons,
            [ScopeReason::LibraryNotSelected]
        );
        assert!(scope_with_zones("[filters]\nlibraries = [\"all\"]\n", 0, &[shared]).is_whole());
        let scope = scope_of("[filters]\nalbums = [\"Trip\"]\nunfiled = false\n", 12);
        assert_eq!(
            scope.to_string(),
            "partial: named albums, photos outside albums are not saved, a Shared Library that \
             is not selected holds 12 photos"
        );
        assert_eq!(
            scope
                .reasons
                .last()
                .map(|reason| (reason.as_str(), reason.photos())),
            Some(("unselected_shared_library", Some(12)))
        );
    }
    #[test]
    fn narrows_enumeration_true_for_smart_folder_selection() {
        let toml: TomlConfig =
            toml::from_str("[filters]\nsmart_folders = [\"Favorites\"]\n").unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(cfg.narrows_enumeration());
    }
    #[test]
    fn contradictory_window_detection_spans_date_and_instant_bounds() {
        let june = CreatedDateFilter::CaptureDate(date(2025, 6, 1));
        let january = CreatedDateFilter::Instant(utc_midnight(2025, 1, 1));

        assert!(!june.is_strictly_after(june), "one capture day is a window");
        assert!(june.is_strictly_after(january));
        assert!(!january.is_strictly_after(june));

        // An asset sitting exactly on an instant bound satisfies both
        // predicates, so equal instants are a window too.
        assert!(!january.is_strictly_after(january));

        // A capture date spans the instants any offset can map onto it, so a
        // mixed window under a day apart still admits assets. Reporting one of
        // these as impossible would contradict what the filter actually does.
        let capture_day = date(2025, 2, 1);
        let instant_at = |year, month, day, hour| {
            CreatedDateFilter::Instant(
                jiff::tz::Offset::UTC
                    .to_timestamp(date(year, month, day).at(hour, 0, 0, 0))
                    .expect("valid time"),
            )
        };

        // 2025-02-01T20:00Z is 2025-02-01 locally at UTC+00.
        assert!(
            !instant_at(2025, 2, 1, 20)
                .is_strictly_after(CreatedDateFilter::CaptureDate(capture_day)),
            "a same-day capture-local asset matches this window"
        );
        // 2025-01-31T20:00Z is 2025-02-01 locally at UTC+14.
        assert!(
            !CreatedDateFilter::CaptureDate(capture_day)
                .is_strictly_after(instant_at(2025, 1, 31, 20)),
            "an eastward offset pulls this asset onto the capture day"
        );

        // The diagnostic still fires once no offset can bridge the gap.
        assert!(
            instant_at(2025, 6, 1, 0)
                .is_strictly_after(CreatedDateFilter::CaptureDate(date(2025, 1, 1)))
        );
    }
}
