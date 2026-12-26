//! Dates and times.
//!
//! kei moved from chrono to jiff when RUSTSEC-2026-0543 marked chrono
//! unmaintained. Most code uses jiff directly. This module holds the few rules
//! that keep existing libraries where they are:
//!
//! - Unix seconds round down, so a photo from before 1970 keeps the file time
//!   it always got. jiff's `as_second` rounds toward zero.
//! - Folder templates may use only the date codes jiff renders the same way
//!   chrono did ([`template`]), so existing date folders keep their names.

pub(crate) mod template;

use std::time::SystemTime;

pub(crate) use jiff::Timestamp;
pub(crate) use jiff::civil::Date;
pub(crate) use jiff::tz::Offset;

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
/// zero. `None` outside the years -9999 to 9999.
pub(crate) fn from_unix_millis_f64(millis: f64) -> Option<Timestamp> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a value past the i64 limits stops at the limit, which jiff refuses"
    )]
    let millis = millis as i64;
    Timestamp::from_millisecond(millis).ok()
}

/// `time` as an instant, or `None` outside the years -9999 to 9999.
pub(crate) fn from_system_time(time: SystemTime) -> Option<Timestamp> {
    Timestamp::try_from(time).ok()
}

/// Apple's capture offset in seconds east of UTC, when kei can use it.
pub(crate) fn capture_offset(seconds: i32) -> Option<Offset> {
    Offset::from_seconds(seconds).ok()
}

/// The offset of this computer's time zone at `instant`. Reads `TZ` and the
/// system zone, and uses UTC when neither names a zone kei can load.
pub(crate) fn host_offset(instant: Timestamp) -> Offset {
    jiff::tz::TimeZone::system().to_offset(instant)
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

    /// `YYYY-MM-DDTHH:MM:SS` with any milliseconds in 3 digits, the XMP date
    /// form kei has always written.
    #[cfg(any(feature = "xmp", test))]
    pub(crate) fn xmp_date_time(&self) -> String {
        let mut text = self.civil().strftime("%Y-%m-%dT%H:%M:%S").to_string();
        push_millis(&mut text, self.subsec_millis());
        text
    }

    /// RFC 3339 with this value's offset, such as
    /// `2025-01-15T11:30:00.120+01:00`, in the exact form chrono wrote. The
    /// metadata pass hashes this text to tell whether a photo's metadata
    /// changed, so a different form would rewrite metadata that did not.
    pub(crate) fn to_rfc3339(self) -> String {
        let mut text = self.civil().strftime("%Y-%m-%dT%H:%M:%S").to_string();
        push_millis(&mut text, self.subsec_millis());
        // Offset seconds round to the nearest minute.
        let seconds = self.offset.seconds();
        let minutes = (seconds.unsigned_abs() + 30) / 60;
        let sign = if seconds < 0 { '-' } else { '+' };
        text.push_str(&format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60));
        text
    }
}

/// Milliseconds as chrono wrote them: nothing for a whole second, otherwise 3
/// digits. iCloud sends whole milliseconds, so there is never a finer part.
fn push_millis(text: &mut String, millis: u32) {
    if millis != 0 {
        text.push_str(&format!(".{millis:03}"));
    }
}

impl std::fmt::Display for LocalTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_rfc3339())
    }
}

#[cfg(test)]
mod tests;
