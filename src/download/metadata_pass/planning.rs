//! Embedded metadata write planning.

use crate::download::filter::MetadataPayload;
pub(crate) use crate::download::metadata::CaptureTimestampRepair;
use crate::state::types::embedded_absence;
use chrono::{DateTime, FixedOffset};

/// Which fields one output writes. The same type as the config's lists.
pub(crate) use crate::config::MetadataFields as MetadataFlags;

/// Standard-field policy; version 1 bundled provider fields and groupings.
pub(crate) const POLICY_REVISION: u8 = 4;

/// `stored`, a saved settings fingerprint, in the current encoding. Before
/// #1192, settings the nine pre-v0.30 switches could describe were saved as
/// `{revision}:{bits}:{repair}`, one bit per switch; that value reads as the
/// fingerprint of the lists those switches translate to. Any other value is
/// returned as it is. The metadata pass keeps a saved value that reads as its
/// current settings, because copy hashes were made from it.
pub(crate) fn current_fingerprint(stored: &str) -> String {
    let mut parts = stored.splitn(3, ':');
    let (Some(revision), Some(bits), Some(repair)) = (parts.next(), parts.next(), parts.next())
    else {
        return stored.to_owned();
    };
    let Some(bits) = Some(bits)
        .filter(|bits| !bits.is_empty() && bits.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|bits| bits.parse::<u16>().ok())
        .filter(|bits| *bits < 1 << 9)
    else {
        return stored.to_owned();
    };
    let on = |bit: u16| bits & (1 << bit) != 0;
    let config = crate::config::MetadataConfig::from_switches(crate::config::MetadataSwitches {
        set_exif_datetime: on(0),
        set_exif_rating: on(1),
        set_exif_gps: on(2),
        set_exif_description: on(3),
        embed_xmp: on(4),
        xmp_sidecar: on(5),
        include_albums: on(6),
        include_people: on(7),
        set_exif_orientation: on(8),
    });
    fingerprint_of(revision, config, repair)
}

/// The settings fingerprint: the policy revision, the fields each output
/// writes, and the capture-time repair mode.
pub(super) fn fingerprint_of(
    revision: impl std::fmt::Display,
    config: crate::config::MetadataConfig,
    repair: impl std::fmt::Display,
) -> String {
    format!(
        "{revision}:embed={}:sidecar={}:{repair}",
        config.embed.bits(),
        config.sidecar.bits()
    )
}

pub(super) fn gps_from_payload(
    payload: &MetadataPayload,
) -> Option<crate::download::metadata::GpsCoords> {
    match (payload.latitude, payload.longitude) {
        (Some(lat), Some(lng)) => Some(crate::download::metadata::GpsCoords {
            latitude: lat,
            longitude: lng,
            altitude: payload.altitude,
        }),
        _ => None,
    }
}

pub(super) fn offset_time_original(payload: &MetadataPayload) -> Option<String> {
    let offset = payload.timezone_offset.and_then(FixedOffset::east_opt)?;
    let seconds = offset.local_minus_utc();
    if seconds % 60 != 0 {
        return None;
    }
    let minutes = i64::from(seconds).abs() / 60;
    let sign = if seconds < 0 { '-' } else { '+' };
    Some(format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60))
}

/// Plan the embed-path write. Per-tag gates:
///
/// - datetime / GPS: only when the flag is on AND the file has no existing
///   value (probe gate preserves camera-supplied data). Explicit capture-time
///   repair may replace an existing datetime only with a usable matching offset.
/// - offset: only alongside a timestamp this pass writes, or one the probe
///   proves already renders the capture-local instant.
/// - rating / description: flag gate only - iCloud is the source of truth.
/// - Title and keywords: gated on `EMBED_XMP`; people additionally require
///   `INCLUDE_PEOPLE`. Payload construction gates album enrichment.
#[cfg(test)]
fn plan_metadata_write(
    flags: MetadataFlags,
    payload: &MetadataPayload,
    created_local: Option<&DateTime<FixedOffset>>,
    probe: &crate::download::metadata::ExifProbe,
) -> crate::download::metadata::MetadataWrite {
    plan_metadata_write_with_repair(
        flags,
        payload,
        created_local,
        CaptureTimestampRepair::Preserve,
        probe,
    )
}

pub(super) fn plan_metadata_write_with_repair(
    flags: MetadataFlags,
    payload: &MetadataPayload,
    created_local: Option<&DateTime<FixedOffset>>,
    capture_timestamp_repair: CaptureTimestampRepair,
    probe: &crate::download::metadata::ExifProbe,
) -> crate::download::metadata::MetadataWrite {
    let mut write = crate::download::metadata::MetadataWrite::default();
    write.prior_embedded.clone_from(&payload.prior_embedded);
    if flags.contains(MetadataFlags::LOCATION)
        && payload.observed_absent & embedded_absence::GPS != 0
    {
        write
            .clear_embedded
            .gps
            .clone_from(&payload.prior_embedded.gps);
        write
            .clear_embedded
            .native_gps
            .clone_from(&payload.prior_embedded.native_gps);
    }
    if flags.contains(MetadataFlags::RATING)
        && payload.observed_absent & embedded_absence::RATING != 0
    {
        write
            .clear_embedded
            .rating_percent
            .clone_from(&payload.prior_embedded.rating_percent);
        write
            .clear_embedded
            .rating
            .clone_from(&payload.prior_embedded.rating);
    }
    if flags.contains(MetadataFlags::DESCRIPTION)
        && payload.observed_absent & embedded_absence::DESCRIPTION != 0
    {
        write
            .clear_embedded
            .description
            .clone_from(&payload.prior_embedded.description);
        write
            .clear_embedded
            .native_description
            .clone_from(&payload.prior_embedded.native_description);
    }
    if flags.contains(MetadataFlags::TITLE)
        && payload.observed_absent & embedded_absence::TITLE != 0
    {
        write
            .clear_embedded
            .title
            .clone_from(&payload.prior_embedded.title);
    }
    if flags.intersects(MetadataFlags::KEYWORDS | MetadataFlags::ALBUMS)
        && payload.observed_absent & embedded_absence::KEYWORDS != 0
        && payload.keywords.is_empty()
    {
        write
            .clear_embedded
            .keywords
            .clone_from(&payload.prior_embedded.keywords);
    }
    if flags.contains(MetadataFlags::PEOPLE)
        && payload.observed_absent & embedded_absence::PEOPLE != 0
        && payload.people.is_empty()
    {
        write
            .clear_embedded
            .people
            .clone_from(&payload.prior_embedded.people);
    }
    if flags.contains(MetadataFlags::ORIENTATION) && probe.orientation_missing {
        write.orientation = payload.original_orientation;
    }

    // An undated photo gets no capture date: kei never writes a made-up one.
    if flags.contains(MetadataFlags::CAPTURE_DATE)
        && let Some(created_local) = created_local
    {
        let offset_time_original = offset_time_original(payload);
        // #1352: a repaired HEIC capture time is read back with little_exif,
        // so EXIF little_exif rejects is never repaired. Its capture time
        // stays and the other fields are still written. EXIF kei's own reader
        // cannot read still plans the repair, which then fails and stays due.
        let repair = matches!(
            capture_timestamp_repair,
            CaptureTimestampRepair::ReplaceWithCaptureLocal
        ) && probe.heif_exif_rejected_by_little_exif().is_none();
        write.require_native_heif_capture_time = repair && offset_time_original.is_some();
        let replace_existing = repair
            && offset_time_original
                .as_deref()
                .is_some_and(|expected_offset| {
                    probe.datetime_original.is_some()
                        && (!probe.denotes_capture_time(created_local)
                            || probe.offset_time_original.as_deref() != Some(expected_offset))
                });
        if probe.datetime_original.is_none() || replace_existing {
            write.datetime = Some(created_local.format("%Y:%m:%d %H:%M:%S").to_string());
            let millis = created_local.timestamp_subsec_millis();
            write.datetime_subseconds = (millis != 0).then(|| format!("{millis:03}"));
            write.clear_datetime_offsets = probe.has_any_datetime_offset();
        }
        // An offset describes one specific timestamp. Attach it only to a
        // timestamp this pass writes, or to one already proven to render the
        // capture-local instant.
        if write.datetime.is_some()
            || (probe.offset_time_original.is_none() && probe.denotes_capture_time(created_local))
        {
            write.offset_time_original = offset_time_original;
        }
    }
    if flags.contains(MetadataFlags::RATING) {
        write.rating = payload.rating;
    }
    if flags.contains(MetadataFlags::LOCATION) && !probe.has_gps {
        write.gps = gps_from_payload(payload);
    }
    if flags.contains(MetadataFlags::DESCRIPTION)
        && payload.observed_absent & embedded_absence::DESCRIPTION == 0
    {
        write.description = payload
            .description
            .as_ref()
            .filter(|value| !value.is_empty())
            .or_else(|| payload.title.as_ref().filter(|value| !value.is_empty()))
            .cloned();
    }
    #[cfg(feature = "xmp")]
    {
        if flags.contains(MetadataFlags::TITLE)
            && payload.observed_absent & embedded_absence::TITLE == 0
        {
            write.title = payload
                .title
                .as_ref()
                .filter(|value| !value.is_empty())
                .cloned();
        }
        // The payload holds only the keywords this output lists: the photo's
        // own, album names, or both.
        if flags.intersects(MetadataFlags::KEYWORDS | MetadataFlags::ALBUMS) {
            write.keywords.clone_from(&payload.keywords);
        }
        if flags.contains(MetadataFlags::PEOPLE) {
            write.people.clone_from(&payload.people);
        }
    }

    write
}

#[cfg(test)]
mod tests;
