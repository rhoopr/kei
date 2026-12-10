//! RFC 3339 text in the exact form kei has always written and read.
//!
//! kei wrote these strings with chrono 0.4: `health.json`, `report.json`, the
//! manifest, and the support history and bundle. Readers and dashboards may
//! match them, so the fraction keeps chrono's 3, 6 or 9 digits and the offset
//! keeps its `+00:00` or `Z` form. jiff's own printer drops trailing zeros.
//! Parsing keeps chrono's grammar: a four-digit year, `T`, `t` or a space
//! between date and time, any number of fraction digits (past nine ignored),
//! leap second 60, and an offset of `Z`, `z` or `±HH:MM`.
//!
//! The module depends only on jiff and std so its output can be compared with
//! chrono's outside the kei tree.

use std::fmt::Write as _;

use jiff::civil::{Date, DateTime, Time};

use super::strftime::{OffsetPrecision, write_auto_fraction, write_offset};

/// How many fraction digits to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seconds {
    /// Whole seconds only.
    Whole,
    /// Nothing for a whole second, otherwise 3, 6 or 9 digits.
    Auto,
}

/// Write `civil` at `offset_seconds` as RFC 3339. `use_z` writes `Z` for a
/// zero offset in place of `+00:00`. `leap` writes second 60.
pub(crate) fn write_with_leap(
    out: &mut String,
    civil: DateTime,
    offset_seconds: i32,
    seconds: Seconds,
    use_z: bool,
    leap: bool,
) {
    let year = civil.year();
    let _ = if (0..=9999).contains(&year) {
        write!(out, "{year:04}")
    } else {
        // ISO 8601 needs the sign for years outside 0000-9999.
        write!(out, "{year:+05}")
    };
    let second = civil.second() + i8::from(leap);
    let _ = write!(
        out,
        "-{:02}-{:02}T{:02}:{:02}:{second:02}",
        civil.month(),
        civil.day(),
        civil.hour(),
        civil.minute(),
    );
    if seconds == Seconds::Auto {
        write_auto_fraction(out, i64::from(civil.subsec_nanosecond()));
    }
    if use_z && offset_seconds == 0 {
        out.push('Z');
    } else {
        write_offset(out, offset_seconds, OffsetPrecision::Minutes, true);
    }
}

/// [`write_with_leap`] for a time that is not a leap second.
pub(crate) fn write(
    out: &mut String,
    civil: DateTime,
    offset_seconds: i32,
    seconds: Seconds,
    use_z: bool,
) {
    write_with_leap(out, civil, offset_seconds, seconds, use_z, false);
}

/// A parsed RFC 3339 time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Parsed {
    /// Wall clock at `offset_seconds`. A leap second reads as second 59 with
    /// `leap` set.
    pub(crate) civil: DateTime,
    /// Seconds east of UTC, whole minutes within ±23:59.
    pub(crate) offset_seconds: i32,
    /// The text named second 60.
    pub(crate) leap: bool,
}

/// Parse RFC 3339 text the way chrono 0.4's `parse_from_rfc3339` did.
pub(crate) fn parse(text: &str) -> Option<Parsed> {
    let bytes = text.as_bytes();
    let fixed = bytes.get(..19)?;
    let digit = |index: usize| -> Option<u8> {
        let byte = *fixed.get(index)?;
        byte.is_ascii_digit().then(|| byte - b'0')
    };
    let two = |index: usize| -> Option<u8> { Some(digit(index)? * 10 + digit(index + 1)?) };
    let year = i16::from(digit(0)?) * 1000
        + i16::from(digit(1)?) * 100
        + i16::from(digit(2)?) * 10
        + i16::from(digit(3)?);
    if fixed.get(4) != Some(&b'-') || fixed.get(7) != Some(&b'-') {
        return None;
    }
    let month = two(5)?;
    let day = two(8)?;
    if !matches!(fixed.get(10), Some(b't' | b'T' | b' ')) {
        return None;
    }
    let hour = two(11)?;
    if fixed.get(13) != Some(&b':') {
        return None;
    }
    let minute = two(14)?;
    if fixed.get(16) != Some(&b':') {
        return None;
    }
    let second = two(17)?;
    let date = Date::new(year, i8::try_from(month).ok()?, i8::try_from(day).ok()?).ok()?;
    let leap = second == 60;
    let second = if leap { 59 } else { second };

    let mut rest = text.get(19..)?;
    let mut nanos = 0;
    if let Some(fraction) = rest.strip_prefix('.') {
        let (tail, value) = super::strptime::fraction(fraction)?;
        nanos = value;
        rest = tail;
    }
    let time = Time::new(
        i8::try_from(hour).ok()?,
        i8::try_from(minute).ok()?,
        i8::try_from(second).ok()?,
        i32::try_from(nanos).ok()?,
    )
    .ok()?;
    let (rest, offset_seconds) = offset(rest)?;
    if !rest.is_empty() {
        return None;
    }
    Some(Parsed {
        civil: date.to_datetime(time),
        offset_seconds,
        leap,
    })
}

/// `Z`, `z` or `±HH:MM` (also U+2212 for minus), hours 00-99, minutes 00-59.
/// The result must lie within ±23:59:59.
fn offset(text: &str) -> Option<(&str, i32)> {
    if let Some(rest) = text.strip_prefix(['Z', 'z']) {
        return Some((rest, 0));
    }
    let (negative, rest) = if let Some(rest) = text.strip_prefix('+') {
        (false, rest)
    } else if let Some(rest) = text.strip_prefix('-') {
        (true, rest)
    } else {
        (true, text.strip_prefix('\u{2212}')?)
    };
    let bytes = rest.as_bytes();
    let (h1, h2) = (*bytes.first()?, *bytes.get(1)?);
    if !h1.is_ascii_digit() || !h2.is_ascii_digit() {
        return None;
    }
    let hours = i32::from((h1 - b'0') * 10 + (h2 - b'0'));
    let rest = rest.get(2..)?.strip_prefix(':')?;
    let bytes = rest.as_bytes();
    let (m1, m2) = (*bytes.first()?, *bytes.get(1)?);
    if !(b'0'..=b'5').contains(&m1) || !m2.is_ascii_digit() {
        return None;
    }
    let minutes = i32::from((m1 - b'0') * 10 + (m2 - b'0'));
    let seconds = hours * 3600 + minutes * 60;
    if seconds > super::WIDEST_OFFSET_SECONDS {
        return None;
    }
    Some((rest.get(2..)?, if negative { -seconds } else { seconds }))
}

/// Re-express RFC 3339 text in UTC with a `+00:00` offset, as kei's support
/// files have always stored it. `None` when the text is not RFC 3339 or the
/// instant falls outside the years jiff supports.
pub(crate) fn normalize_to_utc(text: &str) -> Option<String> {
    let parsed = parse(text)?;
    let offset = jiff::tz::Offset::from_seconds(parsed.offset_seconds).ok()?;
    let instant = offset.to_timestamp(parsed.civil).ok()?;
    let civil = jiff::tz::Offset::UTC.to_datetime(instant);
    let mut out = String::with_capacity(32);
    write_with_leap(&mut out, civil, 0, Seconds::Auto, false, parsed.leap);
    Some(out)
}
