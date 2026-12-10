//! Dates and times, read and written the way kei always has.
//!
//! kei used chrono 0.4 until RUSTSEC-2026-0543 marked it unmaintained, and
//! moved to jiff. Folder names, file times, metadata kei wrote into photos,
//! date filters and the JSON and CSV files other tools read all depend on
//! exact chrono behavior, so this module is the one place that turns jiff
//! values into those forms. It keeps these rules:
//!
//! - Capture offsets: Apple's offset is used only within ±86 399 seconds,
//!   chrono's `FixedOffset` range. jiff allows ±93 599.
//! - Unix seconds round down, so a time before 1970 with a fraction gets the
//!   earlier second. jiff's `as_second` rounds toward zero.
//! - Fractions print with 3, 6 or 9 digits, or none for a whole second. jiff
//!   drops trailing zeros.
//! - Folder templates keep chrono's date codes ([`strftime`]).
//! - Text parsing keeps chrono's rules ([`strptime`], [`rfc3339`]).
//! - A date or time outside the years jiff supports (-9999 to 9999) is
//!   treated as missing. chrono went further, but no photo carries such a
//!   date.

pub(crate) mod rfc3339;
pub(crate) mod strftime;
pub(crate) mod strptime;
pub(crate) mod zone;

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
pub(crate) const fn unix_seconds(instant: Timestamp) -> i64 {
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

/// The current Unix time in whole milliseconds, rounded down.
pub(crate) fn now_unix_millis() -> i64 {
    now().as_millisecond()
}

/// The instant `seconds` after the Unix epoch, or `None` outside jiff's
/// range.
pub(crate) fn from_unix_seconds(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_second(seconds).ok()
}

/// The instant `millis` milliseconds after the Unix epoch, as iCloud sends
/// capture and deletion dates. A fraction of a millisecond is dropped toward
/// zero. `None` for NaN, values outside `i64`, and instants outside jiff's
/// range.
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

/// `time` as an instant, or `None` outside jiff's range.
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
/// system zone the same way chrono's `Local` did, and uses UTC when neither
/// names a zone kei can load.
pub(crate) fn host_offset(instant: Timestamp) -> Offset {
    jiff::tz::TimeZone::system().to_offset(instant)
}

/// A host-local wall clock as an instant. `None` when the wall clock does not
/// happen on this computer (skipped by a daylight-saving change) or happens
/// twice (repeated by one). See [`zone`] for the edges.
pub(crate) fn host_local_instant(civil: jiff::civil::DateTime) -> Option<Timestamp> {
    zone::local_instant_in(&jiff::tz::TimeZone::system(), civil)
}

/// An instant together with the fixed offset its wall clock is read at.
///
/// Two values are equal when they name the same instant, whatever their
/// offsets, as chrono's `DateTime<FixedOffset>` compared.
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

    pub(crate) const fn timestamp(&self) -> Timestamp {
        self.instant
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
    /// outside jiff's range.
    pub(crate) fn checked_add(&self, duration: jiff::SignedDuration) -> Option<Self> {
        Some(Self::new(self.instant.checked_add(duration).ok()?, self.offset))
    }

    fn moment(&self) -> strftime::Moment {
        strftime::Moment {
            civil: self.civil(),
            offset_seconds: self.offset.seconds(),
            unix_seconds: unix_seconds(self.instant),
        }
    }

    /// Render a folder template's date codes.
    pub(crate) fn render(&self, template: &str) -> Result<String, strftime::InvalidCode> {
        strftime::render(template, &self.moment())
    }

    /// `YYYY:MM:DD HH:MM:SS`, the EXIF date and time form.
    pub(crate) fn exif_date_time(&self) -> String {
        let civil = self.civil();
        let mut out = String::with_capacity(19);
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "{}:{:02}:{:02} {:02}:{:02}:{:02}",
                year4(civil.year()),
                civil.month(),
                civil.day(),
                civil.hour(),
                civil.minute(),
                civil.second()
            ),
        );
        out
    }

    /// `YYYY-MM-DDTHH:MM:SS` and a fraction of 3, 6 or 9 digits when the
    /// time has one, the XMP date form kei writes.
    pub(crate) fn xmp_date_time(&self) -> String {
        let civil = self.civil();
        let mut out = String::with_capacity(29);
        let _ = std::fmt::Write::write_fmt(
            &mut out,
            format_args!(
                "{}-{:02}-{:02}T{:02}:{:02}:{:02}",
                year4(civil.year()),
                civil.month(),
                civil.day(),
                civil.hour(),
                civil.minute(),
                civil.second()
            ),
        );
        strftime::write_auto_fraction(&mut out, i64::from(civil.subsec_nanosecond()));
        out
    }

    /// RFC 3339 with this value's offset, such as
    /// `2025-01-15T11:30:00.120+01:00`.
    pub(crate) fn to_rfc3339(&self) -> String {
        let mut out = String::with_capacity(32);
        rfc3339::write(
            &mut out,
            self.civil(),
            self.offset.seconds(),
            rfc3339::Seconds::Auto,
            false,
        );
        out
    }
}

impl std::fmt::Display for LocalTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_rfc3339())
    }
}

/// A year as chrono's `%Y` writes it with zero padding.
fn year4(year: i16) -> String {
    let year = i64::from(year);
    if (0..10_000).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+05}")
    }
}

/// `instant` in UTC as RFC 3339 with a `+00:00` offset, such as
/// `2025-01-15T10:30:00.120+00:00`.
pub(crate) fn rfc3339_utc(instant: Timestamp) -> String {
    utc_text(instant, rfc3339::Seconds::Auto, false)
}

/// `instant` in UTC as RFC 3339 ending in `Z`, such as
/// `2025-01-15T10:30:00.120Z`. kei's JSON files use this form.
pub(crate) fn rfc3339_utc_z(instant: Timestamp) -> String {
    utc_text(instant, rfc3339::Seconds::Auto, true)
}

/// `instant` in UTC as RFC 3339 in whole seconds ending in `Z`.
pub(crate) fn rfc3339_utc_whole_z(instant: Timestamp) -> String {
    utc_text(instant, rfc3339::Seconds::Whole, true)
}

fn utc_text(instant: Timestamp, seconds: rfc3339::Seconds, use_z: bool) -> String {
    let mut out = String::with_capacity(32);
    rfc3339::write(&mut out, Offset::UTC.to_datetime(instant), 0, seconds, use_z);
    out
}

/// `instant` in UTC as `YYYY-MM-DD HH:MM:SS`.
pub(crate) fn utc_date_time(instant: Timestamp) -> String {
    let civil = Offset::UTC.to_datetime(instant);
    format!(
        "{}-{:02}-{:02} {:02}:{:02}:{:02}",
        year4(civil.year()),
        civil.month(),
        civil.day(),
        civil.hour(),
        civil.minute(),
        civil.second()
    )
}

/// The calendar date in `YYYY-MM-DD` form, as config files write it.
pub(crate) fn date_text(date: Date) -> String {
    format!(
        "{}-{:02}-{:02}",
        year4(date.year()),
        date.month(),
        date.day()
    )
}

/// Serde for instants in kei's JSON form, `2025-01-15T10:30:00.120Z`.
pub(crate) mod serde_utc {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::Timestamp;

    pub(crate) fn serialize<S: Serializer>(
        instant: &Timestamp,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::rfc3339_utc_z(*instant))
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Timestamp, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse(&text).ok_or_else(|| serde::de::Error::custom("not an RFC 3339 date and time"))
    }

    fn parse(text: &str) -> Option<Timestamp> {
        let parsed = super::rfc3339::parse(text)?;
        let offset = super::Offset::from_seconds(parsed.offset_seconds).ok()?;
        let instant = offset.to_timestamp(parsed.civil).ok()?;
        if parsed.leap {
            // chrono kept a leap second past :59 of the same minute.
            instant
                .checked_add(jiff::SignedDuration::from_nanos(999_999_999))
                .ok()
        } else {
            Some(instant)
        }
    }

    /// The same for an optional instant.
    pub(crate) mod option {
        use serde::{Deserialize, Deserializer, Serializer};

        use super::Timestamp;

        #[allow(
            clippy::ref_option,
            reason = "serde's serialize_with passes a reference to the field"
        )]
        pub(crate) fn serialize<S: Serializer>(
            instant: &Option<Timestamp>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match instant {
                Some(instant) => serializer.serialize_some(&super::super::rfc3339_utc_z(*instant)),
                None => serializer.serialize_none(),
            }
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Timestamp>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .map(|text| {
                    super::parse(&text)
                        .ok_or_else(|| serde::de::Error::custom("not an RFC 3339 date and time"))
                })
                .transpose()
        }
    }
}

#[cfg(test)]
mod tests;
