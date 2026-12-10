use super::*;

fn at(text: &str) -> Timestamp {
    text.parse().unwrap()
}

fn local(text: &str, offset_seconds: i32) -> LocalTime {
    LocalTime::new(at(text), Offset::from_seconds(offset_seconds).unwrap())
}

#[test]
fn unix_seconds_round_down_before_1970() {
    // File times for photos taken before 1970 must not move by a second.
    for (millis, seconds) in [
        (-1_500, -2),
        (-1_000, -1),
        (-1, -1),
        (0, 0),
        (999, 0),
        (1_500, 1),
        (1_736_937_000_629, 1_736_937_000),
    ] {
        let instant = Timestamp::from_millisecond(millis).unwrap();
        assert_eq!(unix_seconds(instant), seconds, "{millis} ms");
    }
}

#[test]
fn icloud_millis_keep_millisecond_precision() {
    let instant = from_unix_millis_f64(1_736_937_000_629.0).unwrap();
    assert_eq!(instant.as_millisecond(), 1_736_937_000_629);
    assert_eq!(instant.subsec_nanosecond(), 629_000_000);
    // A fraction of a millisecond is dropped toward zero.
    assert_eq!(
        from_unix_millis_f64(-1_500.9).unwrap().as_millisecond(),
        -1_500
    );
    for unusable in [f64::NAN, f64::INFINITY, 1e300, -1e300, 1e17] {
        assert_eq!(from_unix_millis_f64(unusable), None, "{unusable}");
    }
}

#[test]
fn capture_offsets_stay_within_a_day() {
    for seconds in [0, 3_600, -18_000, 19_800, 50_400, 86_399, -86_399] {
        assert_eq!(
            capture_offset(seconds).map(Offset::seconds),
            Some(seconds),
            "{seconds}"
        );
    }
    // jiff accepts up to ±93 599 seconds; kei never has.
    for seconds in [86_400, -86_400, 93_599, -93_599, i32::MAX, i32::MIN] {
        assert_eq!(capture_offset(seconds), None, "{seconds}");
    }
}

#[test]
fn capture_local_midnight_belongs_to_the_new_day() {
    // 23:59:59.999 and 00:00:00.000 at +09:00 straddle the capture-local
    // date boundary, whatever the host zone.
    let before = local("2024-12-31T14:59:59.999Z", 9 * 3_600);
    let midnight = local("2024-12-31T15:00:00Z", 9 * 3_600);
    assert_eq!(before.date(), jiff::civil::date(2024, 12, 31));
    assert_eq!(midnight.date(), jiff::civil::date(2025, 1, 1));
    assert_eq!(before.render("%Y/%m/%d").unwrap(), "2024/12/31");
    assert_eq!(midnight.render("%Y/%m/%d").unwrap(), "2025/01/01");
}

#[test]
fn folder_codes_render_as_existing_folders_are_named() {
    // Expected text is what chrono 0.4 rendered for the same instant and
    // offset, so folders saved before the move to jiff keep their names.
    let moment = local("2025-03-05T04:05:03.120Z", 5 * 3_600);
    for (template, expected) in [
        ("%Y/%m/%d", "2025/03/05"),
        ("%Y-%m", "2025-03"),
        ("%B %Y", "March 2025"),
        ("%b/%h", "Mar/Mar"),
        ("%a %A", "Wed Wednesday"),
        ("%-m/%-d", "3/5"),
        ("%_m/%e/%0e", " 3/ 5/05"),
        ("%C %y %G %g", "20 25 2025 25"),
        ("%j %U %W %V", "064 09 09 10"),
        ("%u %w Q%q", "3 3 Q1"),
        ("%H %k %I %l", "09  9 09  9"),
        ("%p %P", "AM am"),
        ("%M:%S", "05:03"),
        ("%D %F", "03/05/25 2025-03-05"),
        ("%R %T %X", "09:05 09:05:03 09:05:03"),
        ("%.3f %3f %.6f %9f", ".120 120 .120000 120000000"),
        ("%::z", "+05:00:00"),
        ("100%% %Y", "100% 2025"),
        ("{album}/%Y", "{album}/2025"),
    ] {
        assert_eq!(template::check(template), Ok(()), "{template}");
        assert_eq!(moment.render(template).unwrap(), expected, "{template}");
    }
}

#[test]
fn metadata_date_forms() {
    let moment = local("2025-03-05T04:05:03.120Z", -18_000);
    assert_eq!(moment.exif_date_time(), "2025:03:04 23:05:03");
    assert_eq!(moment.xmp_date_time(), "2025-03-04T23:05:03.120");
    assert_eq!(moment.subsec_millis(), 120);
    assert_eq!(moment.to_rfc3339(), "2025-03-04T23:05:03.120-05:00");

    let whole = local("2025-03-05T04:05:03Z", 0);
    assert_eq!(whole.xmp_date_time(), "2025-03-05T04:05:03");
    assert_eq!(whole.subsec_millis(), 0);
}

/// The metadata pass hashes `to_rfc3339`, so its text must stay what chrono
/// 0.4 wrote; otherwise every photo would look like its metadata changed.
/// Expected values came from chrono's `DateTime<FixedOffset>::to_rfc3339`
/// and `format("%Y-%m-%dT%H:%M:%S%.f")`.
#[test]
fn metadata_hash_text_matches_what_chrono_wrote() {
    for (instant, offset, rfc3339, xmp) in [
        (
            "2025-03-05T04:05:03Z",
            0,
            "2025-03-05T04:05:03+00:00",
            "2025-03-05T04:05:03",
        ),
        (
            "2025-03-05T04:05:03.5Z",
            3_600,
            "2025-03-05T05:05:03.500+01:00",
            "2025-03-05T05:05:03.500",
        ),
        (
            "2025-03-05T04:05:03.000250Z",
            -3_600,
            "2025-03-05T03:05:03.000250-01:00",
            "2025-03-05T03:05:03.000250",
        ),
        (
            "2025-03-05T04:05:03.000000007Z",
            0,
            "2025-03-05T04:05:03.000000007+00:00",
            "2025-03-05T04:05:03.000000007",
        ),
        // Offset seconds round to the nearest minute.
        (
            "2025-03-05T00:00:00Z",
            19_831,
            "2025-03-05T05:30:31+05:31",
            "2025-03-05T05:30:31",
        ),
        (
            "2025-03-05T00:00:00Z",
            -19_829,
            "2025-03-04T18:29:31-05:30",
            "2025-03-04T18:29:31",
        ),
        (
            "2025-03-05T00:00:00Z",
            86_399,
            "2025-03-05T23:59:59+24:00",
            "2025-03-05T23:59:59",
        ),
        (
            "0800-01-01T00:00:00Z",
            0,
            "0800-01-01T00:00:00+00:00",
            "0800-01-01T00:00:00",
        ),
    ] {
        let moment = local(instant, offset);
        assert_eq!(moment.to_rfc3339(), rfc3339, "{instant} {offset}");
        assert_eq!(moment.xmp_date_time(), xmp, "{instant} {offset}");
    }
}

#[test]
fn local_times_compare_by_instant() {
    let utc = local("2025-03-05T04:05:03Z", 0);
    let tokyo = local("2025-03-05T04:05:03Z", 9 * 3_600);
    assert_eq!(utc, tokyo);
    assert_ne!(utc.civil(), tokyo.civil());
}

/// A date and time limit names one wall clock. Around a clock change, a time
/// the clock skips or shows twice names no single instant, so kei refuses it
/// instead of guessing. The zone here is New York's rule, so the result does
/// not depend on the computer running the test.
#[test]
fn wall_clocks_at_a_clock_change_name_one_instant_or_none() {
    let new_york = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
    let at_clock = |month, day, hour, minute, second| {
        instant_in(
            &new_york,
            jiff::civil::date(2025, month, day).at(hour, minute, second, 0),
        )
        .map(|instant| instant.to_string())
    };
    // 2025-03-09: clocks jump from 02:00 to 03:00.
    assert_eq!(
        at_clock(3, 9, 1, 59, 59).as_deref(),
        Some("2025-03-09T06:59:59Z")
    );
    assert_eq!(at_clock(3, 9, 2, 0, 0), None);
    assert_eq!(at_clock(3, 9, 2, 59, 59), None);
    assert_eq!(
        at_clock(3, 9, 3, 0, 0).as_deref(),
        Some("2025-03-09T07:00:00Z")
    );
    // 2025-11-02: clocks go back from 02:00 to 01:00, so 01:00-01:59 repeat.
    assert_eq!(
        at_clock(11, 2, 0, 59, 59).as_deref(),
        Some("2025-11-02T04:59:59Z")
    );
    assert_eq!(at_clock(11, 2, 1, 0, 0), None);
    assert_eq!(at_clock(11, 2, 1, 59, 59), None);
    assert_eq!(
        at_clock(11, 2, 2, 0, 0).as_deref(),
        Some("2025-11-02T07:00:00Z")
    );
    // Midnight on either day is ordinary.
    assert_eq!(
        at_clock(3, 9, 0, 0, 0).as_deref(),
        Some("2025-03-09T05:00:00Z")
    );
    assert_eq!(
        at_clock(11, 2, 0, 0, 0).as_deref(),
        Some("2025-11-02T04:00:00Z")
    );
}

/// File times keep whole seconds, rounded down, and capture times keep the
/// milliseconds iCloud sends, so files saved before the move to jiff keep
/// the times they have.
#[test]
fn capture_and_file_times_keep_their_precision() {
    for (millis, text, file_seconds) in [
        (
            1_736_937_000_629.0,
            "2025-01-15T10:30:00.629Z",
            1_736_937_000,
        ),
        (1_736_937_000_000.0, "2025-01-15T10:30:00Z", 1_736_937_000),
        (-1.0, "1969-12-31T23:59:59.999Z", -1),
        (-86_400_001.0, "1969-12-30T23:59:59.999Z", -86_401),
    ] {
        let instant = from_unix_millis_f64(millis).unwrap();
        assert_eq!(instant.to_string(), text, "{millis}");
        assert_eq!(unix_seconds(instant), file_seconds, "{millis}");
        let system = std::time::SystemTime::from(instant);
        assert_eq!(from_system_time(system), Some(instant), "{millis}");
    }
}
