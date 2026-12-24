//! EXIF and XMP evidence used by metadata write policy.

#[cfg(feature = "xmp")]
use super::formats::is_heif_file;
#[cfg(not(feature = "xmp"))]
use super::formats::native_file_type;
#[cfg(feature = "xmp")]
use super::xmp_fields::{EXIF_EX_XMP_NS, ensure_initialized};
use crate::dates::{LocalTime, Offset};
#[cfg(feature = "xmp")]
use crate::download::heif;
#[cfg(feature = "xmp")]
use anyhow::Context;
use anyhow::Result;
use jiff::civil::DateTime as WallClock;
use little_exif::exif_tag::ExifTag;
use little_exif::filetype::FileExtension;
use little_exif::metadata::Metadata;
use std::path::Path;
#[cfg(feature = "xmp")]
use xmp_toolkit::{OpenFileOptions, XmpFile, XmpMeta, xmp_ns};

/// Snapshot of existing metadata fields that gate write decisions. HEIF
/// probes merge XMP with the standalone Exif item. Other formats use XMP
/// Toolkit in default builds or native EXIF without the `xmp` feature.
#[derive(Debug, Clone, Default)]
pub(in crate::download) enum HeifNativeCaptureTime {
    #[default]
    NotApplicable,
    #[cfg(feature = "xmp")]
    Missing,
    #[cfg(feature = "xmp")]
    Present {
        datetime_original: Option<String>,
        subseconds_original: Option<String>,
        offset_time_original: Option<String>,
    },
    /// kei's own reader could not read the EXIF metadata.
    #[cfg(feature = "xmp")]
    Unreadable,
    /// kei's own reader found the capture time, but little_exif rejects the
    /// EXIF block, for example for a tag stored with the wrong type (#1352).
    #[cfg(feature = "xmp")]
    LittleExifRejected(RejectedHeifExif),
}

/// What a HEIF file whose EXIF little_exif rejects already holds, as far as
/// kei can read it: the capture time from kei's own EXIF reader or the XMP,
/// and the location from the XMP. The probe reports both as present to
/// keep kei from adding them; this keeps what it actually found, so the
/// metadata pass can say what it leaves out (#1352).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::download) struct RejectedHeifExif {
    pub(in crate::download) has_capture_date: bool,
    pub(in crate::download) has_location: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ExifProbe {
    /// True only after a readable JPEG/TIFF probe proves no native or XMP orientation.
    pub(crate) orientation_missing: bool,
    pub(crate) datetime_original: Option<String>,
    pub(crate) offset_time_original: Option<String>,
    pub(crate) has_other_datetime_offset: bool,
    pub(crate) has_gps: bool,
    pub(in crate::download) native_heif_capture_time: HeifNativeCaptureTime,
}

impl ExifProbe {
    pub(crate) fn has_any_datetime_offset(&self) -> bool {
        self.offset_time_original.is_some() || self.has_other_datetime_offset
    }

    /// True when the capture timestamp already in the file renders
    /// `created_local`, and carries no zone that contradicts it.
    ///
    /// A resolved offset may only join a timestamp that satisfies this. A file
    /// written before capture-local resolution holds a wall clock in the
    /// backup host's timezone, so pairing Apple's offset with it would assert
    /// an instant the asset never had.
    pub(crate) fn denotes_capture_time(&self, created_local: &LocalTime) -> bool {
        let Some(existing) = self.datetime_original.as_deref() else {
            return false;
        };
        capture_timestamp_matches(existing, created_local)
    }

    /// Set when kei's own reader read this HEIF file's EXIF but little_exif
    /// rejects it, so a capture time kei wrote into it could not be read
    /// back to check it. JPEG, TIFF and PNG files have
    /// `native_exif_unreadable` instead.
    pub(in crate::download) fn heif_exif_rejected_by_little_exif(
        &self,
    ) -> Option<RejectedHeifExif> {
        #[cfg(feature = "xmp")]
        {
            match self.native_heif_capture_time {
                HeifNativeCaptureTime::LittleExifRejected(found) => Some(found),
                _ => None,
            }
        }
        #[cfg(not(feature = "xmp"))]
        {
            None
        }
    }

    pub(crate) fn native_heif_capture_time_repair_required(
        &self,
        created_local: &LocalTime,
        expected_offset: &str,
    ) -> std::result::Result<Option<bool>, &'static str> {
        #[cfg(not(feature = "xmp"))]
        let _ = (created_local, expected_offset);
        match &self.native_heif_capture_time {
            HeifNativeCaptureTime::NotApplicable => Ok(None),
            #[cfg(feature = "xmp")]
            HeifNativeCaptureTime::Missing => Err("the file has no EXIF metadata"),
            #[cfg(feature = "xmp")]
            HeifNativeCaptureTime::Unreadable | HeifNativeCaptureTime::LittleExifRejected(_) => {
                Err("its EXIF metadata is unreadable")
            }
            #[cfg(feature = "xmp")]
            HeifNativeCaptureTime::Present {
                datetime_original: None,
                ..
            } => Err("its EXIF metadata has no capture time"),
            #[cfg(feature = "xmp")]
            HeifNativeCaptureTime::Present {
                offset_time_original: None,
                ..
            } => Err("its EXIF metadata has no time zone for the capture time"),
            #[cfg(feature = "xmp")]
            HeifNativeCaptureTime::Present {
                datetime_original: Some(datetime),
                subseconds_original,
                offset_time_original: Some(offset),
            } => {
                let denotes_capture_time = capture_timestamp_matches(datetime, created_local);
                let expected_subseconds = (created_local.subsec_millis() != 0)
                    .then(|| format!("{:03}", created_local.subsec_millis()));
                Ok(Some(
                    !denotes_capture_time
                        || offset != expected_offset
                        || subseconds_original != &expected_subseconds,
                ))
            }
        }
    }
}

/// Prove an orientation omission without treating failed/unsupported reads as absence.
pub(in crate::download) fn original_orientation_missing(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut source = std::fs::File::open(path)?;
    let mut head = [0; 12];
    let count = source.read(&mut head)?;
    let head = head.get(..count).unwrap_or_default();
    // Only JPEG and TIFF are read in full.
    if native_orientation_type(head).is_none() {
        return Ok(false);
    }
    let mut bytes = head.to_vec();
    source.read_to_end(&mut bytes)?;
    orientation_missing_in(&bytes, path)
}

fn native_orientation_type(head: &[u8]) -> Option<FileExtension> {
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(FileExtension::JPEG)
    } else if head.starts_with(b"II*\0") || head.starts_with(b"MM\0*") {
        Some(FileExtension::TIFF)
    } else {
        None
    }
}

/// [`original_orientation_missing`] for `bytes` already read from `path`.
/// Native-only builds read nothing more; XMP builds read the XMP packet from
/// `path`.
#[allow(
    clippy::ptr_arg,
    reason = "little_exif reads a &Vec<u8>; taking a slice would copy the whole file"
)]
pub(in crate::download) fn orientation_missing_in(bytes: &Vec<u8>, path: &Path) -> Result<bool> {
    const ORIENTATION_TAG: u16 = 0x0112;
    const XMP_TAG: u16 = 0x02bc;
    let Some(file_type) = native_orientation_type(bytes) else {
        return Ok(false);
    };
    let metadata = match super::exif_bounds::decode_native(bytes, file_type) {
        Ok(metadata) => metadata,
        Err(error)
            if file_type == FileExtension::JPEG && super::is_missing_native_metadata(&error) =>
        {
            Metadata::new()
        }
        Err(_) => return Ok(false),
    };
    if (&metadata)
        .into_iter()
        .any(|tag| tag.as_u16() == ORIENTATION_TAG)
    {
        return Ok(false);
    }
    let has_xmp = (&metadata).into_iter().any(|tag| tag.as_u16() == XMP_TAG)
        || [
            b"http://ns.adobe.com/xap/1.0/".as_slice(),
            b"http://ns.adobe.com/xmp/extension/".as_slice(),
        ]
        .iter()
        .any(|marker| bytes.windows(marker.len()).any(|window| window == *marker));
    if !has_xmp {
        return Ok(true);
    }
    #[cfg(feature = "xmp")]
    {
        ensure_initialized();
        let mut file = XmpFile::new()?;
        file.open_file(path, OpenFileOptions::default().for_read())?;
        Ok(file
            .xmp()
            .is_some_and(|meta| !meta.contains_property(xmp_ns::TIFF, "Orientation")))
    }
    #[cfg(not(feature = "xmp"))]
    {
        // Native-only builds cannot prove the contents of an XMP packet.
        let _ = path;
        Ok(false)
    }
}

fn capture_timestamp_matches(value: &str, expected: &LocalTime) -> bool {
    let parsed = parse_capture_timestamp(value);
    let expected_clock = expected.civil();
    let verified = parsed.is_some_and(|(wall_clock, zone)| {
        // Native writers may omit subseconds. Never forgive an incorrect nonzero fraction.
        (wall_clock == expected_clock
            || Some(wall_clock) == expected_clock.with().subsec_nanosecond(0).build().ok())
            && zone.is_none_or(|zone| zone == expected.offset())
    });
    crate::support::observe(
        "support_metadata_v1",
        serde_json::json!({
            "operation": "probe", "source_fractional": expected.subsec_nanos() != 0,
            "written_fractional": parsed.map(|(clock, _)| clock.subsec_nanosecond() != 0), "verified": verified,
        }),
    );
    verified
}

/// Split a capture timestamp into its wall clock and the zone it names, if
/// any. XMP holds ISO 8601 and the native EXIF block holds
/// `YYYY:MM:DD HH:MM:SS`, so both forms reach the probe, and either may arrive
/// padded with whitespace or trailing NULs.
fn parse_capture_timestamp(value: &str) -> Option<(WallClock, Option<Offset>)> {
    let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    // jiff reads a leap second as second 59, which could match a capture time
    // the file never held. kei never writes second 60, so it never matches.
    if value.get(17..19) == Some("60") {
        return None;
    }
    // jiff also reads shortened forms, such as a time without seconds
    // (`2024-06-15T10:00`) or the basic form (`20240615T100000`). A value
    // like that does not hold the full capture time, so only the extended
    // form with seconds can match, as before the move to jiff.
    let at = |index: usize| value.as_bytes().get(index).copied();
    let extended = value.len() >= 19
        && at(4) == Some(b'-')
        && at(7) == Some(b'-')
        && matches!(at(10), Some(b'T' | b't' | b' '))
        && at(13) == Some(b':')
        && at(16) == Some(b':');
    if extended
        && let Ok(pieces) = jiff::fmt::temporal::Pieces::parse(value)
        && let Some(time) = pieces.time()
    {
        let zone = match pieces.offset() {
            None => None,
            Some(jiff::fmt::temporal::PiecesOffset::Zulu) => Some(Offset::UTC),
            Some(jiff::fmt::temporal::PiecesOffset::Numeric(numeric)) => Some(numeric.offset()),
            // A kind of offset kei does not know cannot prove the capture zone.
            Some(_) => return None,
        };
        return Some((pieces.date().to_datetime(time), zone));
    }
    WallClock::strptime("%Y:%m:%d %H:%M:%S%.f", value)
        .ok()
        .map(|wall_clock| (wall_clock, None))
}

/// Read the existing XMP / EXIF state of a media file.
///
/// Dispatch is content-based, mirroring [`apply_metadata`]: the first 12 bytes
/// are inspected for an ISO-BMFF `ftyp` box with a HEIF-family brand. HEIF
/// inputs get parsed through their XMP and Exif items because XMP Toolkit
/// ships no HEIF handler. Non-HEIF inputs go through the XMP Toolkit smart
/// handler so JPEG/PNG/TIFF/MP4/MOV reconciled EXIF/IPTC is visible. An
/// unreadable HEIF Exif item is treated as existing metadata so a derived
/// datetime or GPS value cannot compete with data kei could not inspect.
pub(crate) fn probe_exif(path: &Path) -> Result<ExifProbe> {
    #[cfg(feature = "xmp")]
    {
        probe_exif_xmp(path)
    }
    #[cfg(not(feature = "xmp"))]
    {
        Ok(probe_exif_native(path))
    }
}

#[cfg(feature = "xmp")]
fn probe_exif_xmp(path: &Path) -> Result<ExifProbe> {
    ensure_initialized();
    if is_heif_file(path) {
        probe_exif_heif(path)
    } else {
        probe_exif_xmp_toolkit(path)
    }
}

#[cfg(feature = "xmp")]
fn probe_exif_xmp_toolkit(path: &Path) -> Result<ExifProbe> {
    let mut file = XmpFile::new().context("Could not create XMP handle")?;
    Ok(read_xmp_packet_with(&mut file, path)
        .map(|meta| probe_from_meta(&meta))
        .unwrap_or_default())
}

/// A file's XMP packet as the probe reads it, without reconciling native
/// metadata into it; `None` when the file has none or cannot be read.
#[cfg(all(feature = "xmp", feature = "__fuzz_internals"))]
pub(super) fn read_xmp_packet(path: &Path) -> Option<XmpMeta> {
    read_xmp_packet_with(&mut XmpFile::new().ok()?, path)
}

#[cfg(feature = "xmp")]
pub(super) fn read_xmp_packet_with(file: &mut XmpFile, path: &Path) -> Option<XmpMeta> {
    file.open_file(path, OpenFileOptions::default().for_read().only_xmp())
        .ok()?;
    file.xmp()
}

#[cfg(feature = "xmp")]
fn probe_exif_heif(path: &Path) -> Result<ExifProbe> {
    let _admission = super::prepared::admit_heif_metadata();
    let mut source = std::fs::File::open(path)?;
    let len = source.metadata()?.len();
    let layout = heif::FileLayout::read(&mut source, len)?;
    let mut probe = match layout.xmp(&mut source)? {
        Some(xmp_bytes) => match std::str::from_utf8(&xmp_bytes) {
            Ok(text) => match text.parse::<XmpMeta>() {
                Ok(meta) => probe_from_meta(&meta),
                Err(error) => {
                    tracing::warn!(target: "kei::download::metadata", path = %path.display(), %error, "This HEIC file's XMP metadata is damaged; kei cannot read it or write metadata into this file");
                    ExifProbe::default()
                }
            },
            Err(_) => {
                tracing::warn!(target: "kei::download::metadata", path = %path.display(), "This HEIC file's XMP metadata is damaged (not UTF-8); kei cannot read it or write metadata into this file");
                ExifProbe::default()
            }
        },
        None => ExifProbe::default(),
    };
    match layout.capture_time(&mut source) {
        Ok(Some(capture_time)) => {
            probe.native_heif_capture_time = HeifNativeCaptureTime::Present {
                datetime_original: capture_time.datetime_original,
                subseconds_original: capture_time.subseconds_original,
                offset_time_original: capture_time.offset_time_original,
            };
        }
        Ok(None) => probe.native_heif_capture_time = HeifNativeCaptureTime::Missing,
        Err(error @ heif::HeifError::MetadataLimit { .. }) => return Err(error.into()),
        Err(error) => {
            tracing::warn!(target: "kei::download::metadata", path = %path.display(), %error, "Could not read the EXIF metadata in this HEIC file; kei does not add a capture date or location to it");
            mark_heif_exif_unreadable(&mut probe, HeifNativeCaptureTime::Unreadable);
            return Ok(probe);
        }
    }
    match layout.tiff(&mut source) {
        Ok(Some(tiff)) => match super::exif_bounds::decode_native(&tiff, FileExtension::TIFF) {
            Ok(metadata) => {
                let exif_probe = probe_from_native_metadata(&metadata);
                merge_probe(&mut probe, exif_probe);
            }
            Err(error) => {
                // The metadata pass says at INFO what this leaves out, and only
                // when the photo's settings would have written it (#1352).
                tracing::debug!(target: "kei::download::metadata", path = %path.display(), error = %super::LittleExifReason(&error), "little_exif rejects this HEIC file's EXIF block; treating it as unreadable");
                // kei's own reader got this far, so it read the capture time.
                // So far `probe` holds only what the XMP and that reader found.
                let found = RejectedHeifExif {
                    has_capture_date: probe.datetime_original.is_some()
                        || matches!(
                            probe.native_heif_capture_time,
                            HeifNativeCaptureTime::Present {
                                datetime_original: Some(_),
                                ..
                            }
                        ),
                    has_location: probe.has_gps,
                };
                mark_heif_exif_unreadable(
                    &mut probe,
                    HeifNativeCaptureTime::LittleExifRejected(found),
                );
            }
        },
        Ok(None) => {}
        Err(error @ heif::HeifError::MetadataLimit { .. }) => return Err(error.into()),
        Err(error) => {
            tracing::warn!(target: "kei::download::metadata", path = %path.display(), %error, "Could not read the EXIF metadata in this HEIC file; kei does not add a capture date or location to it");
            mark_heif_exif_unreadable(&mut probe, HeifNativeCaptureTime::Unreadable);
        }
    }
    Ok(probe)
}

#[cfg(feature = "xmp")]
pub(super) fn probe_from_meta(meta: &XmpMeta) -> ExifProbe {
    let datetime_original = meta
        .property(xmp_ns::EXIF, "DateTimeOriginal")
        .map(|v| v.value);
    let offset_time_original = meta
        .property(EXIF_EX_XMP_NS, "OffsetTimeOriginal")
        .map(|v| v.value);
    let has_other_datetime_offset = ["OffsetTimeDigitized", "OffsetTime"]
        .iter()
        .any(|path| meta.contains_property(EXIF_EX_XMP_NS, path));
    let has_gps = meta.contains_property(xmp_ns::EXIF, "GPSLatitude")
        || meta.contains_property(xmp_ns::EXIF, "GPSLongitude");
    ExifProbe {
        datetime_original,
        offset_time_original,
        has_other_datetime_offset,
        has_gps,
        ..ExifProbe::default()
    }
}

#[cfg(feature = "xmp")]
fn merge_probe(target: &mut ExifProbe, source: ExifProbe) {
    if target.datetime_original.is_none() {
        target.datetime_original = source.datetime_original;
    }
    if target.offset_time_original.is_none() {
        target.offset_time_original = source.offset_time_original;
    }
    target.has_other_datetime_offset |= source.has_other_datetime_offset;
    target.has_gps |= source.has_gps;
}

#[cfg(feature = "xmp")]
fn mark_heif_exif_unreadable(probe: &mut ExifProbe, state: HeifNativeCaptureTime) {
    probe.native_heif_capture_time = state;
    probe
        .datetime_original
        .get_or_insert_with(|| "unreadable HEIF Exif item".to_string());
    probe.has_gps = true;
}

pub(super) fn probe_from_native_metadata(meta: &Metadata) -> ExifProbe {
    let mut datetime_original = meta
        .get_tag(&ExifTag::DateTimeOriginal(String::new()))
        .next()
        .and_then(|tag| match tag {
            ExifTag::DateTimeOriginal(value) => Some(value.clone()),
            _ => None,
        });
    if let Some(datetime) = &mut datetime_original
        && let Some(ExifTag::SubSecTimeOriginal(subseconds)) = meta
            .get_tag(&ExifTag::SubSecTimeOriginal(String::new()))
            .next()
        && !subseconds.is_empty()
    {
        datetime.push('.');
        datetime.push_str(subseconds);
    }
    let offset_time_original = meta
        .get_tag(&ExifTag::OffsetTimeOriginal(String::new()))
        .next()
        .and_then(|tag| match tag {
            ExifTag::OffsetTimeOriginal(value) => Some(value.clone()),
            _ => None,
        });
    let has_other_datetime_offset = meta
        .get_tag(&ExifTag::OffsetTimeDigitized(String::new()))
        .next()
        .is_some()
        || meta
            .get_tag(&ExifTag::OffsetTime(String::new()))
            .next()
            .is_some();
    let has_gps = meta
        .get_tag(&ExifTag::GPSLatitude(Vec::new()))
        .next()
        .is_some()
        || meta
            .get_tag(&ExifTag::GPSLongitude(Vec::new()))
            .next()
            .is_some();
    ExifProbe {
        datetime_original,
        offset_time_original,
        has_other_datetime_offset,
        has_gps,
        ..ExifProbe::default()
    }
}

#[cfg(not(feature = "xmp"))]
fn probe_exif_native(path: &Path) -> ExifProbe {
    // Native-only builds do not embed HEIF metadata. Identify that unsupported
    // format before the generic whole-file JPEG/TIFF reader can allocate it.
    use std::io::Read;
    let mut head = [0; 12];
    let count = match std::fs::File::open(path).and_then(|mut file| file.read(&mut head)) {
        Ok(count) => count,
        Err(_) => return ExifProbe::default(),
    };
    if crate::download::file::is_heif_content(head.get(..count).unwrap_or(&[])) {
        return ExifProbe::default();
    }
    let Ok(input) = std::fs::read(path) else {
        return ExifProbe::default();
    };
    let Some(file_type) = native_file_type(&input, path) else {
        return ExifProbe::default();
    };
    let Ok(meta) = super::exif_bounds::decode_native(&input, file_type) else {
        return ExifProbe::default();
    };
    probe_from_native_metadata(&meta)
}

#[cfg(all(test, feature = "xmp"))]
#[allow(clippy::unused_result_ok, reason = "test cleanup is best-effort")]
mod tests {
    #[cfg(feature = "xmp")]
    use super::super::test_support::{
        apply_metadata_with_default_suffix, fresh_heic, fresh_jpeg, test_tmp_dir, write_seeded_heic,
    };
    use super::super::values::{GpsCoords, MetadataWrite};
    use super::super::xmp_fields::build_xmp_packet;
    use super::probe_exif;
    use std::fs;

    #[test]
    fn probe_exif_reports_empty_on_fresh_jpeg() {
        let dir = test_tmp_dir("meta_tests");
        let path = fresh_jpeg(&dir, "probe_empty.jpg");
        let probe = probe_exif(&path).unwrap();
        assert!(probe.datetime_original.is_none());
        assert!(!probe.has_gps);
        fs::remove_file(&path).ok();
    }

    // HEIF probes merge the standalone Exif item with embedded XMP. Content
    // sniffing keeps the same behaviour on final paths and `.kei-tmp` files.
    #[test]
    fn probe_exif_heic_reports_seeded_datetime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("probe_dt.heic");
        let seed = build_xmp_packet(&MetadataWrite {
            datetime: Some("2024:06:15 10:00:00".to_string()),
            ..MetadataWrite::default()
        })
        .unwrap();
        // This fixture has no Exif item, so only the XMP can answer.
        fs::write(
            &path,
            crate::download::heif::apple_multi_xmp_heic(Some(&seed), b"<x:xmpmeta/>"),
        )
        .unwrap();
        let probe = probe_exif(&path).expect("probe_exif must succeed on HEIC");
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2024-06-15T10:00:00")
        );
        assert!(
            !probe.has_gps,
            "probe must report no GPS when none was written"
        );
    }

    #[test]
    fn probe_exif_heic_reports_seeded_gps() {
        let dir = test_tmp_dir("probe_heic_tests");
        let path = write_seeded_heic(
            &dir,
            "probe_gps.heic",
            &MetadataWrite {
                gps: Some(GpsCoords {
                    latitude: 37.7749,
                    longitude: -122.4194,
                    altitude: None,
                }),
                ..MetadataWrite::default()
            },
        );
        let probe = probe_exif(&path).expect("probe_exif must succeed on HEIC");
        assert!(
            probe.has_gps,
            "probe must report GPS present after writing GPS to HEIC"
        );
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2023:09:03 09:28:14.307"),
            "probe must retain the native HEIF Exif datetime when XMP does not replace it",
        );
        assert_eq!(probe.offset_time_original.as_deref(), Some("+03:00"));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn probe_exif_heic_reads_native_exif_without_xmp() {
        let dir = test_tmp_dir("probe_heic_tests");
        let path = fresh_heic(&dir, "probe_empty.heic");
        let probe = probe_exif(&path).expect("probe_exif must succeed on HEIC");
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2023:09:03 09:28:14.307"),
            "HEIF probe must retain DateTimeOriginal from the Exif item"
        );
        assert_eq!(probe.offset_time_original.as_deref(), Some("+03:00"));
        assert!(
            !probe.has_gps,
            "sample HEIC Exif carries no GPS coordinates"
        );
        fs::remove_file(&path).ok();
    }

    /// The metadata-rewrite pass calls `probe_exif` on the renamed final
    /// `.HEIC` file, but the in-pipeline embed step calls it on the
    /// `<base32>.kei-tmp` part file. Extension-based dispatch would route
    /// the part file to XMP Toolkit and silently return `default()` —
    /// recreating the bug for every first-pass HEIC. Content sniffing
    /// covers both call sites; pin it.
    #[test]
    fn probe_exif_dispatches_heif_on_extension_less_part_file() {
        let dir = test_tmp_dir("probe_heic_tests");
        let path = write_seeded_heic(
            &dir,
            "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC.kei-tmp",
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                gps: Some(GpsCoords {
                    latitude: 1.0,
                    longitude: 2.0,
                    altitude: None,
                }),
                ..MetadataWrite::default()
            },
        );
        let probe = probe_exif(&path).expect("probe_exif on .kei-tmp HEIC");
        assert!(
            probe.datetime_original.is_some(),
            "probe must read DateTimeOriginal even when extension is `.kei-tmp`"
        );
        assert!(
            probe.has_gps,
            "probe must read GPS even when extension is `.kei-tmp`"
        );
        fs::remove_file(&path).ok();
    }

    #[test]
    fn probe_exif_jpeg_with_datetime_returns_value() {
        // Non-HEIF branch must still go through XMP Toolkit and see the
        // reconciled EXIF datetime — the refactor doesn't regress JPEG.
        let dir = test_tmp_dir("probe_heic_tests");
        let path = fresh_jpeg(&dir, "probe_jpeg_dt.jpg");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                ..MetadataWrite::default()
            },
        )
        .expect("JPEG datetime write");
        let probe = probe_exif(&path).expect("probe_exif must succeed on JPEG");
        assert!(
            probe.datetime_original.is_some(),
            "JPEG probe must keep returning DateTimeOriginal post-refactor",
        );
        fs::remove_file(&path).ok();
    }
}

#[cfg(all(test, not(feature = "xmp")))]
mod native_tests {
    #[cfg(test)]
    use super::super::embedded::apply_metadata;
    #[cfg(not(feature = "xmp"))]
    use super::super::test_support::fresh_jpeg;
    use super::super::values::MetadataWrite;
    use super::probe_exif;

    #[test]
    fn native_probe_reads_exif_from_temp_suffix_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "probe.jpg.kei-tmp");

        apply_metadata(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
        )
        .unwrap();

        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2024:06:15 10:00:00")
        );
    }
}

#[cfg(all(test, not(feature = "xmp")))]
mod native_heif_memory_tests {
    use crate::download::metadata::test_support::current_fingerprint;
    #[test]
    fn native_only_heif_probe_does_not_read_unsupported_media() {
        use std::io::Write;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("synthetic.part");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"\0\0\0\x10ftypheic\0\0\0\0").unwrap();
        file.set_len(128 * 1024 * 1024).unwrap();
        drop(file);
        let (probe, heap) = crate::test_helpers::allocation::measure_heap_high_water(|| {
            super::probe_exif(&path).unwrap()
        });
        assert!(probe.datetime_original.is_none());
        assert!(heap.largest_allocation < 64 * 1024, "{heap:?}");
        assert!(heap.peak_growth < 64 * 1024, "{heap:?}");
        let (result, heap) = crate::test_helpers::allocation::measure_heap_high_water(|| {
            super::super::native_writer::prepare_metadata_native(
                &path,
                &super::super::values::MetadataWrite {
                    rating: Some(4),
                    ..Default::default()
                },
                ".metadata-tmp",
                current_fingerprint(&path),
            )
        });
        let error = result.err().expect("native HEIF remains unsupported");
        assert!(error.to_string().contains("it is a HEIC file"));
        assert!(super::super::is_lasting_refusal(&error), "{error:#}");
        assert!(heap.largest_allocation < 64 * 1024, "{heap:?}");
        assert!(heap.peak_growth < 64 * 1024, "{heap:?}");
        let stale = crate::download::file::ExistingFileFingerprint {
            size: 0,
            sha256: [0; 32],
        };
        let error = super::super::native_writer::prepare_metadata_native(
            &path,
            &Default::default(),
            ".metadata-tmp",
            stale,
        )
        .err()
        .expect("stale approval remains input-changed");
        assert!(crate::download::file::classify_conditional_publish_error(&error).target_changed);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 128 * 1024 * 1024);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}
