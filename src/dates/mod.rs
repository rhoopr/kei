//! Dates and times.
//!
//! kei moved from chrono to jiff when RUSTSEC-2026-0543 marked chrono
//! unmaintained. Most code uses jiff directly. This module holds the few rules
//! that keep existing libraries where they are:
//!
//! - Apple's capture offset is used only within ±86 399 seconds, the range
//!   kei has always used. jiff itself allows ±93 599.
//! - Unix seconds round down, so a photo from before 1970 keeps the file time
//!   it always got. jiff's `as_second` rounds toward zero.
//! - Folder templates may use only the date codes jiff renders the same way
//!   chrono did ([`template`]), so existing date folders keep their names.

pub(crate) mod template;

use std::time::SystemTime;

pub(crate) use jiff::Timestamp;
pub(crate) use jiff::civil::Date;
pub(crate) use jiff::tz::Offset;

/// Widest capture offset kei uses, in seconds: one second short of a day.
pub(crate) const WIDEST_OFFSET_SECONDS: i32 = 86_399;

/// The current time.
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Unix seconds of `instant`, rounded down.
pub(crate) fn unix_seconds(instant: Timestamp) -> i64 {
    let seconds = instant.as_second();
    if instant.subsec_nanosecond() < 0 {
        seconds - 1
    } else {
        seconds
    }
}

/// The current Unix time in whole seconds.
pub(crate) fn now_unix_seconds() -> i64 {
    unix_seconds(now())
}

/// The current Unix time in whole milliseconds.
#[cfg(debug_assertions)]
pub(crate) fn now_unix_millis() -> i64 {
    now().as_millisecond()
}

/// The instant `millis` milliseconds after the Unix epoch, as iCloud sends
/// capture and deletion dates. A fraction of a millisecond is dropped toward
/// zero. `None` for NaN, values outside `i64`, and instants outside the years
/// -9999 to 9999.
pub(crate) fn from_unix_millis_f64(millis: f64) -> Option<Timestamp> {
    #[allow(
        clippy::cast_precision_loss,
        reason = "range check is conservative; precision loss at the i64 extremes only affects values jiff rejects anyway"
    )]
    let in_range = (i64::MIN as f64..=i64::MAX as f64).contains(&millis);
    if !in_range {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, reason = "bounds checked above")]
    let millis = millis as i64;
    Timestamp::from_millisecond(millis).ok()
}

/// `time` as an instant, or `None` outside the years -9999 to 9999.
pub(crate) fn from_system_time(time: SystemTime) -> Option<Timestamp> {
    Timestamp::try_from(time).ok()
}

/// Apple's capture offset in seconds east of UTC, when kei can use it.
pub(crate) fn capture_offset(seconds: i32) -> Option<Offset> {
    if !(-WIDEST_OFFSET_SECONDS..=WIDEST_OFFSET_SECONDS).contains(&seconds) {
        return None;
    }
    Offset::from_seconds(seconds).ok()
}

/// The offset of this computer's time zone at `instant`. Reads `TZ` and the
/// system zone, and uses UTC when neither names a zone kei can load.
pub(crate) fn host_offset(instant: Timestamp) -> Offset {
    jiff::tz::TimeZone::system().to_offset(instant)
}

/// A wall clock in this computer's time zone as an instant. `None` when a
/// clock change skips it or repeats it.
#[cfg(test)]
pub(crate) fn host_local_instant(civil: jiff::civil::DateTime) -> Option<Timestamp> {
    instant_in(&jiff::tz::TimeZone::system(), civil)
}

/// [`host_local_instant`] for a given zone.
pub(crate) fn instant_in(
    zone: &jiff::tz::TimeZone,
    civil: jiff::civil::DateTime,
) -> Option<Timestamp> {
    zone.to_ambiguous_timestamp(civil).unambiguous().ok()
}

/// An instant together with the fixed offset its wall clock is read at.
///
/// Two values are equal when they name the same instant, whatever their
/// offsets.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LocalTime {
    instant: Timestamp,
    offset: Offset,
}

impl PartialEq for LocalTime {
    fn eq(&self, other: &Self) -> bool {
        self.instant == other.instant
    }
}

impl Eq for LocalTime {}

impl LocalTime {
    pub(crate) const fn new(instant: Timestamp, offset: Offset) -> Self {
        Self { instant, offset }
    }

    /// `instant` read in this computer's time zone.
    pub(crate) fn in_host_zone(instant: Timestamp) -> Self {
        Self::new(instant, host_offset(instant))
    }

    pub(crate) const fn offset(&self) -> Offset {
        self.offset
    }

    /// The wall clock.
    pub(crate) fn civil(&self) -> jiff::civil::DateTime {
        self.offset.to_datetime(self.instant)
    }

    /// The wall-clock calendar date.
    pub(crate) fn date(&self) -> Date {
        self.civil().date()
    }

    /// Milliseconds past the wall-clock second, 0-999.
    pub(crate) fn subsec_millis(&self) -> u32 {
        self.subsec_nanos() / 1_000_000
    }

    /// Nanoseconds past the wall-clock second.
    pub(crate) fn subsec_nanos(&self) -> u32 {
        u32::try_from(self.civil().subsec_nanosecond()).unwrap_or_default()
    }

    /// The same instant moved by `duration`, keeping the offset. `None`
    /// outside the years -9999 to 9999.
    #[cfg(test)]
    pub(crate) fn checked_add(&self, duration: jiff::SignedDuration) -> Option<Self> {
        Some(Self::new(
            self.instant.checked_add(duration).ok()?,
            self.offset,
        ))
    }

    /// Render strftime codes. Fails only on a code jiff cannot render;
    /// folder templates pass [`template::check`] first.
    pub(crate) fn render(&self, format: &str) -> Result<String, jiff::Error> {
        let zoned = self
            .instant
            .to_zoned(jiff::tz::TimeZone::fixed(self.offset));
        jiff::fmt::strtime::format(format, &zoned)
    }

    /// `YYYY:MM:DD HH:MM:SS`, the EXIF date and time form.
    pub(crate) fn exif_date_time(&self) -> String {
        self.civil().strftime("%Y:%m:%d %H:%M:%S").to_string()
    }

    /// `YYYY-MM-DDTHH:MM:SS` with any fraction of a second in 3, 6 or 9
    /// digits, the XMP date form kei has always written.
    #[cfg(any(feature = "xmp", test))]
    pub(crate) fn xmp_date_time(&self) -> String {
        let mut text = self.civil().strftime("%Y-%m-%dT%H:%M:%S").to_string();
        push_fraction(&mut text, self.subsec_nanos());
        text
    }

    /// RFC 3339 with this value's offset, such as
    /// `2025-01-15T11:30:00.120+01:00`, in the exact form chrono wrote. The
    /// metadata pass hashes this text to tell whether a photo's metadata
    /// changed, so a different form would rewrite metadata that did not.
    pub(crate) fn to_rfc3339(self) -> String {
        let civil = self.civil();
        let mut text = if (0..=9999).contains(&civil.year()) {
            civil.strftime("%Y-%m-%dT%H:%M:%S").to_string()
        } else {
            format!("{:+05}{}", civil.year(), civil.strftime("-%m-%dT%H:%M:%S"))
        };
        push_fraction(&mut text, self.subsec_nanos());
        // Offset seconds round to the nearest minute.
        let seconds = self.offset.seconds();
        let minutes = (seconds.unsigned_abs() + 30) / 60;
        let sign = if seconds < 0 { '-' } else { '+' };
        text.push_str(&format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60));
        text
    }
}

/// A fraction of a second as chrono wrote it: nothing for a whole second,
/// otherwise 3, 6 or 9 digits.
fn push_fraction(text: &mut String, nanos: u32) {
    let fraction = if nanos == 0 {
        String::new()
    } else if nanos.is_multiple_of(1_000_000) {
        format!(".{:03}", nanos / 1_000_000)
    } else if nanos.is_multiple_of(1_000) {
        format!(".{:06}", nanos / 1_000)
    } else {
        format!(".{nanos:09}")
    };
    text.push_str(&fraction);
}

impl std::fmt::Display for LocalTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_rfc3339())
    }
}

#[cfg(test)]
mod tests;
