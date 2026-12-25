use super::{
    CaptureTimestampRepair, MetadataFlags, plan_metadata_write, plan_metadata_write_with_repair,
};
use crate::dates::{LocalTime, Offset};
use crate::download::filter::MetadataPayload;
use jiff::SignedDuration;

/// 2024-06-15 10:00:00 at +11:00.
fn now_local() -> LocalTime {
    LocalTime::new(
        "2024-06-14T23:00:00Z".parse().unwrap(),
        Offset::from_seconds(39_600).unwrap(),
    )
}

fn plus_millis(time: LocalTime, millis: i64) -> LocalTime {
    time.checked_add(SignedDuration::from_millis(millis))
        .unwrap()
}

#[test]
fn plan_metadata_write_respects_probe_skip_for_datetime_and_gps() {
    let payload = MetadataPayload {
        timezone_offset: Some(39_600),
        latitude: Some(37.7),
        longitude: Some(-122.4),
        ..MetadataPayload::default()
    };
    let flags = MetadataFlags::CAPTURE_DATE | MetadataFlags::LOCATION;
    let created_local = now_local();
    let capture_local = created_local.exif_date_time();

    let matching_clock = crate::download::metadata::ExifProbe {
        datetime_original: Some(capture_local),
        offset_time_original: None,
        has_other_datetime_offset: false,
        has_gps: true,
        ..crate::download::metadata::ExifProbe::default()
    };
    let write = plan_metadata_write(flags, &payload, Some(&created_local), &matching_clock);
    assert!(
        write.datetime.is_none(),
        "must skip datetime when file already has one"
    );
    assert_eq!(
        write.offset_time_original.as_deref(),
        Some("+11:00"),
        "an offset may join a timestamp already rendering capture-local time"
    );
    assert!(
        write.gps.is_none(),
        "must skip gps when file already has one"
    );

    let existing_offset = crate::download::metadata::ExifProbe {
        offset_time_original: Some("+10:00".into()),
        ..matching_clock
    };
    let write = plan_metadata_write(flags, &payload, Some(&created_local), &existing_offset);
    assert!(write.datetime.is_none());
    assert!(write.offset_time_original.is_none());
    assert!(write.gps.is_none());
}

#[test]
fn plan_metadata_write_replaces_offsets_orphaned_from_datetime_original() {
    let payload = MetadataPayload {
        timezone_offset: Some(39_600),
        ..MetadataPayload::default()
    };
    let flags = MetadataFlags::CAPTURE_DATE;
    let created_local = now_local();

    for probe in [
        crate::download::metadata::ExifProbe {
            offset_time_original: Some("+10:00".into()),
            ..crate::download::metadata::ExifProbe::default()
        },
        crate::download::metadata::ExifProbe {
            has_other_datetime_offset: true,
            ..crate::download::metadata::ExifProbe::default()
        },
    ] {
        let write = plan_metadata_write(flags, &payload, Some(&created_local), &probe);
        assert!(write.datetime.is_some());
        assert!(write.clear_datetime_offsets);
        assert_eq!(write.offset_time_original.as_deref(), Some("+11:00"));
    }

    let write = plan_metadata_write(
        flags,
        &MetadataPayload::default(),
        Some(&created_local),
        &crate::download::metadata::ExifProbe {
            offset_time_original: Some("+10:00".into()),
            ..crate::download::metadata::ExifProbe::default()
        },
    );
    assert!(write.datetime.is_some());
    assert!(write.clear_datetime_offsets);
    assert!(write.offset_time_original.is_none());
}

/// A file written before capture-local resolution holds a wall clock in the
/// backup host's timezone. Apple's offset does not describe that clock, so
/// pairing the two would publish an instant the asset never had.
#[test]
fn plan_metadata_write_withholds_offset_from_an_unverified_timestamp() {
    let payload = MetadataPayload {
        timezone_offset: Some(39_600),
        ..MetadataPayload::default()
    };
    let flags = MetadataFlags::CAPTURE_DATE;
    let created_local = plus_millis(now_local(), 629);
    let host_local = created_local
        .checked_add(SignedDuration::from_hours(-11))
        .unwrap()
        .exif_date_time();

    for existing in [
        host_local,
        "not a timestamp".to_string(),
        String::new(),
        "2024-06-15".to_string(),
        "2024-06-15T10:00:00.628+11:00".to_string(),
        "2024-06-15T10:00:00.628".to_string(),
        "2024-06-15T10:00:01+11:00".to_string(),
        // Capture-local wall clock, but claiming a different zone.
        "2024-06-15T10:00:00.629+10:00".to_string(),
        created_local.render("%Y-%m-%dT%H:%M:%S+05:00").unwrap(),
        // Shortened forms that do not hold the seconds.
        "2024-06-15T10:00+11:00".to_string(),
        "2024-06-15T10".to_string(),
        "20240615T100000+1100".to_string(),
    ] {
        let probe = crate::download::metadata::ExifProbe {
            datetime_original: Some(existing.clone()),
            #[cfg(feature = "xmp")]
            native_heif_capture_time: crate::download::metadata::HeifNativeCaptureTime::Present {
                datetime_original: Some(existing.clone()),
                subseconds_original: Some("629".into()),
                offset_time_original: Some("+11:00".into()),
            },
            ..crate::download::metadata::ExifProbe::default()
        };
        let write = plan_metadata_write(flags, &payload, Some(&created_local), &probe);
        assert!(write.datetime.is_none());
        assert!(
            write.offset_time_original.is_none(),
            "offset must not join the unverified timestamp {existing:?}"
        );
        #[cfg(feature = "xmp")]
        assert_eq!(
            probe.native_heif_capture_time_repair_required(&created_local, "+11:00"),
            Ok(Some(true)),
            "{existing}"
        );
    }
}

#[test]
fn capture_timestamp_repair_requires_an_offset_and_replaces_the_pair() {
    let created_local = plus_millis(now_local(), 629);
    let probe = crate::download::metadata::ExifProbe {
        datetime_original: Some("2024:06:14 23:00:00".into()),
        offset_time_original: Some("+05:00".into()),
        has_other_datetime_offset: true,
        has_gps: false,
        ..crate::download::metadata::ExifProbe::default()
    };
    let write = plan_metadata_write_with_repair(
        MetadataFlags::CAPTURE_DATE,
        &MetadataPayload {
            timezone_offset: Some(39_600),
            ..MetadataPayload::default()
        },
        Some(&created_local),
        CaptureTimestampRepair::ReplaceWithCaptureLocal,
        &probe,
    );
    assert_eq!(write.datetime.as_deref(), Some("2024:06:15 10:00:00"));
    assert_eq!(write.datetime_subseconds.as_deref(), Some("629"));
    assert_eq!(write.offset_time_original.as_deref(), Some("+11:00"));
    assert!(write.clear_datetime_offsets);

    let correct_probe = crate::download::metadata::ExifProbe {
        datetime_original: write.datetime.clone(),
        offset_time_original: write.offset_time_original.clone(),
        has_other_datetime_offset: false,
        has_gps: false,
        ..crate::download::metadata::ExifProbe::default()
    };
    let already_repaired = plan_metadata_write_with_repair(
        MetadataFlags::CAPTURE_DATE,
        &MetadataPayload {
            timezone_offset: Some(39_600),
            ..MetadataPayload::default()
        },
        Some(&created_local),
        CaptureTimestampRepair::ReplaceWithCaptureLocal,
        &correct_probe,
    );
    assert!(already_repaired.is_empty());

    let write_without_offset = plan_metadata_write_with_repair(
        MetadataFlags::CAPTURE_DATE,
        &MetadataPayload::default(),
        Some(&created_local),
        CaptureTimestampRepair::ReplaceWithCaptureLocal,
        &probe,
    );
    assert!(write_without_offset.datetime.is_none());
    assert!(write_without_offset.offset_time_original.is_none());
    assert!(!write_without_offset.clear_datetime_offsets);
}

/// XMP stores capture times as ISO 8601, and kei's own writer appends the
/// offset. Such a timestamp is already capture-local, so it still accepts
/// the offset tag.
#[test]
fn plan_metadata_write_accepts_iso_timestamps_from_the_xmp_probe() {
    let payload = MetadataPayload {
        timezone_offset: Some(39_600),
        ..MetadataPayload::default()
    };
    let created_local = plus_millis(now_local(), 629);

    for existing in [
        created_local.render("%Y-%m-%dT%H:%M:%S").unwrap(),
        created_local.render("%Y-%m-%dT%H:%M:%S+11:00").unwrap(),
        "2024-06-15T10:00:00.629+11:00".to_string(),
        "2024-06-15T10:00:00.000+11:00".to_string(),
        "2024-06-15T10:00:00.629".to_string(),
        "2024-06-15T10:00:00.000".to_string(),
        format!("  {}\0", created_local.exif_date_time()),
    ] {
        let probe = crate::download::metadata::ExifProbe {
            datetime_original: Some(existing.clone()),
            #[cfg(feature = "xmp")]
            native_heif_capture_time: crate::download::metadata::HeifNativeCaptureTime::Present {
                datetime_original: Some(existing.clone()),
                subseconds_original: Some("629".into()),
                offset_time_original: Some("+11:00".into()),
            },
            ..crate::download::metadata::ExifProbe::default()
        };
        let write = plan_metadata_write(
            MetadataFlags::CAPTURE_DATE,
            &payload,
            Some(&created_local),
            &probe,
        );
        assert!(write.datetime.is_none());
        assert_eq!(
            write.offset_time_original.as_deref(),
            Some("+11:00"),
            "capture-local timestamp {existing:?} must accept its offset"
        );
        #[cfg(feature = "xmp")]
        assert_eq!(
            probe.native_heif_capture_time_repair_required(&created_local, "+11:00"),
            Ok(Some(false)),
            "{existing}"
        );
        #[cfg(feature = "xmp")]
        if existing == "2024-06-15T10:00:00.629+11:00" {
            assert_eq!(
                probe.native_heif_capture_time_repair_required(&created_local, "+10:00"),
                Ok(Some(true)),
                "the native offset must still match"
            );
        }
    }
}

#[cfg(feature = "xmp")]
#[test]
fn plan_metadata_write_skips_datetime_for_heif_native_exif() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/sample.heic");
    let probe = crate::download::metadata::probe_exif(&path).expect("sample HEIC probe");
    let write = plan_metadata_write(
        MetadataFlags::CAPTURE_DATE,
        &MetadataPayload::default(),
        Some(&now_local()),
        &probe,
    );

    assert!(
        write.datetime.is_none(),
        "native HEIF DateTimeOriginal must suppress the derived datetime write"
    );
}

#[test]
fn an_undated_photo_gets_no_capture_date_even_with_repair() {
    let payload = MetadataPayload {
        timezone_offset: Some(39_600),
        rating: Some(5),
        ..MetadataPayload::default()
    };
    let flags = MetadataFlags::CAPTURE_DATE | MetadataFlags::RATING;
    let empty = crate::download::metadata::ExifProbe::default();
    for repair in [
        CaptureTimestampRepair::Preserve,
        CaptureTimestampRepair::ReplaceWithCaptureLocal,
    ] {
        let write = plan_metadata_write_with_repair(flags, &payload, None, repair, &empty);
        assert!(write.datetime.is_none(), "{repair:?}");
        assert!(write.datetime_subseconds.is_none(), "{repair:?}");
        assert!(write.offset_time_original.is_none(), "{repair:?}");
        assert!(!write.require_native_heif_capture_time, "{repair:?}");
        assert!(!write.clear_datetime_offsets, "{repair:?}");
        assert_eq!(write.rating, Some(5), "other fields are still written");
    }
}

/// #1352: a HEIC whose EXIF little_exif rejects gets a capture repair only
/// when kei's own reader finds a capture time and time zone to replace.
/// Otherwise the other fields are still written. EXIF kei's own reader cannot
/// read still plans the repair, which the visit then reports as failed.
#[cfg(feature = "xmp")]
#[test]
fn heif_exif_little_exif_rejects_is_repaired_when_it_has_a_time_and_zone() {
    use crate::download::metadata::{HeifNativeCaptureTime, RejectedHeifExif};
    let payload = MetadataPayload {
        timezone_offset: Some(39_600),
        rating: Some(5),
        ..MetadataPayload::default()
    };
    let flags = MetadataFlags::CAPTURE_DATE | MetadataFlags::RATING;
    // What the probe reports for HEIC EXIF it cannot fully read.
    let probe = |native_heif_capture_time| crate::download::metadata::ExifProbe {
        datetime_original: Some("unreadable HEIF Exif item".into()),
        has_gps: true,
        native_heif_capture_time,
        ..Default::default()
    };
    let plan = |probe| {
        plan_metadata_write_with_repair(
            flags,
            &payload,
            Some(&now_local()),
            CaptureTimestampRepair::ReplaceWithCaptureLocal,
            &probe,
        )
    };

    let rejected = |zone: Option<&str>| crate::download::metadata::ExifProbe {
        heif_exif_rejected: Some(RejectedHeifExif {
            has_capture_date: true,
            has_location: false,
        }),
        ..probe(HeifNativeCaptureTime::Present {
            datetime_original: Some("2019:05:04 03:02:01".into()),
            subseconds_original: None,
            offset_time_original: zone.map(Into::into),
        })
    };
    let write = plan(rejected(Some("+03:00")));
    assert!(write.require_native_heif_capture_time);
    assert!(write.datetime.is_some());
    assert_eq!(write.rating, Some(5));

    // The EXIF has no room for the milliseconds iCloud gives.
    let millis = crate::dates::LocalTime::new(
        "2019-05-04T10:02:01.250+11:00".parse().unwrap(),
        crate::dates::capture_offset(39_600).unwrap(),
    );
    let write = plan_metadata_write_with_repair(
        flags,
        &payload,
        Some(&millis),
        CaptureTimestampRepair::ReplaceWithCaptureLocal,
        &rejected(Some("+03:00")),
    );
    assert!(!write.require_native_heif_capture_time);
    assert!(write.datetime.is_none());
    assert_eq!(write.rating, Some(5), "other fields are still written");

    let write = plan(rejected(None));
    assert!(!write.require_native_heif_capture_time);
    assert!(write.datetime.is_none());
    assert!(write.datetime_subseconds.is_none());
    assert!(write.offset_time_original.is_none());
    assert!(!write.clear_datetime_offsets);
    assert_eq!(write.rating, Some(5), "other fields are still written");

    let write = plan(probe(HeifNativeCaptureTime::Unreadable));
    assert!(write.require_native_heif_capture_time);
    assert!(write.datetime.is_some());
}

/// #1192: a fingerprint saved with the pre-v0.30 switch bits reads as the
/// fingerprint of the lists those switches translate to, so a saved one can
/// stay without re-checking any copy. The bits value is what the old encoder
/// saved for these switches.
#[test]
fn a_v1_fingerprint_reads_as_the_lists_it_translates_to() {
    let config = crate::config::MetadataConfig::from_switches(crate::config::MetadataSwitches {
        set_exif_datetime: true,
        set_exif_rating: true,
        embed_xmp: true,
        xmp_sidecar: true,
        include_albums: true,
        ..crate::config::MetadataSwitches::default()
    });
    let settings = |repair| {
        crate::download::metadata_pass::Settings::from_config(&config, repair, ".kei-part")
            .unwrap()
            .fingerprint()
    };
    // DATETIME | RATING | EMBED_XMP | XMP_SIDECAR | INCLUDE_ALBUMS.
    assert_eq!(
        super::current_fingerprint("4:115:Preserve"),
        settings(CaptureTimestampRepair::Preserve)
    );
    assert_eq!(
        super::current_fingerprint("4:115:ReplaceWithCaptureLocal"),
        settings(CaptureTimestampRepair::ReplaceWithCaptureLocal)
    );
    // Each switch bit changes the output. Albums and people only show with
    // an XMP output, so every bit is read beside the sidecar switch (bit 5).
    let decoded: std::collections::HashSet<_> = (0..9)
        .map(|bit| super::current_fingerprint(&format!("4:{}:Preserve", (1 << bit) | (1 << 5))))
        .collect();
    assert_eq!(decoded.len(), 9);
    // Values in the current encoding, and anything else, are left alone.
    for stored in [
        settings(CaptureTimestampRepair::Preserve).as_str(),
        "4:512:Preserve",
        "4:+3:Preserve",
        "4::Preserve",
        "4:3",
        "",
    ] {
        assert_eq!(super::current_fingerprint(stored), stored);
    }
}
