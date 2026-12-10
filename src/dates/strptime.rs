//! Date and time text read with the rules kei has always used.
//!
//! kei read config dates, EXIF and XMP capture times and GPS dates with
//! chrono 0.4's `parse_from_str`. Its rules differ from jiff's in ways that
//! change which values are accepted: each number may follow spaces, a year
//! may carry a sign and then any number of digits, a fraction may run past
//! nine digits (the rest ignored), a space in the format matches any run of
//! spaces including none, and second 60 is a leap second. This module keeps
//! those rules for the few formats kei reads.
//!
//! The module depends only on jiff and std so its results can be compared
//! with chrono's outside the kei tree.

use jiff::civil::{Date, DateTime, Time};

/// One element of a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Token {
    /// `%Y`
    Year,
    /// `%m`
    Month,
    /// `%d`
    Day,
    /// `%H`
    Hour,
    /// `%M`
    Minute,
    /// `%S`, 0-60.
    Second,
    /// `%.f`: an optional `.` and fraction.
    Fraction,
    /// A space: skips any run of whitespace, including none.
    Space,
    /// Text that must appear exactly.
    Literal(&'static str),
}

/// `%Y-%m-%d`
pub(crate) const DATE_DASHED: &[Token] = &[
    Token::Year,
    Token::Literal("-"),
    Token::Month,
    Token::Literal("-"),
    Token::Day,
];

/// `%Y:%m:%d`, the EXIF date form.
pub(crate) const DATE_COLONS: &[Token] = &[
    Token::Year,
    Token::Literal(":"),
    Token::Month,
    Token::Literal(":"),
    Token::Day,
];

/// `%Y-%m-%dT%H:%M:%S`
pub(crate) const DATE_TIME_T: &[Token] = &[
    Token::Year,
    Token::Literal("-"),
    Token::Month,
    Token::Literal("-"),
    Token::Day,
    Token::Literal("T"),
    Token::Hour,
    Token::Literal(":"),
    Token::Minute,
    Token::Literal(":"),
    Token::Second,
];

/// `%Y:%m:%d %H:%M:%S%.f`, the EXIF date and time form.
pub(crate) const EXIF_DATE_TIME: &[Token] = &[
    Token::Year,
    Token::Literal(":"),
    Token::Month,
    Token::Literal(":"),
    Token::Day,
    Token::Space,
    Token::Hour,
    Token::Literal(":"),
    Token::Minute,
    Token::Literal(":"),
    Token::Second,
    Token::Fraction,
];

/// `%Y-%m-%dT%H:%M:%S%.f`
pub(crate) const ISO_DATE_TIME_T: &[Token] = &[
    Token::Year,
    Token::Literal("-"),
    Token::Month,
    Token::Literal("-"),
    Token::Day,
    Token::Literal("T"),
    Token::Hour,
    Token::Literal(":"),
    Token::Minute,
    Token::Literal(":"),
    Token::Second,
    Token::Fraction,
];

/// `%Y-%m-%d %H:%M:%S%.f`
pub(crate) const ISO_DATE_TIME_SPACE: &[Token] = &[
    Token::Year,
    Token::Literal("-"),
    Token::Month,
    Token::Literal("-"),
    Token::Day,
    Token::Space,
    Token::Hour,
    Token::Literal(":"),
    Token::Minute,
    Token::Literal(":"),
    Token::Second,
    Token::Fraction,
];

/// Leading ASCII digits as a number: at least `min`, at most `max` digits.
fn number(text: &str, min: usize, max: usize) -> Option<(&str, i64)> {
    let digits = text
        .bytes()
        .take(max)
        .take_while(u8::is_ascii_digit)
        .count();
    if digits < min {
        return None;
    }
    let mut value = 0i64;
    for byte in text.bytes().take(digits) {
        value = value
            .checked_mul(10)?
            .checked_add(i64::from(byte - b'0'))?;
    }
    Some((text.get(digits..)?, value))
}

/// A fraction of a second after its `.`: one to nine digits as nanoseconds,
/// with any further digits skipped.
pub(crate) fn fraction(text: &str) -> Option<(&str, u32)> {
    const SCALE: [i64; 10] = [
        0,
        100_000_000,
        10_000_000,
        1_000_000,
        100_000,
        10_000,
        1_000,
        100,
        10,
        1,
    ];
    let (rest, value) = number(text, 1, 9)?;
    let consumed = text.len() - rest.len();
    let nanos = value.checked_mul(*SCALE.get(consumed)?)?;
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    Some((rest, u32::try_from(nanos).ok()?))
}

/// Fields read from text. Fields the format does not name stay at zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Fields {
    year: Option<i64>,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    nanos: u32,
}

fn fields(mut text: &str, format: &[Token]) -> Option<Fields> {
    let mut out = Fields::default();
    for token in format {
        match *token {
            Token::Literal(literal) => text = text.strip_prefix(literal)?,
            Token::Space => text = text.trim_start(),
            Token::Fraction => {
                if let Some(rest) = text.strip_prefix('.') {
                    let (rest, nanos) = fraction(rest)?;
                    out.nanos = nanos;
                    text = rest;
                }
            }
            Token::Year => {
                text = text.trim_start();
                let (rest, year) = if let Some(rest) = text.strip_prefix('-') {
                    let (rest, value) = number(rest, 1, usize::MAX)?;
                    (rest, 0i64.checked_sub(value)?)
                } else if let Some(rest) = text.strip_prefix('+') {
                    number(rest, 1, usize::MAX)?
                } else {
                    number(text, 1, 4)?
                };
                out.year = Some(year);
                text = rest;
            }
            Token::Month | Token::Day | Token::Hour | Token::Minute | Token::Second => {
                let (rest, value) = number(text.trim_start(), 1, 2)?;
                match *token {
                    Token::Month => out.month = value,
                    Token::Day => out.day = value,
                    Token::Hour => out.hour = value,
                    Token::Minute => out.minute = value,
                    _ => out.second = value,
                }
                text = rest;
            }
        }
    }
    text.is_empty().then_some(out)
}

fn date_of(fields: &Fields) -> Option<Date> {
    Date::new(
        i16::try_from(fields.year?).ok()?,
        i8::try_from(fields.month).ok()?,
        i8::try_from(fields.day).ok()?,
    )
    .ok()
}

/// Read a date with a date-only `format`.
pub(crate) fn date(text: &str, format: &[Token]) -> Option<Date> {
    date_of(&fields(text, format)?)
}

/// A wall clock read from text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WallClock {
    /// The time read. A leap second reads as second 59.
    pub(crate) civil: DateTime,
    /// The text named second 60.
    pub(crate) leap: bool,
}

/// Read a date and time with `format`.
pub(crate) fn date_time(text: &str, format: &[Token]) -> Option<WallClock> {
    let fields = fields(text, format)?;
    let date = date_of(&fields)?;
    let leap = fields.second == 60;
    let second = if leap { 59 } else { fields.second };
    let time = Time::new(
        i8::try_from(fields.hour).ok()?,
        i8::try_from(fields.minute).ok()?,
        i8::try_from(second).ok()?,
        i32::try_from(fields.nanos).ok()?,
    )
    .ok()?;
    Some(WallClock {
        civil: date.to_datetime(time),
        leap,
    })
}
