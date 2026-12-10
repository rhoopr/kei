//! Folder template date codes.
//!
//! `folder_structure` templates are strftime strings. kei rendered them with
//! chrono 0.4 before it moved to jiff, and every folder already on disk was
//! named by that renderer. jiff's own strftime differs in several codes (`%x`,
//! `%c`, `%v`, `%+`, `%Z`, `%f`, `%:::z`, non-positive years) and accepts codes
//! chrono rejected, so a template would silently name new folders differently.
//! This module keeps chrono's grammar and output byte for byte, with the POSIX
//! locale chrono used, and reports the codes chrono could not render so the
//! config can reject them.
//!
//! The module depends only on jiff and std so its output can be compared with
//! chrono's outside the kei tree.

use std::fmt::Write as _;

use jiff::civil::{DateTime, Weekday};

/// Why a template cannot be rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InvalidCode {
    /// The template text from the `%` of the bad code to the end of what was
    /// read for it, such as `%Q` or a trailing `%`.
    pub(crate) code: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pad {
    None,
    Zero,
    Space,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Numeric {
    Year,
    YearDiv100,
    YearMod100,
    IsoYear,
    IsoYearDiv100,
    IsoYearMod100,
    Quarter,
    Month,
    Day,
    WeekFromSun,
    WeekFromMon,
    IsoWeek,
    NumDaysFromSun,
    WeekdayFromMon,
    Ordinal,
    Hour,
    Hour12,
    Minute,
    Second,
    Nanosecond,
    Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fixed {
    ShortMonthName,
    LongMonthName,
    ShortWeekdayName,
    LongWeekdayName,
    LowerAmPm,
    UpperAmPm,
    /// `%.f`: 3, 6 or 9 digits, nothing when zero.
    Nanosecond,
    Nanosecond3,
    Nanosecond6,
    Nanosecond9,
    Nanosecond3NoDot,
    Nanosecond6NoDot,
    Nanosecond9NoDot,
    TimezoneName,
    TimezoneOffset,
    TimezoneOffsetColon,
    TimezoneOffsetDoubleColon,
    TimezoneOffsetTripleColon,
    Rfc3339,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item<'a> {
    Literal(&'a str),
    Numeric(Numeric, Pad),
    Fixed(Fixed),
}

const fn num0(spec: Numeric) -> Item<'static> {
    Item::Numeric(spec, Pad::Zero)
}

const fn nums(spec: Numeric) -> Item<'static> {
    Item::Numeric(spec, Pad::Space)
}

const fn num(spec: Numeric) -> Item<'static> {
    Item::Numeric(spec, Pad::None)
}

const fn fixed(spec: Fixed) -> Item<'static> {
    Item::Fixed(spec)
}

const D_FMT: &[Item<'static>] = &[
    num0(Numeric::Month),
    Item::Literal("/"),
    num0(Numeric::Day),
    Item::Literal("/"),
    num0(Numeric::YearMod100),
];
const D_T_FMT: &[Item<'static>] = &[
    fixed(Fixed::ShortWeekdayName),
    Item::Literal(" "),
    fixed(Fixed::ShortMonthName),
    Item::Literal(" "),
    nums(Numeric::Day),
    Item::Literal(" "),
    num0(Numeric::Hour),
    Item::Literal(":"),
    num0(Numeric::Minute),
    Item::Literal(":"),
    num0(Numeric::Second),
    Item::Literal(" "),
    num0(Numeric::Year),
];
const T_FMT: &[Item<'static>] = &[
    num0(Numeric::Hour),
    Item::Literal(":"),
    num0(Numeric::Minute),
    Item::Literal(":"),
    num0(Numeric::Second),
];
const T_FMT_AMPM: &[Item<'static>] = &[
    num0(Numeric::Hour12),
    Item::Literal(":"),
    num0(Numeric::Minute),
    Item::Literal(":"),
    num0(Numeric::Second),
    Item::Literal(" "),
    fixed(Fixed::UpperAmPm),
];
const SHORT_D_FMT: &[Item<'static>] = &[
    num0(Numeric::Month),
    Item::Literal("/"),
    num0(Numeric::Day),
    Item::Literal("/"),
    num0(Numeric::YearMod100),
];
const F_FMT: &[Item<'static>] = &[
    num0(Numeric::Year),
    Item::Literal("-"),
    num0(Numeric::Month),
    Item::Literal("-"),
    num0(Numeric::Day),
];
const R_FMT: &[Item<'static>] = &[
    num0(Numeric::Hour),
    Item::Literal(":"),
    num0(Numeric::Minute),
];
const V_FMT: &[Item<'static>] = &[
    nums(Numeric::Day),
    Item::Literal("-"),
    fixed(Fixed::ShortMonthName),
    Item::Literal("-"),
    num0(Numeric::Year),
];

const SHORT_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const LONG_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const SHORT_WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const LONG_WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// One parsed piece of the template: a run of items or a bad code.
enum Piece<'a> {
    Items(Vec<Item<'a>>),
    Invalid(&'a str),
}

/// Split `template` into items the way chrono 0.4's strict `StrftimeItems`
/// did. A bad code ends at the character that made it bad.
fn pieces(template: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(first) = rest.chars().next() {
        if first != '%' {
            let is_space = first.is_whitespace();
            let end = rest
                .find(|c: char| {
                    if is_space {
                        !c.is_whitespace()
                    } else {
                        c.is_whitespace() || c == '%'
                    }
                })
                .unwrap_or(rest.len());
            let (literal, tail) = rest.split_at(end);
            out.push(Piece::Items(vec![Item::Literal(literal)]));
            rest = tail;
            continue;
        }
        let (piece, tail) = code(rest);
        out.push(piece);
        rest = tail;
    }
    out
}

/// Read one `%` code from the start of `input`.
fn code(input: &str) -> (Piece<'_>, &str) {
    let mut rest = input.get(1..).unwrap_or_default();
    let invalid = |rest: &str| {
        let consumed = input.len() - rest.len();
        Piece::Invalid(input.get(..consumed).unwrap_or(input))
    };
    macro_rules! next {
        () => {
            match rest.chars().next() {
                Some(c) => {
                    rest = rest.get(c.len_utf8()..).unwrap_or_default();
                    c
                }
                None => return (invalid(rest), rest),
            }
        };
    }

    let spec = next!();
    let pad_override = match spec {
        '-' => Some(Pad::None),
        '0' => Some(Pad::Zero),
        '_' => Some(Pad::Space),
        _ => None,
    };
    let is_alternate = spec == '#';
    let spec = if pad_override.is_some() || is_alternate {
        next!()
    } else {
        spec
    };
    // chrono parses `%#z` but cannot format it.
    if is_alternate {
        return (invalid(rest), rest);
    }

    let items: Vec<Item<'_>> = match spec {
        'A' => vec![fixed(Fixed::LongWeekdayName)],
        'B' => vec![fixed(Fixed::LongMonthName)],
        'C' => vec![num0(Numeric::YearDiv100)],
        'D' => SHORT_D_FMT.to_vec(),
        'F' => F_FMT.to_vec(),
        'G' => vec![num0(Numeric::IsoYear)],
        'H' => vec![num0(Numeric::Hour)],
        'I' => vec![num0(Numeric::Hour12)],
        'M' => vec![num0(Numeric::Minute)],
        'P' => vec![fixed(Fixed::LowerAmPm)],
        'R' => R_FMT.to_vec(),
        'S' => vec![num0(Numeric::Second)],
        'T' | 'X' => T_FMT.to_vec(),
        'U' => vec![num0(Numeric::WeekFromSun)],
        'V' => vec![num0(Numeric::IsoWeek)],
        'W' => vec![num0(Numeric::WeekFromMon)],
        'Y' => vec![num0(Numeric::Year)],
        'Z' => vec![fixed(Fixed::TimezoneName)],
        'a' => vec![fixed(Fixed::ShortWeekdayName)],
        'b' | 'h' => vec![fixed(Fixed::ShortMonthName)],
        'c' => D_T_FMT.to_vec(),
        'd' => vec![num0(Numeric::Day)],
        'e' => vec![nums(Numeric::Day)],
        'f' => vec![num0(Numeric::Nanosecond)],
        'g' => vec![num0(Numeric::IsoYearMod100)],
        'j' => vec![num0(Numeric::Ordinal)],
        'k' => vec![nums(Numeric::Hour)],
        'l' => vec![nums(Numeric::Hour12)],
        'm' => vec![num0(Numeric::Month)],
        'n' => vec![Item::Literal("\n")],
        'p' => vec![fixed(Fixed::UpperAmPm)],
        'q' => vec![num(Numeric::Quarter)],
        'r' => T_FMT_AMPM.to_vec(),
        's' => vec![num(Numeric::Timestamp)],
        't' => vec![Item::Literal("\t")],
        'u' => vec![num(Numeric::WeekdayFromMon)],
        'v' => V_FMT.to_vec(),
        'w' => vec![num(Numeric::NumDaysFromSun)],
        'x' => D_FMT.to_vec(),
        'y' => vec![num0(Numeric::YearMod100)],
        'z' => vec![fixed(Fixed::TimezoneOffset)],
        '+' => vec![fixed(Fixed::Rfc3339)],
        ':' => {
            if let Some(tail) = rest.strip_prefix("::z") {
                rest = tail;
                vec![fixed(Fixed::TimezoneOffsetTripleColon)]
            } else if let Some(tail) = rest.strip_prefix(":z") {
                rest = tail;
                vec![fixed(Fixed::TimezoneOffsetDoubleColon)]
            } else if let Some(tail) = rest.strip_prefix('z') {
                rest = tail;
                vec![fixed(Fixed::TimezoneOffsetColon)]
            } else {
                return (invalid(rest), rest);
            }
        }
        '.' => match next!() {
            '3' => match next!() {
                'f' => vec![fixed(Fixed::Nanosecond3)],
                _ => return (invalid(rest), rest),
            },
            '6' => match next!() {
                'f' => vec![fixed(Fixed::Nanosecond6)],
                _ => return (invalid(rest), rest),
            },
            '9' => match next!() {
                'f' => vec![fixed(Fixed::Nanosecond9)],
                _ => return (invalid(rest), rest),
            },
            'f' => vec![fixed(Fixed::Nanosecond)],
            _ => return (invalid(rest), rest),
        },
        '3' => match next!() {
            'f' => vec![fixed(Fixed::Nanosecond3NoDot)],
            _ => return (invalid(rest), rest),
        },
        '6' => match next!() {
            'f' => vec![fixed(Fixed::Nanosecond6NoDot)],
            _ => return (invalid(rest), rest),
        },
        '9' => match next!() {
            'f' => vec![fixed(Fixed::Nanosecond9NoDot)],
            _ => return (invalid(rest), rest),
        },
        '%' => vec![Item::Literal("%")],
        _ => return (invalid(rest), rest),
    };

    // A padding flag applies only to a code that renders one number.
    if let Some(pad) = pad_override {
        return match items.as_slice() {
            [Item::Numeric(spec, _)] => (Piece::Items(vec![Item::Numeric(*spec, pad)]), rest),
            _ => (invalid(rest), rest),
        };
    }
    (Piece::Items(items), rest)
}

/// Check every date code in `template`. Returns the first code kei cannot
/// render.
pub(crate) fn validate(template: &str) -> Result<(), InvalidCode> {
    pieces(template).into_iter().try_for_each(|piece| match piece {
        Piece::Items(_) => Ok(()),
        Piece::Invalid(code) => Err(InvalidCode {
            code: code.to_owned(),
        }),
    })
}

/// The wall clock and offset a template renders.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    /// Wall clock at `offset_seconds`.
    pub(crate) civil: DateTime,
    /// Seconds east of UTC.
    pub(crate) offset_seconds: i32,
    /// Unix seconds of the instant, rounded down.
    pub(crate) unix_seconds: i64,
}

/// Render `template` for `moment`. Fails on the first code [`validate`]
/// rejects.
pub(crate) fn render(template: &str, moment: &Moment) -> Result<String, InvalidCode> {
    let mut out = String::with_capacity(template.len() + 8);
    for piece in pieces(template) {
        match piece {
            Piece::Items(items) => {
                for item in items {
                    write_item(&mut out, item, moment);
                }
            }
            Piece::Invalid(code) => {
                return Err(InvalidCode {
                    code: code.to_owned(),
                });
            }
        }
    }
    Ok(out)
}

fn write_item(out: &mut String, item: Item<'_>, moment: &Moment) {
    match item {
        Item::Literal(text) => out.push_str(text),
        Item::Numeric(spec, pad) => write_numeric(out, spec, pad, moment),
        Item::Fixed(spec) => write_fixed(out, spec, moment),
    }
}

/// chrono casts these values to `u8` before writing two digits. Keep the
/// wrap so negative years render as they always did.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "mirrors chrono's `as u8` wrap for out-of-range values"
)]
const fn wrap_u8(value: i64) -> u8 {
    value as u8
}

fn write_one(out: &mut String, value: u8) {
    out.push(char::from(b'0'.wrapping_add(value)));
}

fn write_two(out: &mut String, value: u8, pad: Pad) {
    let ones = b'0'.wrapping_add(value % 10);
    match (value / 10, pad) {
        (0, Pad::None) => {}
        (0, Pad::Space) => out.push(' '),
        (tens, _) => out.push(char::from(b'0'.wrapping_add(tens))),
    }
    out.push(char::from(ones));
}

fn write_n(out: &mut String, width: usize, value: i64, pad: Pad, always_sign: bool) {
    let _ = if always_sign {
        match pad {
            Pad::None => write!(out, "{value:+}"),
            Pad::Zero => write!(out, "{:+01$}", value, width + 1),
            Pad::Space => write!(out, "{:+1$}", value, width + 1),
        }
    } else {
        match pad {
            Pad::None => write!(out, "{value}"),
            Pad::Zero => write!(out, "{value:0width$}"),
            Pad::Space => write!(out, "{value:width$}"),
        }
    };
}

fn write_hundreds(out: &mut String, value: u8) {
    out.push(char::from(b'0' + value / 10 % 10));
    out.push(char::from(b'0' + value % 10));
}

fn write_year(out: &mut String, year: i64, pad: Pad) {
    if (1000..=9999).contains(&year) {
        write_hundreds(out, wrap_u8(year / 100));
        write_hundreds(out, wrap_u8(year % 100));
    } else {
        write_n(out, 4, year, pad, !(0..10_000).contains(&year));
    }
}

const fn days_from_sunday(weekday: Weekday) -> i64 {
    weekday.to_sunday_zero_offset() as i64
}

const fn days_from_monday(weekday: Weekday) -> i64 {
    weekday.to_monday_zero_offset() as i64
}

fn write_numeric(out: &mut String, spec: Numeric, pad: Pad, moment: &Moment) {
    let civil = moment.civil;
    let date = civil.date();
    let year = i64::from(date.year());
    let iso = date.iso_week_date();
    let iso_year = i64::from(iso.year());
    let ordinal = i64::from(date.day_of_year());
    let weekday = date.weekday();
    let hour = i64::from(civil.hour());
    match spec {
        Numeric::Year => write_year(out, year, pad),
        Numeric::YearDiv100 => write_two(out, wrap_u8(year.div_euclid(100)), pad),
        Numeric::YearMod100 => write_two(out, wrap_u8(year.rem_euclid(100)), pad),
        Numeric::IsoYear => write_year(out, iso_year, pad),
        Numeric::IsoYearDiv100 => write_two(out, wrap_u8(iso_year.div_euclid(100)), pad),
        Numeric::IsoYearMod100 => write_two(out, wrap_u8(iso_year.rem_euclid(100)), pad),
        Numeric::Quarter => write_one(
            out,
            wrap_u8((i64::from(date.month()) - 1).div_euclid(3) + 1),
        ),
        Numeric::Month => write_two(out, wrap_u8(i64::from(date.month())), pad),
        Numeric::Day => write_two(out, wrap_u8(i64::from(date.day())), pad),
        Numeric::WeekFromSun => write_two(
            out,
            wrap_u8((ordinal - days_from_sunday(weekday) + 6) / 7),
            pad,
        ),
        Numeric::WeekFromMon => write_two(
            out,
            wrap_u8((ordinal - days_from_monday(weekday) + 6) / 7),
            pad,
        ),
        Numeric::IsoWeek => write_two(out, wrap_u8(i64::from(iso.week())), pad),
        Numeric::NumDaysFromSun => write_one(out, wrap_u8(days_from_sunday(weekday))),
        Numeric::WeekdayFromMon => write_one(out, wrap_u8(days_from_monday(weekday) + 1)),
        Numeric::Ordinal => write_n(out, 3, ordinal, pad, false),
        Numeric::Hour => write_two(out, wrap_u8(hour), pad),
        Numeric::Hour12 => write_two(out, wrap_u8(hour12(hour)), pad),
        Numeric::Minute => write_two(out, wrap_u8(i64::from(civil.minute())), pad),
        Numeric::Second => write_two(out, wrap_u8(i64::from(civil.second())), pad),
        Numeric::Nanosecond => write_n(
            out,
            9,
            i64::from(civil.subsec_nanosecond()),
            pad,
            false,
        ),
        Numeric::Timestamp => write_n(out, 9, moment.unix_seconds, pad, false),
    }
}

const fn hour12(hour: i64) -> i64 {
    match hour % 12 {
        0 => 12,
        h => h,
    }
}

fn write_fixed(out: &mut String, spec: Fixed, moment: &Moment) {
    let civil = moment.civil;
    let date = civil.date();
    let nano = i64::from(civil.subsec_nanosecond());
    let month0 = usize::try_from(date.month() - 1).unwrap_or_default();
    let weekday0 = usize::try_from(days_from_sunday(date.weekday())).unwrap_or_default();
    let pm = civil.hour() >= 12;
    let _ = match spec {
        Fixed::ShortMonthName => {
            out.push_str(SHORT_MONTHS.get(month0).copied().unwrap_or_default());
            Ok(())
        }
        Fixed::LongMonthName => {
            out.push_str(LONG_MONTHS.get(month0).copied().unwrap_or_default());
            Ok(())
        }
        Fixed::ShortWeekdayName => {
            out.push_str(SHORT_WEEKDAYS.get(weekday0).copied().unwrap_or_default());
            Ok(())
        }
        Fixed::LongWeekdayName => {
            out.push_str(LONG_WEEKDAYS.get(weekday0).copied().unwrap_or_default());
            Ok(())
        }
        Fixed::LowerAmPm => {
            out.push_str(if pm { "pm" } else { "am" });
            Ok(())
        }
        Fixed::UpperAmPm => {
            out.push_str(if pm { "PM" } else { "AM" });
            Ok(())
        }
        Fixed::Nanosecond => {
            write_auto_fraction(out, nano);
            Ok(())
        }
        Fixed::Nanosecond3 => write!(out, ".{:03}", nano / 1_000_000 % 1000),
        Fixed::Nanosecond6 => write!(out, ".{:06}", nano / 1_000 % 1_000_000),
        Fixed::Nanosecond9 => write!(out, ".{nano:09}"),
        Fixed::Nanosecond3NoDot => write!(out, "{:03}", nano / 1_000_000 % 1000),
        Fixed::Nanosecond6NoDot => write!(out, "{:06}", nano / 1_000 % 1_000_000),
        Fixed::Nanosecond9NoDot => write!(out, "{nano:09}"),
        Fixed::TimezoneName => {
            write_offset_name(out, moment.offset_seconds);
            Ok(())
        }
        Fixed::TimezoneOffset => {
            write_offset(out, moment.offset_seconds, OffsetPrecision::Minutes, false);
            Ok(())
        }
        Fixed::TimezoneOffsetColon => {
            write_offset(out, moment.offset_seconds, OffsetPrecision::Minutes, true);
            Ok(())
        }
        Fixed::TimezoneOffsetDoubleColon => {
            write_offset(out, moment.offset_seconds, OffsetPrecision::Seconds, true);
            Ok(())
        }
        Fixed::TimezoneOffsetTripleColon => {
            write_offset(out, moment.offset_seconds, OffsetPrecision::Hours, false);
            Ok(())
        }
        Fixed::Rfc3339 => {
            super::rfc3339::write(
                out,
                civil,
                moment.offset_seconds,
                super::rfc3339::Seconds::Auto,
                false,
            );
            Ok(())
        }
    };
}

/// chrono's `%.f`: nothing for a whole second, otherwise 3, 6 or 9 digits.
pub(crate) fn write_auto_fraction(out: &mut String, nano: i64) {
    let _ = if nano == 0 {
        Ok(())
    } else if nano % 1_000_000 == 0 {
        write!(out, ".{:03}", nano / 1_000_000)
    } else if nano % 1_000 == 0 {
        write!(out, ".{:06}", nano / 1_000)
    } else {
        write!(out, ".{nano:09}")
    };
}

/// `%Z` for a fixed offset: `+HH:MM`, or `+HH:MM:SS` with seconds.
fn write_offset_name(out: &mut String, offset_seconds: i32) {
    let (sign, offset) = if offset_seconds < 0 {
        ('-', -offset_seconds)
    } else {
        ('+', offset_seconds)
    };
    let sec = offset.rem_euclid(60);
    let mins = offset.div_euclid(60);
    let min = mins.rem_euclid(60);
    let hour = mins.div_euclid(60);
    let _ = if sec == 0 {
        write!(out, "{sign}{hour:02}:{min:02}")
    } else {
        write!(out, "{sign}{hour:02}:{min:02}:{sec:02}")
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OffsetPrecision {
    Hours,
    Minutes,
    Seconds,
}

/// chrono's offset writer with zero padding and no `Z`.
pub(crate) fn write_offset(
    out: &mut String,
    offset_seconds: i32,
    precision: OffsetPrecision,
    colons: bool,
) {
    let (sign, off) = if offset_seconds < 0 {
        ('-', -offset_seconds)
    } else {
        ('+', offset_seconds)
    };
    let (hours, mins, secs) = match precision {
        // Minutes and seconds are dropped.
        OffsetPrecision::Hours => (off / 3600, 0, 0),
        // Seconds round to the nearest minute.
        OffsetPrecision::Minutes => {
            let minutes = (off + 30) / 60;
            (minutes / 60, minutes % 60, 0)
        }
        OffsetPrecision::Seconds => {
            let minutes = off / 60;
            (minutes / 60, minutes % 60, off % 60)
        }
    };
    let hours = wrap_u8(i64::from(hours));
    out.push(sign);
    if hours < 10 {
        out.push('0');
        write_one(out, hours);
    } else {
        write_hundreds(out, hours);
    }
    if matches!(
        precision,
        OffsetPrecision::Minutes | OffsetPrecision::Seconds
    ) {
        if colons {
            out.push(':');
        }
        write_hundreds(out, wrap_u8(i64::from(mins)));
    }
    if precision == OffsetPrecision::Seconds {
        if colons {
            out.push(':');
        }
        write_hundreds(out, wrap_u8(i64::from(secs)));
    }
}
