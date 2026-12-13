//! Native JPEG and TIFF EXIF preparation without XMP Toolkit.

use super::formats::native_file_type;
use super::prepared::{
    EmbedTemp, PreparedMetadataFile, TmpGuard, create_embed_temp, fingerprint_bytes,
    handle_identity, keep_source_mtime, lasting_unless_io,
};
use super::values::MetadataWrite;
use anyhow::{Context, Result};
use little_exif::exif_tag::ExifTag;
use little_exif::ifd::ExifTagGroup;
use little_exif::metadata::Metadata;
use little_exif::rational::uR64;
use std::path::Path;

pub(super) fn prepare_metadata_native<'a>(
    path: &Path,
    write: &MetadataWrite,
    temp: impl Into<EmbedTemp<'a>>,
    expected_fingerprint: crate::download::file::ExistingFileFingerprint,
) -> Result<PreparedMetadataFile> {
    // Unsupported HEIF must not reach the native JPEG/TIFF whole-file reader,
    // including when an approved fingerprint bypassed early format routing.
    use std::io::Read;
    let mut source = std::fs::File::open(path)
        .with_context(|| format!("Could not open {} to update its metadata", path.display()))?;
    let mut head = [0; 12];
    let count = source.read(&mut head)?;
    if crate::download::file::is_heif_content(head.get(..count).unwrap_or(&[])) {
        // An unreadable or changing approved source must not become an
        // ordinary metadata failure followed by media publication.
        if super::prepared::fingerprint_open_file(&mut source, path).ok()
            != Some(expected_fingerprint)
        {
            return Err(
                crate::download::file::ConditionalPublishTargetChanged::AfterPlanning {
                    path: path.to_path_buf(),
                }
                .into(),
            );
        }
        return Err(lasting_unless_io(anyhow::anyhow!(
            "Cannot write metadata into {}: it is a HEIC file, and this kei build (without XMP support) writes only JPEG and TIFF files",
            path.display()
        )));
    }
    drop(source);
    let input = std::fs::read(path)
        .with_context(|| format!("Could not read {} to update its metadata", path.display()))?;
    let expected = fingerprint_bytes(&input)?;
    if expected_fingerprint != expected {
        return Err(
            crate::download::file::ConditionalPublishTargetChanged::AfterPlanning {
                path: path.to_path_buf(),
            }
            .into(),
        );
    }
    // Checked on the bytes just matched against the plan, so a file that
    // changed since then is reported as changed, not as a failure.
    if write.orientation.is_some() {
        anyhow::ensure!(
            super::probe::orientation_missing_in(&input, path)?,
            "kei can no longer confirm that {} has no orientation",
            path.display()
        );
    }
    let source_permissions = std::fs::metadata(path)
        .with_context(|| format!("Could not inspect permissions of {}", path.display()))?
        .permissions();
    let Some(file_type) = native_file_type(&input, path) else {
        tracing::debug!(target: "kei::download::metadata",
            path = %path.display(),
            "Native EXIF writer supports JPEG/TIFF only; skipping metadata write"
        );
        return Err(lasting_unless_io(anyhow::anyhow!(
            "Cannot write metadata into {}: this kei build (without XMP support) writes only JPEG and TIFF files",
            path.display()
        )));
    };

    let mut metadata = match Metadata::new_from_vec(&input, file_type) {
        Ok(metadata) => metadata,
        Err(e) if super::is_missing_native_metadata(&e) => Metadata::new(),
        // The bytes are already in memory, so this is little_exif rejecting
        // their contents, such as a tag stored in a type the EXIF standard
        // does not allow (#1352). Rereading the same bytes cannot help.
        // The log line names the file, so the message leaves its path out.
        Err(e) => {
            return Err(lasting_unless_io(anyhow::anyhow!(
                "kei cannot read this photo's EXIF metadata ({})",
                super::little_exif_reason(&e)
            )));
        }
    };
    let before = embedded_fields(&metadata);
    for ((tag, prior), actual) in gps_tags()
        .into_iter()
        .zip(&write.clear_embedded.gps)
        .zip(&before.gps)
    {
        if prior.is_some() && prior == actual {
            metadata.remove_tag(tag);
        }
    }
    if write.clear_embedded.description.is_some()
        && write.clear_embedded.description == before.description
    {
        metadata.remove_tag(ExifTag::ImageDescription(String::new()));
    }
    if write.clear_embedded.rating.is_some() && write.clear_embedded.rating == before.rating {
        metadata.remove_tag(ExifTag::UnknownINT16U(
            vec![],
            WINDOWS_RATING_TAG,
            ExifTagGroup::GENERIC,
        ));
    }
    if write.clear_embedded.rating_percent.is_some()
        && write.clear_embedded.rating_percent == before.rating_percent
    {
        metadata.remove_tag(ExifTag::UnknownINT16U(
            vec![],
            WINDOWS_RATING_PERCENT_TAG,
            ExifTagGroup::GENERIC,
        ));
    }
    if let Some(orientation) = write.orientation {
        anyhow::ensure!(
            (1..=8).contains(&orientation)
                && !(&metadata).into_iter().any(|tag| tag.as_u16() == 0x0112),
            "Cannot replace existing or invalid orientation"
        );
        metadata.set_tag(ExifTag::Orientation(vec![u16::from(orientation)]));
    }
    if let Some(dt) = &write.datetime {
        metadata.set_tag(ExifTag::DateTimeOriginal(dt.clone()));
        metadata.set_tag(ExifTag::CreateDate(dt.clone()));
        metadata.set_tag(ExifTag::ModifyDate(dt.clone()));
        metadata.remove_tag(ExifTag::SubSecTimeOriginal(String::new()));
        metadata.remove_tag(ExifTag::SubSecTimeDigitized(String::new()));
        metadata.remove_tag(ExifTag::SubSecTime(String::new()));
        if let Some(subseconds) = &write.datetime_subseconds {
            metadata.set_tag(ExifTag::SubSecTimeOriginal(subseconds.clone()));
            metadata.set_tag(ExifTag::SubSecTimeDigitized(subseconds.clone()));
            metadata.set_tag(ExifTag::SubSecTime(subseconds.clone()));
        }
    }
    if write.clear_datetime_offsets {
        metadata.remove_tag(ExifTag::OffsetTimeOriginal(String::new()));
        metadata.remove_tag(ExifTag::OffsetTimeDigitized(String::new()));
        metadata.remove_tag(ExifTag::OffsetTime(String::new()));
    }
    if let Some(offset) = &write.offset_time_original {
        metadata.set_tag(ExifTag::OffsetTimeOriginal(offset.clone()));
        if write.datetime.is_some() {
            // CreateDate and ModifyDate carry their own offset tags. They
            // share this offset only when this pass wrote all three
            // timestamps from the same capture-local instant.
            metadata.set_tag(ExifTag::OffsetTimeDigitized(offset.clone()));
            metadata.set_tag(ExifTag::OffsetTime(offset.clone()));
        }
    }
    if let Some(desc) = &write.description {
        metadata.set_tag(ExifTag::ImageDescription(desc.clone()));
    }
    if let Some(gps) = write.gps {
        metadata.set_tag(ExifTag::GPSLatitudeRef(if gps.latitude >= 0.0 {
            "N".to_string()
        } else {
            "S".to_string()
        }));
        metadata.set_tag(ExifTag::GPSLatitude(dms_rational(gps.latitude)));
        metadata.set_tag(ExifTag::GPSLongitudeRef(if gps.longitude >= 0.0 {
            "E".to_string()
        } else {
            "W".to_string()
        }));
        metadata.set_tag(ExifTag::GPSLongitude(dms_rational(gps.longitude)));
        if let Some(alt) = gps.altitude {
            metadata.set_tag(ExifTag::GPSAltitudeRef(vec![u8::from(alt < 0.0)]));
            metadata.set_tag(ExifTag::GPSAltitude(vec![uR64::from(alt.abs())]));
        }
    }
    if let Some(rating) = write.rating {
        let rating = u16::from(rating.min(5));
        metadata.set_tag(ExifTag::UnknownINT16U(
            vec![rating],
            WINDOWS_RATING_TAG,
            ExifTagGroup::GENERIC,
        ));
        metadata.set_tag(ExifTag::UnknownINT16U(
            vec![windows_rating_percent(rating)],
            WINDOWS_RATING_PERCENT_TAG,
            ExifTagGroup::GENERIC,
        ));
    }

    let mut output = input;
    metadata
        .write_to_vec(&mut output, file_type)
        .with_context(|| format!("Could not write EXIF metadata into {}", path.display()))?;
    let output_fingerprint = fingerprint_bytes(&output)?;
    let (file, tmp_path) = create_embed_temp(path, temp.into())?;
    let temp_identity = handle_identity(&file);
    let cleanup_permissions = file
        .metadata()
        .with_context(|| {
            format!(
                "Could not check the permissions of the updated copy of {}",
                path.display()
            )
        })?
        .permissions();
    let guard = TmpGuard::with_cleanup_permissions(&tmp_path, cleanup_permissions);
    let mut writer = std::io::BufWriter::new(file);
    std::io::Write::write_all(&mut writer, &output)
        .with_context(|| format!("Could not write the updated copy of {}", path.display()))?;
    let file = writer.into_inner().with_context(|| {
        format!(
            "Could not finish writing the updated copy of {}",
            path.display()
        )
    })?;
    keep_source_mtime(&file, path);
    file.set_permissions(source_permissions).with_context(|| {
        format!(
            "Could not copy the permissions of {} to its updated copy",
            path.display()
        )
    })?;
    file.sync_all().with_context(|| {
        format!(
            "Could not save the updated copy of {} to disk",
            path.display()
        )
    })?;
    drop(file);
    Ok(PreparedMetadataFile {
        required_mtime: None,
        embedded_fields: Box::new(write.ownership_after(&before, &embedded_fields(&metadata))),
        guard,
        expected_input: expected,
        expected_output: output_fingerprint,
        temp_identity,
    })
}

fn embedded_fields(metadata: &Metadata) -> crate::state::types::EmbeddedMetadataFields {
    let rating = |tag| {
        metadata
            .get_tag(&ExifTag::UnknownINT16U(vec![], tag, ExifTagGroup::GENERIC))
            .find_map(|tag| match tag {
                ExifTag::UnknownINT16U(values, _, _) => {
                    Some(serde_json::Value::from(values.clone()).to_string())
                }
                _ => None,
            })
    };
    crate::state::types::EmbeddedMetadataFields {
        gps: gps_tags().map(|tag| {
            metadata.get_tag(&tag).next().map(|value| {
                data_encoding::HEXLOWER
                    .encode(&value.value_as_u8_vec(&little_exif::endian::Endian::Little))
            })
        }),
        rating: rating(WINDOWS_RATING_TAG),
        rating_percent: rating(WINDOWS_RATING_PERCENT_TAG),
        description: metadata
            .get_tag(&ExifTag::ImageDescription(String::new()))
            .find_map(|tag| match tag {
                ExifTag::ImageDescription(value) => Some(value.clone()),
                _ => None,
            }),
        ..Default::default()
    }
}

fn gps_tags() -> [ExifTag; 6] {
    [
        ExifTag::GPSLatitude(vec![]),
        ExifTag::GPSLongitude(vec![]),
        ExifTag::GPSAltitude(vec![]),
        ExifTag::GPSLatitudeRef(String::new()),
        ExifTag::GPSLongitudeRef(String::new()),
        ExifTag::GPSAltitudeRef(vec![]),
    ]
}

fn dms_rational(decimal: f64) -> Vec<uR64> {
    let abs = decimal.abs();
    let degrees = abs.floor();
    let minutes_full = (abs - degrees) * 60.0;
    let minutes = minutes_full.floor();
    let seconds = (minutes_full - minutes) * 60.0;
    vec![
        uR64::from(degrees),
        uR64::from(minutes),
        uR64::from(seconds),
    ]
}

const WINDOWS_RATING_TAG: u16 = 0x4746;

const WINDOWS_RATING_PERCENT_TAG: u16 = 0x4749;

const fn windows_rating_percent(rating: u16) -> u16 {
    match rating {
        0 => 0,
        1 => 1,
        2 => 25,
        3 => 50,
        4 => 75,
        _ => 99,
    }
}

#[cfg(test)]
mod native_tests {
    #[cfg(test)]
    use super::super::embedded::apply_metadata;
    use super::super::prepared::publish_prepared_embed;
    use super::super::probe::probe_exif;
    use super::super::test_support::fresh_jpeg;
    use super::super::values::{GpsCoords, MetadataWrite};
    use super::{WINDOWS_RATING_PERCENT_TAG, WINDOWS_RATING_TAG, prepare_metadata_native};
    use crate::download::metadata::test_support::current_fingerprint;
    use little_exif::exif_tag::ExifTag;
    use little_exif::ifd::ExifTagGroup;
    use little_exif::metadata::Metadata;
    use std::fs;

    fn first_unknown_int16(metadata: &Metadata, tag_id: u16) -> Option<u16> {
        metadata
            .get_tag(&ExifTag::UnknownINT16U(
                Vec::new(),
                tag_id,
                ExifTagGroup::GENERIC,
            ))
            .next()
            .and_then(|tag| match tag {
                ExifTag::UnknownINT16U(values, tag, _) if *tag == tag_id => values.first().copied(),
                _ => None,
            })
    }

    #[test]
    fn native_apply_metadata_writes_jpeg_exif_without_xmp_feature() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native.jpg");
        let captured = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        // Windows needs a writable handle to set the fixture timestamp.
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(captured)
            .unwrap();

        apply_metadata(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                description: Some("Beach day".to_string()),
                gps: Some(GpsCoords {
                    latitude: 37.7749,
                    longitude: -122.4194,
                    altitude: Some(17.0),
                }),
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
        )
        .unwrap();

        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2024:06:15 10:00:00")
        );
        assert_eq!(probe.offset_time_original, None);
        assert!(probe.has_gps);

        let metadata = Metadata::new_from_path(&path).unwrap();
        let description = metadata
            .get_tag(&ExifTag::ImageDescription(String::new()))
            .next()
            .and_then(|tag| match tag {
                ExifTag::ImageDescription(s) => Some(s.as_str()),
                _ => None,
            });
        assert_eq!(description, Some("Beach day"));

        assert_eq!(first_unknown_int16(&metadata, WINDOWS_RATING_TAG), Some(5));
        assert_eq!(
            first_unknown_int16(&metadata, WINDOWS_RATING_PERCENT_TAG),
            Some(99)
        );
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), captured);
    }

    /// #1352: the native writer must read the EXIF block to write into it.
    /// One little_exif rejects is refused for good, not retried every sync.
    #[test]
    fn native_unreadable_exif_is_a_lasting_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scene.jpg");
        let original = crate::test_helpers::jpeg_with_short_scene_type();
        fs::write(&path, &original).unwrap();

        let error = prepare_metadata_native(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
            current_fingerprint(&path),
        )
        .err()
        .expect("unreadable EXIF cannot be rewritten");
        assert!(
            super::super::prepared::is_lasting_refusal(&error),
            "{error:#}"
        );
        // One line, with little_exif's reason and no debug wrapper; the log
        // line already names the file.
        let message = error.to_string();
        assert_eq!(
            message,
            "kei cannot read this photo's EXIF metadata (Could not decode SubIFD EXIF: \
             Illegal format for known tag! Tag: SceneType([]) Expected: UNDEF Got: INT16U)"
        );
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    fn native_orientation_write_reports_a_rotated_photo_as_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native-rotated.jpg");
        let planned = current_fingerprint(&path);
        // The photo gains an orientation after kei planned the write.
        prepare_metadata_native(
            &path,
            &MetadataWrite {
                orientation: Some(6),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
            planned,
        )
        .unwrap()
        .publish(&path)
        .unwrap();
        let rotated = fs::read(&path).unwrap();

        let error = prepare_metadata_native(
            &path,
            &MetadataWrite {
                orientation: Some(1),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
            planned,
        )
        .err()
        .expect("the planned bytes are gone");
        assert!(
            crate::download::file::classify_conditional_publish_error(&error).target_changed,
            "{error:#}"
        );
        assert_eq!(fs::read(&path).unwrap(), rotated);
    }

    #[test]
    fn native_metadata_rewrite_refuses_concurrent_target_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native-concurrent.jpg");
        let external = b"external native edit";

        let prepared = prepare_metadata_native(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let result = prepared.publish_with(&path, |src, dst, expected, expected_replacement| {
            fs::write(dst, external)?;
            publish_prepared_embed(src, dst, expected, expected_replacement)
        });

        let error = result.expect_err("a concurrent edit must block native EXIF publication");
        assert!(crate::download::file::classify_conditional_publish_error(&error).target_changed);
        assert_eq!(fs::read(&path).unwrap(), external);
    }

    #[test]
    fn native_apply_metadata_preserves_datetime_subseconds_without_xmp() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native-subseconds.jpg");
        let mut stale = Metadata::new();
        stale.set_tag(ExifTag::SubSecTimeOriginal("111".into()));
        stale.set_tag(ExifTag::SubSecTimeDigitized("222".into()));
        stale.set_tag(ExifTag::SubSecTime("333".into()));
        stale.write_to_file(&path).unwrap();
        for fraction in [Some("629"), Some("007"), None] {
            apply_metadata(
                &path,
                &MetadataWrite {
                    datetime: Some("2024:06:15 10:00:00".into()),
                    datetime_subseconds: fraction.map(str::to_owned),
                    ..MetadataWrite::default()
                },
                ".kei-tmp",
            )
            .unwrap();
            let metadata = Metadata::new_from_path(&path).unwrap();
            for template in [
                ExifTag::SubSecTimeOriginal(String::new()),
                ExifTag::SubSecTimeDigitized(String::new()),
                ExifTag::SubSecTime(String::new()),
            ] {
                let value = metadata
                    .get_tag(&template)
                    .next()
                    .and_then(|tag| match tag {
                        ExifTag::SubSecTimeOriginal(value)
                        | ExifTag::SubSecTimeDigitized(value)
                        | ExifTag::SubSecTime(value) => Some(value.as_str()),
                        _ => None,
                    });
                assert_eq!(value, fraction, "paired tag 0x{:04x}", template.as_u16());
            }
        }
    }

    #[test]
    fn native_write_pairs_every_datetime_with_its_offset() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native-offset.jpg");

        apply_metadata(
            &path,
            &MetadataWrite {
                datetime: Some("2026:02:01 09:31:59".to_string()),
                offset_time_original: Some("+11:00".to_string()),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
        )
        .unwrap();

        let probe = probe_exif(&path).unwrap();
        assert_eq!(probe.offset_time_original.as_deref(), Some("+11:00"));
        assert!(probe.has_other_datetime_offset);

        let metadata = Metadata::new_from_path(&path).unwrap();
        for template in [
            ExifTag::OffsetTimeOriginal(String::new()),
            ExifTag::OffsetTimeDigitized(String::new()),
            ExifTag::OffsetTime(String::new()),
        ] {
            let written = metadata
                .get_tag(&template)
                .next()
                .and_then(|tag| match tag {
                    ExifTag::OffsetTimeOriginal(s)
                    | ExifTag::OffsetTimeDigitized(s)
                    | ExifTag::OffsetTime(s) => Some(s.as_str()),
                    _ => None,
                });
            assert_eq!(
                written,
                Some("+11:00"),
                "EXIF tag 0x{:04x} must carry the capture offset",
                template.as_u16()
            );
        }

        // Without a timestamp write, CreateDate and ModifyDate keep whatever
        // the file already held, so only the verified DateTimeOriginal gets an
        // offset.
        let lone = fresh_jpeg(dir.path(), "native-lone-offset.jpg");
        apply_metadata(
            &lone,
            &MetadataWrite {
                offset_time_original: Some("+11:00".to_string()),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
        )
        .unwrap();

        let metadata = Metadata::new_from_path(&lone).unwrap();
        assert!(
            metadata
                .get_tag(&ExifTag::OffsetTimeOriginal(String::new()))
                .next()
                .is_some()
        );
        for template in [
            ExifTag::OffsetTimeDigitized(String::new()),
            ExifTag::OffsetTime(String::new()),
        ] {
            assert!(
                metadata.get_tag(&template).next().is_none(),
                "EXIF tag 0x{:04x} must not claim an offset for a timestamp this pass did not write",
                template.as_u16()
            );
        }
    }

    /// A camera can leave offset tags behind without the capture timestamp
    /// they qualified. Writing a resolved timestamp over that state has to
    /// drop them first, or the file ends up claiming a zone that describes
    /// nothing in it.
    #[test]
    fn native_write_clears_offsets_orphaned_from_a_replaced_timestamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native-orphaned-offset.jpg");

        let mut seed = Metadata::new();
        seed.set_tag(ExifTag::OffsetTimeOriginal("+02:00".to_string()));
        seed.set_tag(ExifTag::OffsetTimeDigitized("+02:00".to_string()));
        seed.set_tag(ExifTag::OffsetTime("+02:00".to_string()));
        seed.write_to_file(&path).unwrap();

        let seeded = probe_exif(&path).unwrap();
        assert_eq!(seeded.datetime_original, None);
        assert!(seeded.has_any_datetime_offset());

        apply_metadata(
            &path,
            &MetadataWrite {
                datetime: Some("2026:02:01 09:31:59".to_string()),
                clear_datetime_offsets: true,
                ..MetadataWrite::default()
            },
            ".kei-tmp",
        )
        .unwrap();

        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.datetime_original.as_deref(),
            Some("2026:02:01 09:31:59")
        );
        assert!(
            !probe.has_any_datetime_offset(),
            "a stale offset must not survive to qualify the replacement timestamp"
        );

        let metadata = Metadata::new_from_path(&path).unwrap();
        for template in [
            ExifTag::OffsetTimeOriginal(String::new()),
            ExifTag::OffsetTimeDigitized(String::new()),
            ExifTag::OffsetTime(String::new()),
        ] {
            assert!(
                metadata.get_tag(&template).next().is_none(),
                "EXIF tag 0x{:04x} must be cleared",
                template.as_u16()
            );
        }
    }

    #[test]
    fn native_apply_metadata_uses_configured_temp_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_jpeg(dir.path(), "native_suffix.jpg");
        let default_tmp = dir.path().join("native_suffix.jpg.meta-tmp");
        let configured_tmp = dir.path().join("native_suffix.jpg.kei-tmp");
        fs::write(&default_tmp, b"sentinel").unwrap();

        apply_metadata(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
        )
        .unwrap();

        assert_eq!(
            fs::read(&default_tmp).unwrap(),
            b"sentinel",
            "native metadata rewrite must not use the old .meta-tmp suffix"
        );
        assert!(
            !configured_tmp.exists(),
            "configured native metadata temp path must be installed or cleaned up"
        );
    }

    #[test]
    fn native_apply_metadata_skips_heic_without_xmp_feature() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.heic");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0x18_u32.to_be_bytes());
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(b"heic");
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(b"heic");
        bytes.extend_from_slice(b"mif1");
        fs::write(&path, &bytes).unwrap();

        apply_metadata(
            &path,
            &MetadataWrite {
                datetime: Some("2024:06:15 10:00:00".to_string()),
                ..MetadataWrite::default()
            },
            ".kei-tmp",
        )
        .unwrap();

        assert_eq!(
            fs::read(&path).unwrap(),
            bytes,
            "HEIC should be skipped unchanged when XMP support is disabled"
        );
        assert!(!dir.path().join("image.heic.kei-tmp").exists());
    }
}
