//! HEIF-family metadata preparation with media-preservation checks.

use super::prepared::{
    EmbedTemp, PreparedMetadataFile, TmpGuard, create_embed_temp, finish_prepared_file,
    handle_identity, lasting_unless_io,
};
use super::values::MetadataWrite;
use super::xmp_fields::{apply_to_xmp, ensure_initialized};
use crate::download::heif;
use anyhow::{Context, Result};
use std::path::Path;
use xmp_toolkit::XmpMeta;

#[cfg(test)]
type StreamWriteHook = Box<dyn FnOnce(&Path, &Path)>;
#[cfg(test)]
thread_local! {
    static AFTER_STREAM_WRITE: std::cell::RefCell<Option<StreamWriteHook>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn prepare_metadata_heif<'a>(
    path: &Path,
    write: &MetadataWrite,
    temp: impl Into<EmbedTemp<'a>>,
    expected_fingerprint: crate::download::file::ExistingFileFingerprint,
) -> Result<PreparedMetadataFile> {
    let temp = temp.into();
    let _admission = super::prepared::admit_heif_metadata();

    // CONTRACT: HEIF_EMBED_REWRITE_REQUIRES_STABLE_INPUT
    ensure_initialized();
    let mut source = std::fs::File::open(path)
        .with_context(|| format!("Could not open {} to update its metadata", path.display()))?;
    let source_permissions = source
        .metadata()
        .with_context(|| format!("Could not inspect permissions of {}", path.display()))?
        .permissions();
    let expected = super::prepared::fingerprint_open_file(&mut source, path)?;
    if expected_fingerprint != expected {
        return Err(
            crate::download::file::ConditionalPublishTargetChanged::AfterPlanning {
                path: path.to_path_buf(),
            }
            .into(),
        );
    }
    let result = (|| {
        let layout = heif::FileLayout::read(&mut source, expected.size)?;
        let existing = layout
            .xmp(&mut source)
            .with_context(|| format!("Could not inspect existing XMP in {}", path.display()))?;
        let mut meta = match existing.as_deref() {
            Some(bytes) => {
                // The same bytes give the same answer, so these are recorded
                // as refusals rather than retried every sync.
                let text = std::str::from_utf8(bytes)
                    .with_context(|| {
                        format!(
                            "The XMP metadata in {} is damaged (not UTF-8), so kei cannot update it",
                            path.display()
                        )
                    })
                    .map_err(lasting_unless_io)?;
                text.parse::<XmpMeta>()
                    .with_context(|| {
                        format!(
                            "The XMP metadata in {} is damaged, so kei cannot update it",
                            path.display()
                        )
                    })
                    .map_err(lasting_unless_io)?
            }
            None => XmpMeta::new().context("Could not create XMP metadata")?,
        };
        let before = super::xmp_fields::embedded_fields(&meta);
        apply_to_xmp(&mut meta, write)?;
        super::xmp_fields::remove_retired_embedded_fields(&mut meta)?;
        let embedded_fields =
            write.ownership_after(&before, &super::xmp_fields::embedded_fields(&meta));
        let xmp = meta.to_string().into_bytes();
        // Neither the parsed source packet nor its toolkit graph is needed
        // during streaming or independent output validation.
        drop(meta);
        drop(existing);
        let capture = if write.require_native_heif_capture_time {
            let (Some(datetime), Some(offset)) = (
                write.datetime.as_deref(),
                write.offset_time_original.as_deref(),
            ) else {
                anyhow::bail!(
                    "HEIC capture timestamp repair has no complete timestamp pair for {}",
                    path.display()
                );
            };
            Some((datetime, offset, write.datetime_subseconds.as_deref()))
        } else {
            None
        };

        let (file, tmp_path) = create_embed_temp(path, temp)?;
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
        layout
            .rewrite(&mut source, &xmp, capture, &mut writer)
            .with_context(|| format!("Could not update XMP in {}", path.display()))?;
        let file = writer.into_inner().with_context(|| {
            format!(
                "Could not finish writing the updated copy of {}",
                path.display()
            )
        })?;
        file.sync_all().with_context(|| {
            format!(
                "Could not save the updated copy of {} to disk",
                path.display()
            )
        })?;
        let mut file = file;
        #[cfg(test)]
        AFTER_STREAM_WRITE.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook(path, &tmp_path);
            }
        });
        validate_heif_post_rewrite(&mut file, path)?;
        let rewritten_fingerprint = super::prepared::fingerprint_open_file(&mut file, &tmp_path)?;
        let rewritten = heif::FileLayout::read(&mut file, rewritten_fingerprint.size)?;
        layout
            .validate(&mut source, &rewritten, &mut file, capture)
            .with_context(|| {
                format!(
                    "Updating the metadata of {} would change other data in the file",
                    path.display()
                )
            })?;
        if capture.is_some() {
            let native_probe = rewritten
                .capture_time(&mut file)?
                .ok_or_else(|| anyhow::anyhow!("Rewritten HEIC lost its native capture time"))?;
            if native_probe.datetime_original.as_deref() != write.datetime.as_deref()
                || native_probe.offset_time_original.as_deref()
                    != write.offset_time_original.as_deref()
                || native_probe.subseconds_original.as_deref()
                    != write.datetime_subseconds.as_deref()
            {
                anyhow::bail!(
                    "The updated copy of {} does not have the requested capture time and time zone in its EXIF metadata",
                    path.display()
                );
            }
        }
        let Some(rewritten_xmp) = rewritten.xmp(&mut file).with_context(|| {
            format!(
                "Could not read the XMP metadata in the updated copy of {}",
                path.display()
            )
        })?
        else {
            anyhow::bail!("The updated copy of {} has no XMP metadata", path.display());
        };
        std::str::from_utf8(&rewritten_xmp)
            .with_context(|| {
                format!(
                    "The XMP metadata in the updated copy of {} is not UTF-8",
                    path.display()
                )
            })?
            .parse::<XmpMeta>()
            .with_context(|| {
                format!(
                    "The XMP metadata in the updated copy of {} is damaged",
                    path.display()
                )
            })?;
        // A multi-image HEIC holds one XMP packet per image, so reader and writer
        // must resolve the same item or a merge moves an auxiliary image's metadata
        // onto the photograph. Replacing in place leaves the extent length alone and
        // pads the tail with spaces, so the written packet is a prefix rather than
        // the whole extent.
        let resolves_to_written_packet = rewritten_xmp
            .split_at_checked(xmp.len())
            .is_some_and(|(written, padding)| written == xmp && padding.iter().all(|b| *b == b' '));
        if !resolves_to_written_packet {
            anyhow::bail!(
                "Updating the metadata of {} read back a different XMP item than kei wrote (wrote {} bytes, read back {} bytes)",
                path.display(),
                xmp.len(),
                rewritten_xmp.len()
            );
        }
        finish_prepared_file(&file, path, source_permissions)?;
        drop(file);
        Ok(PreparedMetadataFile {
            required_mtime: None,
            embedded_fields: Box::new(embedded_fields),
            guard,
            expected_input: expected,
            expected_output: rewritten_fingerprint,
            temp_identity,
        })
    })();
    // Even validation/error paths must report source drift as InputChanged:
    // the download pipeline may publish verified .part media after an ordinary
    // metadata failure, but must never publish media whose bytes changed.
    if super::prepared::fingerprint_open_file(&mut source, path).ok() != Some(expected) {
        return Err(
            crate::download::file::ConditionalPublishTargetChanged::AfterPlanning {
                path: path.to_path_buf(),
            }
            .into(),
        );
    }
    result
}

/// Read the first 12 bytes of `file` and verify it starts with an
/// ISO-BMFF `ftyp` box whose major brand is in the HEIF family. Used as
/// a sanity check between `rewrite_xmp` and guarded publication so a
/// malformed rewrite never lands on disk. Reads from the still-open
/// rewrite handle (seeks back to 0) to avoid reopening the temporary file
/// immediately after `sync_all`; `path`, the photo being updated, is only
/// used for diagnostics.
fn validate_heif_post_rewrite(file: &mut std::fs::File, path: &Path) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(0)).with_context(|| {
        format!(
            "Could not read back the updated copy of {} to check it",
            path.display()
        )
    })?;
    let mut head = [0u8; 12];
    file.read_exact(&mut head).with_context(|| {
        format!(
            "Could not read back the start of the updated copy of {}",
            path.display()
        )
    })?;
    if !heif::is_heif_content(&head) {
        anyhow::bail!(
            "Updating the metadata of {} produced an invalid HEIC file: its first 12 bytes have no ftyp/HEIF brand (got {:02x?})",
            path.display(),
            head
        );
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unused_result_ok, reason = "test cleanup is best-effort")]
mod tests {
    #[cfg(test)]
    use super::super::embedded::apply_metadata_with_expected_fingerprint;
    use super::super::prepared::fingerprint_bytes;
    use super::super::test_support::{
        OTHER_APP_NS, SAMPLE_AVIF, SAMPLE_HEIC, apply_metadata_with_default_suffix,
        embed_temp_entries, fresh_heic, has_retired_kei_fields, heic_with_xmp_packet, minimal_jpeg,
        packet_with_retired_kei_fields, test_tmp_dir, write_seeded_heic,
    };
    use super::super::values::{GpsCoords, MetadataWrite};
    #[cfg(test)]
    use super::super::xmp_fields::build_xmp_packet;
    use super::{prepare_metadata_heif, validate_heif_post_rewrite};
    use crate::download::heif;
    use crate::download::metadata::test_support::current_fingerprint;
    use crate::test_helpers::heif_ftyp_without_meta_bytes;
    use std::fs;
    use xmp_toolkit::{XmpMeta, xmp_ns};

    /// Damaged XMP in a HEIC file gives the same answer every time, so the
    /// metadata pass records a refusal instead of failing every sync.
    #[test]
    fn damaged_heic_xmp_is_a_lasting_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damaged.heic");
        let original = heif::apple_multi_xmp_heic(Some(b"\xff\xfe<x:xmpmeta"), b"<x:xmpmeta/>");
        fs::write(&path, &original).unwrap();
        let error = prepare_metadata_heif(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .err()
        .expect("damaged XMP cannot be updated");
        assert!(super::super::is_lasting_refusal(&error), "{error:#}");
        assert!(format!("{error:#}").contains("is damaged"), "{error:#}");
        assert_eq!(fs::read(&path).unwrap(), original);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[test]
    fn validate_heif_post_rewrite_rejects_non_heif_iso_bmff() {
        let dir = test_tmp_dir("ms6_validate");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mp4.heic");
        // ftyp present but with mp42 brand — valid ISO-BMFF, not HEIF.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0x18_u32.to_be_bytes());
        bytes.extend_from_slice(b"ftyp");
        bytes.extend_from_slice(b"mp42");
        bytes.extend_from_slice(&0_u32.to_be_bytes());
        bytes.extend_from_slice(b"mp42");
        bytes.extend_from_slice(b"isom");
        fs::write(&path, &bytes).unwrap();
        let mut f = fs::File::open(&path).unwrap();
        let err = validate_heif_post_rewrite(&mut f, &path).unwrap_err();
        assert!(err.to_string().contains("ftyp/HEIF brand"), "msg: {err}");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_heic_rating_and_title() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = fresh_heic(&dir, "rating.heic");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(5),
                title: Some("Vacation".into()),
                keywords: vec!["beach".into()],
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC metadata write");
        let meta = read_heif_meta(&fs::read(&path).unwrap());
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 5);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Vacation"
        );
        assert_eq!(
            meta.property_array(xmp_ns::DC, "subject")
                .map(|value| value.value)
                .collect::<Vec<_>>(),
            vec!["beach"]
        );
        fs::remove_file(&path).ok();
    }

    /// The end of a Samsung motion photo at `offset`: the video, then
    /// Samsung's own data, which gives the video's place in the file.
    fn samsung_trailer(offset: usize) -> Vec<u8> {
        let video = b"the whole video as an MP4";
        let mut record = b"\0\0\x30\x0a\x10\0\0\0MotionPhoto_Datampv2".to_vec();
        record.extend(u32::try_from(offset + 8).unwrap().to_be_bytes());
        record.extend(u32::try_from(video.len()).unwrap().to_be_bytes());
        let length = u32::try_from(record.len()).unwrap().to_le_bytes();
        let mut table = b"SEFH\x6b\0\0\0\x01\0\0\0\0\0\x30\x0a".to_vec();
        table.extend([length, length].concat());
        table.extend(u32::try_from(table.len()).unwrap().to_le_bytes());
        table.extend(b"SEFT");
        let mut trailer = Vec::new();
        for (kind, body) in [(b"mpvd", &video[..]), (b"sefd", &[record, table].concat())] {
            trailer.extend(u32::try_from(body.len() + 8).unwrap().to_be_bytes());
            trailer.extend(kind);
            trailer.extend(body);
        }
        trailer
    }

    /// Phones find a motion photo's video by counting back from the end of
    /// the file, or by its place in Samsung's data. The first write adds the
    /// metadata, the second needs more room than the first, and both ways
    /// still work.
    #[test]
    fn apply_metadata_keeps_a_motion_photo_video_last() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = fresh_heic(&dir, "motion.heic");
        let mut source = fs::read(&path).unwrap();
        source.extend(samsung_trailer(source.len()));
        fs::write(&path, &source).unwrap();
        for title in ["Vacation".to_owned(), "Beach ".repeat(2000)] {
            apply_metadata_with_default_suffix(
                &path,
                &MetadataWrite {
                    title: Some(title.clone()),
                    ..MetadataWrite::default()
                },
            )
            .expect("motion photo metadata write");
            let rewritten = fs::read(&path).unwrap();
            let end = rewritten.len() - samsung_trailer(0).len();
            assert_eq!(rewritten[end..], samsung_trailer(end));
            assert_eq!(
                read_heif_meta(&rewritten)
                    .localized_text(xmp_ns::DC, "title", None, "x-default")
                    .unwrap()
                    .0
                    .value,
                title
            );
            assert_eq!(find_mdat_bytes(&source), find_mdat_bytes(&rewritten));
        }
        fs::remove_file(&path).ok();
    }

    /// Data after the video is not a layout phones write, so nothing is added.
    #[test]
    fn apply_metadata_refuses_a_video_that_is_not_last() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = fresh_heic(&dir, "motion-not-last.heic");
        let mut source = fs::read(&path).unwrap();
        source.extend(samsung_trailer(source.len()));
        source.extend(b"\0\0\0\x08free");
        fs::write(&path, &source).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
        )
        .unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), source);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_heic_gps_roundtrips() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = fresh_heic(&dir, "gps.heic");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                gps: Some(GpsCoords {
                    latitude: 37.7749,
                    longitude: -122.4194,
                    altitude: Some(17.0),
                }),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC GPS metadata write");
        let meta = read_heif_meta(&fs::read(&path).unwrap());
        for (name, expected) in [
            ("GPSLatitude", "37,46.4940N"),
            ("GPSLongitude", "122,25.1640W"),
            ("GPSAltitude", "17/1"),
            ("GPSAltitudeRef", "0"),
        ] {
            assert_eq!(
                meta.property(xmp_ns::EXIF, name).unwrap().value,
                expected,
                "{name}"
            );
        }
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_heic_preserves_image_data() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = fresh_heic(&dir, "preserve.heic");
        let source = fs::read(&path).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC rating metadata write");
        let rewritten = fs::read(&path).unwrap();
        let image = find_mdat_bytes(&source).expect("sample HEIC has image data");
        assert_eq!(
            find_mdat_bytes(&rewritten),
            Some(image),
            "HEIC image payload must remain byte-for-byte stable"
        );
        heif::validate_rewrite_preserves_non_xmp_items(&source, &rewritten)
            .expect("every HEIC item must still lead to its own bytes");

        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_avif_inserts_xmp_and_preserves_image_data() {
        let dir = test_tmp_dir("meta_heic_tests");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("white_1x1.avif");
        fs::write(&path, SAMPLE_AVIF).unwrap();
        let source = fs::read(&path).unwrap();

        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(4),
                title: Some("White pixel".into()),
                ..MetadataWrite::default()
            },
        )
        .expect("AVIF metadata write");

        let rewritten = fs::read(&path).unwrap();
        let meta = read_heif_meta(&rewritten);
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 4);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "White pixel"
        );
        heif::validate_rewrite_preserves_non_xmp_items(&source, &rewritten)
            .expect("AVIF image payload and item metadata must remain byte-for-byte stable");
        fs::remove_file(&path).ok();
    }

    /// An iOS HDR capture carries an XMP packet per image. Writing the
    /// photograph's metadata into an auxiliary image's packet would attach it
    /// to a gain map, and no later read could tell.
    #[test]
    fn apply_metadata_heic_writes_past_auxiliary_image_xmp() {
        const AUX_XMP: &[u8] = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF><rdf:Description xmlns:HDRGainMap='http://ns.apple.com/HDRGainMap/1.0/' HDRGainMap:HDRGainMapHeadroom='2.67'/></rdf:RDF></x:xmpmeta>";
        let dir = test_tmp_dir("meta_heic_tests");
        fs::create_dir_all(&dir).unwrap();
        let seed = build_xmp_packet(&MetadataWrite {
            title: Some("First".into()),
            ..MetadataWrite::default()
        })
        .expect("seed XMP packet");

        for (name, primary) in [
            ("aux_and_primary_xmp.heic", Some(seed.as_slice())),
            ("aux_xmp_only.heic", None),
        ] {
            let path = dir.join(name);
            fs::write(&path, heif::apple_multi_xmp_heic(primary, AUX_XMP)).unwrap();

            apply_metadata_with_default_suffix(
                &path,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
            )
            .expect("HEIC metadata update");

            let rewritten = fs::read(&path).unwrap();
            let packets = xmp_packets_in_heic(&rewritten);
            assert_eq!(packets.len(), 2, "{name} must keep both XMP items");
            assert!(
                packets.iter().any(|(_, packet)| packet == AUX_XMP),
                "{name} must leave the auxiliary image's packet byte-for-byte"
            );
            let photo = packets
                .iter()
                .find(|(_, packet)| packet != AUX_XMP)
                .map(|(_, packet)| packet.clone())
                .expect("photograph's packet");
            let meta: XmpMeta = std::str::from_utf8(&photo).unwrap().parse().unwrap();
            assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 4);
            if primary.is_some() {
                assert_eq!(
                    meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                        .unwrap()
                        .0
                        .value,
                    "First",
                    "{name} must merge into the photograph's own packet"
                );
            }
            fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn apply_metadata_heic_preserves_fixture_with_seeded_xmp_item() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = write_seeded_heic(
            &dir,
            "seeded_xmp.heic",
            &MetadataWrite {
                description: Some("Original iOS caption".into()),
                people: vec!["Casey".into()],
                ..MetadataWrite::default()
            },
        );
        let source = fs::read(&path).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(5),
                title: Some("Kei rewrite".into()),
                keywords: vec!["Favorites".into()],
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC metadata update");

        let rewritten = fs::read(&path).unwrap();
        let meta = read_heif_meta(&rewritten);
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 5);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "description", None, "x-default")
                .unwrap()
                .0
                .value,
            "Original iOS caption"
        );
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Kei rewrite"
        );
        assert_eq!(
            meta.property_array(xmp_ns::DC, "subject")
                .map(|value| value.value)
                .collect::<Vec<_>>(),
            vec!["Favorites"]
        );
        assert_eq!(
            meta.property_array(xmp_ns::IPTC_EXT, "PersonInImage")
                .map(|value| value.value)
                .collect::<Vec<_>>(),
            vec!["Casey"]
        );
        assert_eq!(
            count_xmp_items_in_heic(&rewritten),
            1,
            "repeat HEIC metadata updates must retain one XMP item"
        );
        assert_eq!(
            find_mdat_bytes(&source),
            find_mdat_bytes(&rewritten),
            "HEIC image data must remain byte-for-byte stable"
        );
        fs::remove_file(&path).ok();
    }

    /// The HEIC writer removes the retired `kei:` values too, and keeps the
    /// rest of the packet and the image data.
    #[test]
    fn apply_metadata_removes_retired_kei_fields_from_a_heic() {
        let dir = test_tmp_dir("meta_heic_tests");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("retired_kei.heic");
        let seed = packet_with_retired_kei_fields().to_string();
        fs::write(&path, heic_with_xmp_packet(seed.as_bytes())).unwrap();
        let source = fs::read(&path).unwrap();
        assert!(has_retired_kei_fields(&read_heif_meta(&source)), "seeded");

        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(4),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC metadata update");

        let rewritten = fs::read(&path).unwrap();
        let meta = read_heif_meta(&rewritten);
        assert!(!has_retired_kei_fields(&meta));
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 4);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Old title"
        );
        assert_eq!(
            meta.property(OTHER_APP_NS, "label").unwrap().value,
            "keep me"
        );
        assert_eq!(find_mdat_bytes(&source), find_mdat_bytes(&rewritten));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn apply_metadata_heic_failure_leaves_media_bytes_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing_meta.heic");
        let original = heif_ftyp_without_meta_bytes();
        fs::write(&path, &original).unwrap();

        let error = apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
        )
        .expect_err("HEIC files without a meta box must be rejected");
        assert_layout_refusal(&error, "HEIC has no top-level meta box");
        assert_eq!(
            fs::read(&path).unwrap(),
            original,
            "rejected HEIC rewrites must leave original media bytes untouched"
        );
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "rejected HEIC rewrites must clean the metadata temp file"
        );
    }

    #[test]
    fn apply_metadata_heic_rejects_conflicting_tone_map_xmp_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conflicting_tone_map_xmp.heic");
        let original = heif::apple_tmap_conflicting_xmp_heic(
            &crate::test_helpers::minimal_tiff_with_source_gps(),
            b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF><rdf:Description xmlns:HDRGainMap='http://ns.apple.com/HDRGainMap/1.0/' HDRGainMap:HDRGainMapHeadroom='2.67'/></rdf:RDF></x:xmpmeta>",
        );
        fs::write(&path, &original).unwrap();

        let error = apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                ..MetadataWrite::default()
            },
        )
        .expect_err("another XMP packet already describes the tone map");

        assert_layout_refusal(
            &error,
            "HEIC tone-mapped image already has an XMP descriptor",
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            original,
            "conflicting XMP ownership must leave original media bytes untouched"
        );
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "a refused rewrite must clean its uniquely owned temp file"
        );
    }

    #[test]
    fn apply_metadata_heic_install_failure_leaves_original_intact_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "install_fault.heic");
        let original = fs::read(&path).unwrap();

        // Inject a failure at the exact boundary where the temp file has been
        // written, fsynced and validated, but the atomic install has not yet
        // renamed over the original.
        let install_calls = std::cell::Cell::new(0u32);
        let prepared = prepare_metadata_heif(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let result = prepared.publish_with(&path, |src, _dst, _expected, _expected_replacement| {
            install_calls.set(install_calls.get() + 1);
            assert!(src.exists(), "temp file must exist at the install boundary");
            Err(std::io::Error::other("simulated crash before publication").into())
        });

        assert!(
            result.is_err(),
            "an install failure must surface as an error"
        );
        assert_eq!(
            install_calls.get(),
            1,
            "the install boundary must be reached"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            original,
            "a crash before publication must leave the original byte-identical"
        );
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "a failure before exchange must clean its uniquely owned temp file"
        );
    }

    #[test]
    fn contract_heif_embed_rewrite_requires_stable_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "concurrent_edit.heic");
        let external = b"external edit at the install boundary";

        let prepared = prepare_metadata_heif(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let result = prepared.publish_with(&path, |src, dst, expected, expected_replacement| {
            fs::write(dst, external)?;
            crate::download::file::publish_file_if_unchanged_blocking(
                src,
                dst,
                expected,
                expected_replacement,
            )
        });

        let error = result.expect_err("a concurrent edit must block HEIC publication");
        assert!(
            crate::download::file::classify_conditional_publish_error(&error).target_changed,
            "the caller must preserve checksum evidence for a concurrent edit"
        );
        let error_chain = format!("{error:#}");
        assert!(
            error_chain.contains("changed since kei last checked it"),
            "{error_chain}"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            external,
            "a concurrent edit must not be overwritten by the stale HEIC rewrite"
        );
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "a refused pre-exchange publication must clean its uniquely owned temp file"
        );
    }

    #[test]
    fn apply_metadata_heic_refuses_temp_changed_after_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "changed_temp.heic");
        let original = fs::read(&path).unwrap();

        let prepared = prepare_metadata_heif(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let error = prepared
            .publish_with(&path, |src, dst, expected, expected_replacement| {
                fs::write(src, b"unapproved temporary bytes")?;
                crate::download::file::publish_file_if_unchanged_blocking(
                    src,
                    dst,
                    expected,
                    expected_replacement,
                )
            })
            .expect_err("temporary bytes changed after validation must not be published");

        assert_eq!(fs::read(&path).unwrap(), original);
        let retained = embed_temp_entries(dir.path(), ".meta-tmp");
        assert_eq!(retained.len(), 1);
        let disposition = crate::download::file::classify_conditional_publish_error(&error);
        assert!(disposition.retained_paths.contains(&retained[0]));
        fs::remove_file(&retained[0]).unwrap();
    }

    #[test]
    fn apply_metadata_heic_refuses_change_after_approved_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "changed_before_read.heic");
        let original = fs::read(&path).unwrap();
        let approved = fingerprint_bytes(&original).unwrap();
        let changed = heic_with_xmp_packet(
            &build_xmp_packet(&MetadataWrite {
                title: Some("External edit".into()),
                ..MetadataWrite::default()
            })
            .unwrap(),
        );
        fs::write(&path, &changed).unwrap();

        let error = apply_metadata_with_expected_fingerprint(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            approved,
        )
        .expect_err("bytes changed after retry approval must not be rewritten");

        assert!(crate::download::file::classify_conditional_publish_error(&error).target_changed);
        assert_eq!(fs::read(&path).unwrap(), changed);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[test]
    fn apply_metadata_heic_refuses_format_change_after_approved_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "changed_format.heic");
        let approved = fingerprint_bytes(&fs::read(&path).unwrap()).unwrap();
        let changed = minimal_jpeg();
        fs::write(&path, &changed).unwrap();

        let error = apply_metadata_with_expected_fingerprint(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            approved,
        )
        .expect_err("a format change after retry approval must not be rewritten");

        assert!(crate::download::file::classify_conditional_publish_error(&error).target_changed);
        assert_eq!(fs::read(&path).unwrap(), changed);
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[test]
    fn apply_metadata_heic_temp_preserves_readonly_permission() {
        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "readonly.heic");
        let original_permissions = fs::metadata(&path).unwrap().permissions();
        let mut readonly_permissions = original_permissions.clone();
        readonly_permissions.set_readonly(true);
        fs::set_permissions(&path, readonly_permissions).unwrap();

        let prepared = prepare_metadata_heif(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
            ".meta-tmp",
            current_fingerprint(&path),
        )
        .unwrap();
        let result = prepared.publish_with(&path, |src, _dst, _expected, _expected_replacement| {
            assert!(
                fs::metadata(src).unwrap().permissions().readonly(),
                "the validated temp file must carry the source read-only permission"
            );
            Err(std::io::Error::other("stop after permission check").into())
        });

        assert!(result.is_err(), "the injected install failure must surface");
        fs::set_permissions(&path, original_permissions).unwrap();
        assert!(embed_temp_entries(dir.path(), ".meta-tmp").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn apply_metadata_heic_preserves_unix_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = fresh_heic(dir.path(), "mode.heic");
        let original_permissions = fs::metadata(&path).unwrap().permissions();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(5),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC metadata write");

        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640,
            "the installed file must preserve the source mode"
        );
        fs::set_permissions(&path, original_permissions).unwrap();
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "the mode check must not leave a temp file"
        );
    }

    #[test]
    fn apply_metadata_heic_is_idempotent_on_rewrite() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = fresh_heic(&dir, "idempotent.heic");
        let write = MetadataWrite {
            rating: Some(4),
            title: Some("Repeat".into()),
            ..MetadataWrite::default()
        };
        let original = fs::read(&path).unwrap();

        apply_metadata_with_default_suffix(&path, &write).unwrap();
        let first = fs::read(&path).unwrap();
        apply_metadata_with_default_suffix(&path, &write).unwrap();
        let second = fs::read(&path).unwrap();

        assert_ne!(
            first, original,
            "HEIC metadata write must update the XMP item"
        );
        assert_eq!(
            second, first,
            "repeated HEIC metadata writes must stay idempotent"
        );
        fs::remove_file(&path).ok();
    }

    /// Each write merges into the packet the reader resolved, so unrelated
    /// fields must survive. A shrinking packet also reuses the existing extent
    /// and pads the tail, which is the layout the post-write identity check has
    /// to tolerate.
    #[test]
    fn apply_metadata_heic_changes_one_field_without_rewriting_other_xmp() {
        let dir = test_tmp_dir("meta_heic_tests");
        let path = write_seeded_heic(
            &dir,
            "change_rating.heic",
            &MetadataWrite {
                rating: Some(5),
                title: Some("Keep this".into()),
                keywords: vec![
                    "alpha".into(),
                    "beta".into(),
                    "gamma".into(),
                    "delta".into(),
                ],
                ..MetadataWrite::default()
            },
        );
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(2),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC rating change");
        let meta = read_heif_meta(&fs::read(&path).unwrap());
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 2);
        assert_eq!(
            meta.localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Keep this"
        );
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(0),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC rating clear");
        let cleared = read_heif_meta(&fs::read(&path).unwrap());
        assert_eq!(
            cleared.property_i32(xmp_ns::XMP, "Rating").unwrap().value,
            0
        );

        let before = extract_xmp_from_heic(&fs::read(&path).unwrap()).expect("packet before");
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                keywords: vec!["alpha".into()],
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC keyword removal");
        let after = extract_xmp_from_heic(&fs::read(&path).unwrap()).expect("packet after");
        assert_eq!(
            after.len(),
            before.len(),
            "a shrinking packet must reuse the existing extent"
        );
        assert!(
            after.ends_with(b" "),
            "the reused extent must be padded to its original length"
        );
        let shrunk = read_heif_meta(&fs::read(&path).unwrap());
        assert_eq!(
            shrunk
                .localized_text(xmp_ns::DC, "title", None, "x-default")
                .unwrap()
                .0
                .value,
            "Keep this",
            "removing a keyword must not disturb the rest of the packet"
        );
        assert_eq!(
            shrunk.property_array(xmp_ns::DC, "subject").count(),
            1,
            "stale keywords must not accumulate"
        );
        fs::remove_file(&path).ok();
    }

    // ── Regression: HEIC writes must work on part-file paths (issue #552) ──
    //
    // The download pipeline writes embedded metadata onto the `<base32>.kei-tmp`
    // part file before the atomic rename to the final `.HEIC` name. Content
    // sniffing must route that extension-shadowed part file to the HEIF writer.

    #[test]
    fn apply_metadata_writes_heif_by_content_on_part_file() {
        let dir = tempfile::tempdir().unwrap();
        // Mimic the download part-file: base32-ish stem with `.kei-tmp`
        // suffix shadowing the real `.heic` extension.
        let path = dir.path().join("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA.kei-tmp");
        fs::write(&path, SAMPLE_HEIC).unwrap();
        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(4),
                title: Some("PartFile".into()),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC metadata write must succeed on .kei-tmp part file");
        let meta = read_heif_meta(&fs::read(&path).unwrap());
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 4);
        assert!(
            embed_temp_entries(dir.path(), ".meta-tmp").is_empty(),
            "extension-shadowed HEIC part files must not leave a temp file"
        );
    }

    // ── Regression: iOS 17+ HEICs with `uri ` infe items (issue #274) ──
    //
    // Apple started embedding `uri ` item-info entries (item_type="uri ",
    // item_uri_type="tag:apple.com,2023:photos/<id>") in HEICs from iOS 17.
    // The mp4-atom 0.10.1 release didn't read the trailing `item_uri_type`
    // cstr, so its strict end-check rejected every such infe entry as
    // `UnderDecode("infe")` — which surfaced to users as the metadata-embed
    // pass failing on every iOS 17+ HEIC. The fix lives on mp4-atom's `main`
    // (PR #123, 2026-01-26); kei pins past that commit. This test pins the
    // round-trip so a future bump that drops the `uri ` decoder regresses
    // visibly rather than reverting silently.

    #[test]
    fn apply_metadata_succeeds_on_heic_with_uri_infe_item() {
        use mp4_atom::{Any, DecodeMaybe, Encode, FourCC, Iinf, Iloc, ItemInfoEntry};

        // Build a HEIC variant that carries a `uri ` infe entry by parsing
        // the sample, injecting a synthetic Apple-style entry into iinf,
        // and re-serializing. This produces bytes byte-shape-identical to
        // what an iOS 17+ camera writes for the failing case.
        let mut atoms: Vec<Any> = Vec::new();
        let mut cursor: &[u8] = SAMPLE_HEIC;
        while let Some(atom) = Any::decode_maybe(&mut cursor).expect("sample HEIC must parse") {
            atoms.push(atom);
        }
        let meta = atoms
            .iter_mut()
            .find_map(|a| if let Any::Meta(m) = a { Some(m) } else { None })
            .expect("sample HEIC has a meta box");
        let iinf = meta
            .get_mut::<Iinf>()
            .expect("sample HEIC has an iinf inside meta");
        iinf.item_infos.push(ItemInfoEntry {
            item_id: 9999,
            item_protection_index: 0,
            item_type: Some(FourCC::new(b"uri ")),
            item_name: "metadata".to_string(),
            content_type: None,
            content_encoding: None,
            item_uri_type: Some("tag:apple.com,2023:photos/UNIT-TEST".to_string()),
            item_not_in_presentation: false,
        });
        let mut bytes: Vec<u8> = Vec::new();
        for atom in &atoms {
            atom.encode(&mut bytes)
                .expect("re-encode of synthetic uri-bearing HEIC must succeed");
        }

        // mp4-atom writes iloc offsets verbatim, so adding the uri entry grows
        // meta and shifts the mdat without repointing the item offsets. Repoint
        // every item at the re-encoded mdat so the fixture stays a valid HEIC
        // whose image data lives after meta, not inside it.
        let mdat_start = {
            let mut pos = 0usize;
            loop {
                let size = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
                if &bytes[pos + 4..pos + 8] == b"mdat" {
                    break pos as u64;
                }
                pos += size;
            }
        };
        let meta = atoms
            .iter_mut()
            .find_map(|a| if let Any::Meta(m) = a { Some(m) } else { None })
            .expect("sample HEIC has a meta box");
        let iloc = meta
            .get_mut::<Iloc>()
            .expect("sample HEIC has an iloc inside meta");
        let min_base = iloc
            .item_locations
            .iter()
            .map(|loc| loc.base_offset)
            .min()
            .expect("iloc has at least one item");
        let shift = (mdat_start + 8) - min_base;
        for loc in &mut iloc.item_locations {
            loc.base_offset += shift;
        }
        let mut bytes: Vec<u8> = Vec::new();
        for atom in &atoms {
            atom.encode(&mut bytes)
                .expect("re-encode of repointed uri-bearing HEIC must succeed");
        }

        let dir = test_tmp_dir("meta_heic_tests");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("uri_infe.heic");
        fs::write(&path, &bytes).unwrap();

        apply_metadata_with_default_suffix(
            &path,
            &MetadataWrite {
                rating: Some(3),
                title: Some("UriItem".into()),
                ..MetadataWrite::default()
            },
        )
        .expect("HEIC metadata write must preserve a `uri ` infe item");

        let rewritten = fs::read(&path).unwrap();
        let meta = read_heif_meta(&rewritten);
        assert_eq!(meta.property_i32(xmp_ns::XMP, "Rating").unwrap().value, 3);
        let uri_items: Vec<_> = heic_item_infos(&rewritten)
            .into_iter()
            .filter(|item| item.item_type == Some(FourCC::new(b"uri ")))
            .map(|item| (item.item_id, item.item_uri_type))
            .collect();
        assert_eq!(
            uri_items,
            [(
                9999,
                Some("tag:apple.com,2023:photos/UNIT-TEST".to_string())
            )]
        );
        heif::validate_rewrite_preserves_non_xmp_items(&bytes, &rewritten)
            .expect("HEIC image data must survive a `uri ` item update");
        fs::remove_file(&path).ok();
    }
    fn read_heif_meta(bytes: &[u8]) -> XmpMeta {
        let xmp = extract_xmp_from_heic(bytes).expect("HEIF XMP missing");
        std::str::from_utf8(&xmp)
            .expect("HEIF XMP is not UTF-8")
            .parse()
            .expect("HEIF XMP is not valid")
    }
    /// The first XMP packet in a HEIC file. Single-packet fixtures only; use
    /// [`xmp_packets_in_heic`] where several images each carry one.
    fn extract_xmp_from_heic(bytes: &[u8]) -> Option<Vec<u8>> {
        xmp_packets_in_heic(bytes)
            .into_iter()
            .next()
            .map(|(_, packet)| packet)
    }
    /// Walk a HEIC file's top-level atoms and return every XMP packet with its
    /// item ID. The write path puts XMP in a trailing `mdat`; the iloc entry is
    /// construction_method=0 with a file-absolute offset, so we slice the
    /// file bytes directly. Parsed independently of kei's own reader so a test
    /// cannot confirm the reader against itself.
    fn xmp_packets_in_heic(bytes: &[u8]) -> Vec<(u32, Vec<u8>)> {
        use mp4_atom::{Any, DecodeMaybe, FourCC, Iinf, Iloc};
        let mut cursor: &[u8] = bytes;
        while let Ok(Some(atom)) = Any::decode_maybe(&mut cursor) {
            let Any::Meta(meta) = atom else {
                continue;
            };
            let (Some(iinf), Some(iloc)) = (meta.get::<Iinf>(), meta.get::<Iloc>()) else {
                return Vec::new();
            };
            return iinf
                .item_infos
                .iter()
                .filter(|e| {
                    e.item_type == Some(FourCC::new(b"mime"))
                        && e.content_type.as_deref() == Some("application/rdf+xml")
                })
                .filter_map(|entry| {
                    let loc = iloc
                        .item_locations
                        .iter()
                        .find(|l| l.item_id == entry.item_id)?;
                    if loc.construction_method != 0 {
                        return None;
                    }
                    let extent = loc.extents.first()?;
                    let start = loc.base_offset.saturating_add(extent.offset) as usize;
                    let end = start + extent.length as usize;
                    Some((entry.item_id, bytes.get(start..end)?.to_vec()))
                })
                .collect();
        }
        Vec::new()
    }
    fn count_xmp_items_in_heic(bytes: &[u8]) -> usize {
        heic_item_infos(bytes)
            .iter()
            .filter(|e| {
                e.item_type == Some(mp4_atom::FourCC::new(b"mime"))
                    && e.content_type.as_deref() == Some("application/rdf+xml")
            })
            .count()
    }
    /// Every `iinf` entry, decoded independently of kei's own reader.
    fn heic_item_infos(bytes: &[u8]) -> Vec<mp4_atom::ItemInfoEntry> {
        use mp4_atom::{Any, DecodeMaybe, Iinf};
        let mut cursor: &[u8] = bytes;
        while let Ok(Some(atom)) = Any::decode_maybe(&mut cursor) {
            if let Any::Meta(meta) = atom
                && let Some(iinf) = meta.get::<Iinf>()
            {
                return iinf.item_infos.clone();
            }
        }
        Vec::new()
    }
    /// `error` is the layout refusal `expected`, which is not retried.
    fn assert_layout_refusal(error: &anyhow::Error, expected: &str) {
        let shown = format!("{error:#}");
        assert!(
            shown.ends_with(&format!("into this HEIC file: {expected}")),
            "{shown}"
        );
        assert!(super::super::is_lasting_refusal(error), "{error:#}");
    }
    /// Locate the raw `mdat` box payload bytes in a HEIC file. Used to prove
    /// that the image data didn't change when we modified metadata.
    fn find_mdat_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
        // `mdat` is one of the atoms the `mp4-atom::Any` decoder recognises.
        use mp4_atom::{Any, DecodeMaybe, Encode};
        let mut cursor: &[u8] = bytes;
        while let Ok(Some(atom)) = Any::decode_maybe(&mut cursor) {
            if let Any::Mdat(_) = &atom {
                // Re-encode so the test compares the full box bytes (header + body).
                let mut buf = Vec::new();
                atom.encode(&mut buf).ok()?;
                return Some(buf);
            }
        }
        None
    }
}

#[cfg(test)]
mod streaming_failure_tests {
    use super::{AFTER_STREAM_WRITE, prepare_metadata_heif};
    use crate::download::metadata::MetadataWrite;
    use crate::download::metadata::test_support::current_fingerprint;
    use crate::download::metadata::test_support::embed_temp_entries;
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn source_mutation_during_streaming_is_input_changed_and_owned_temp_is_cleaned() {
        for append in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("synthetic.heic");
            let bytes = crate::download::heif::apple_multi_exif_heic(
                &crate::test_helpers::minimal_tiff_with_source_gps(),
            );
            std::fs::write(&path, &bytes).unwrap();
            AFTER_STREAM_WRITE.with(|hook| {
                *hook.borrow_mut() = Some(Box::new(move |source, _temp| {
                    let mut file = std::fs::OpenOptions::new()
                        .write(true)
                        .open(source)
                        .unwrap();
                    if append {
                        file.seek(SeekFrom::End(0)).unwrap();
                    } else {
                        // Overwrite the final protected auxiliary Exif payload.
                        // This makes preservation validation fail before success.
                        file.seek(SeekFrom::End(-1)).unwrap();
                    }
                    file.write_all(b"changed concurrently").unwrap();
                }));
            });
            let error = prepare_metadata_heif(
                &path,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
                ".meta-tmp",
                current_fingerprint(&path),
            )
            .err()
            .expect("source drift must refuse preparation");
            assert!(
                crate::download::file::classify_conditional_publish_error(&error).target_changed,
                "the pipeline must abort .part publication for {error:#}"
            );
            assert!(
                std::fs::read(&path)
                    .unwrap()
                    .ends_with(b"changed concurrently")
            );
            assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
        }
    }

    #[test]
    fn corrupt_streamed_output_is_refused_and_owned_temp_is_cleaned() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("synthetic.heic");
        let bytes = crate::download::heif::apple_multi_exif_heic(
            &crate::test_helpers::minimal_tiff_with_source_gps(),
        );
        std::fs::write(&path, &bytes).unwrap();
        AFTER_STREAM_WRITE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|_source, temp| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(temp)
                    .unwrap()
                    .set_len(12)
                    .unwrap();
            }));
        });
        assert!(
            prepare_metadata_heif(
                &path,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
                ".meta-tmp",
                current_fingerprint(&path)
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
        // Failed validation releases admission for a successful retry.
        drop(
            prepare_metadata_heif(
                &path,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
                ".meta-tmp",
                current_fingerprint(&path),
            )
            .unwrap(),
        );
        assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
    }
    #[test]
    fn panicked_preparation_releases_admission_and_owned_temporary_output() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("synthetic.heic");
        let bytes = crate::download::heif::apple_multi_exif_heic(
            &crate::test_helpers::minimal_tiff_with_source_gps(),
        );
        std::fs::write(&path, &bytes).unwrap();
        AFTER_STREAM_WRITE.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|_, _| panic!("injected preparation panic")));
        });
        let panicked = std::panic::catch_unwind(|| {
            let _ = prepare_metadata_heif(
                &path,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
                ".meta-tmp",
                current_fingerprint(&path),
            );
        });
        assert!(panicked.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
        drop(
            prepare_metadata_heif(
                &path,
                &MetadataWrite {
                    rating: Some(4),
                    ..MetadataWrite::default()
                },
                ".meta-tmp",
                current_fingerprint(&path),
            )
            .unwrap(),
        );
        assert!(embed_temp_entries(directory.path(), ".meta-tmp").is_empty());
    }
}

/// One Exif item selection rule for HEIF: the source GPS read, the probe and
/// the capture-time writer all use the item that describes the primary image.
#[cfg(test)]
mod exif_selection_tests {
    use super::prepare_metadata_heif;
    use crate::download::heif::{self, heic_with_exif_items, ref_box};
    use crate::download::metadata::MetadataWrite;
    use crate::download::metadata::probe::{HeifNativeCaptureTime, probe_exif};
    use crate::download::metadata::source_gps::read_source_gps;
    use crate::test_helpers::ur64;
    use little_exif::exif_tag::ExifTag;
    use little_exif::filetype::FileExtension;
    use little_exif::metadata::Metadata;

    /// Item 1 is the primary image and item 4 an auxiliary image.
    fn exif_payload(datetime: &str, offset: &str, gps_date: &str, speed: u32) -> Vec<u8> {
        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::DateTimeOriginal(datetime.into()));
        metadata.set_tag(ExifTag::OffsetTimeOriginal(offset.into()));
        metadata.set_tag(ExifTag::GPSDateStamp(gps_date.into()));
        metadata.set_tag(ExifTag::GPSTimeStamp(vec![
            ur64(10, 1),
            ur64(20, 1),
            ur64(30, 1),
        ]));
        metadata.set_tag(ExifTag::GPSSpeedRef("K".into()));
        metadata.set_tag(ExifTag::GPSSpeed(vec![ur64(speed, 1)]));
        metadata.as_u8_vec(FileExtension::HEIF).unwrap()
    }

    fn fingerprint(path: &std::path::Path) -> crate::download::file::ExistingFileFingerprint {
        let mut file = std::fs::File::open(path).unwrap();
        super::super::prepared::fingerprint_open_file(&mut file, path).unwrap()
    }

    fn capture_repair() -> MetadataWrite {
        MetadataWrite {
            datetime: Some("2024:06:15 10:00:00".into()),
            offset_time_original: Some("+11:00".into()),
            require_native_heif_capture_time: true,
            rating: Some(5),
            ..MetadataWrite::default()
        }
    }

    fn present_capture(probe: &crate::download::metadata::ExifProbe) -> Option<(String, String)> {
        match &probe.native_heif_capture_time {
            HeifNativeCaptureTime::Present {
                datetime_original: Some(datetime),
                offset_time_original: Some(offset),
                ..
            } => Some((datetime.clone(), offset.clone())),
            _ => None,
        }
    }

    #[test]
    fn gps_probe_and_writer_use_the_primary_exif_item_among_several() {
        let primary = exif_payload("2023:09:03 09:28:14", "+03:00", "2023:09:03", 42);
        let auxiliary = exif_payload("2001:01:01 00:00:00", "+00:00", "2001:01:01", 7);
        // The auxiliary items come first and last, so neither iinf order nor
        // item id picks the primary one.
        let bytes = heic_with_exif_items(
            &[(5, &auxiliary), (6, &primary), (7, &auxiliary)],
            vec![
                ref_box(b"cdsc", 5, &[4]),
                ref_box(b"cdsc", 6, &[1]),
                ref_box(b"cdsc", 7, &[4]),
            ],
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("multi-exif.heic");
        std::fs::write(&path, &bytes).unwrap();

        let gps = read_source_gps(&path).unwrap();
        assert_eq!(gps.datetime.as_deref(), Some("2023-09-03T10:20:30Z"));
        assert_eq!(gps.speed.map(|speed| speed.numerator), Some(42));

        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            present_capture(&probe),
            Some(("2023:09:03 09:28:14".into(), "+03:00".into()))
        );

        prepare_metadata_heif(&path, &capture_repair(), ".meta-tmp", fingerprint(&path))
            .unwrap()
            .publish(&path)
            .unwrap();
        let repaired = probe_exif(&path).unwrap();
        assert_eq!(
            present_capture(&repaired),
            Some(("2024:06:15 10:00:00".into(), "+11:00".into()))
        );
        // The writer changed only the primary item: both auxiliary payloads
        // are still in the file, and the GPS read still finds the primary.
        let output = std::fs::read(&path).unwrap();
        let tiff = &auxiliary[4..];
        assert_eq!(
            output
                .windows(tiff.len())
                .filter(|window| *window == tiff)
                .count(),
            2
        );
        let gps = read_source_gps(&path).unwrap();
        assert_eq!(gps.speed.map(|speed| speed.numerator), Some(42));
    }

    #[test]
    fn source_gps_streams_exif_beyond_the_retained_allowance() {
        // The GPS read streams a one-extent TIFF from the file, so an Exif
        // item larger than the 8 MiB the writer may hold still yields GPS.
        let mut primary = exif_payload("2023:09:03 09:28:14", "+03:00", "2023:09:03", 42);
        primary.resize(9 * 1024 * 1024, 0);
        let bytes = heic_with_exif_items(&[(6, &primary)], vec![ref_box(b"cdsc", 6, &[1])]);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large-exif.heic");
        std::fs::write(&path, &bytes).unwrap();

        let (gps, heap) =
            crate::test_helpers::allocation::measure_heap_high_water(|| read_source_gps(&path));
        let gps = gps.unwrap();
        assert_eq!(gps.speed.map(|speed| speed.numerator), Some(42));
        assert!(heap.largest_allocation < 1024 * 1024, "{heap:?}");
    }

    /// An iPhone HDR photo's EXIF also describes the photo's HDR
    /// version, and #1352: little_exif rejects some photos' EXIF. Both are
    /// repaired, and only the date and time zone change in the EXIF.
    #[test]
    fn capture_repair_fixes_hdr_photos_and_exif_little_exif_rejects() {
        let directory = tempfile::tempdir().unwrap();
        for (name, bytes) in [
            (
                "hdr.heic",
                include_bytes!("../../../tests/data/media/icloud-still.heic").to_vec(),
            ),
            ("short-scene-type.heic", heif::heic_with_short_scene_type()),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, &bytes).unwrap();
            let read_exif = || {
                let mut file = std::fs::File::open(&path).unwrap();
                let len = file.metadata().unwrap().len();
                let layout = heif::FileLayout::read(&mut file, len).unwrap();
                let time = layout.capture_time(&mut file).unwrap().unwrap();
                (layout.tiff(&mut file).unwrap().unwrap(), time)
            };
            let (before, old) = read_exif();
            let subseconds = old.subseconds_original.map(|_| "123".to_owned());

            prepare_metadata_heif(
                &path,
                &MetadataWrite {
                    datetime_subseconds: subseconds.clone(),
                    ..capture_repair()
                },
                ".meta-tmp",
                fingerprint(&path),
            )
            .unwrap()
            .publish(&path)
            .unwrap();

            let (after, new) = read_exif();
            assert_eq!(
                present_capture(&probe_exif(&path).unwrap()),
                Some(("2024:06:15 10:00:00".into(), "+11:00".into())),
                "{name}"
            );
            assert_eq!(new.subseconds_original, subseconds, "{name}");
            assert_eq!(before.len(), after.len(), "{name}");
            let changed = before.iter().zip(&after).filter(|(a, b)| a != b).count();
            assert!(
                changed <= 19 + 6 + 3,
                "{name}: {changed} EXIF bytes changed"
            );
        }
    }

    /// #1352: the probe tells EXIF only little_exif rejects, whose capture
    /// time kei's own reader still finds, from EXIF kei cannot read at all.
    #[test]
    fn probe_tells_a_little_exif_rejection_from_unreadable_exif() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("short-scene-type.heic");
        std::fs::write(&path, heif::heic_with_short_scene_type()).unwrap();
        let probe = probe_exif(&path).unwrap();
        assert_eq!(
            probe.heif_exif_rejected,
            Some(crate::download::metadata::probe::RejectedHeifExif {
                has_capture_date: true,
                has_location: false,
            })
        );
        assert!(
            probe.has_gps,
            "no location is added beside EXIF kei cannot read"
        );
    }

    #[test]
    fn gps_probe_and_writer_refuse_ambiguous_primary_exif() {
        let first = exif_payload("2023:09:03 09:28:14", "+03:00", "2023:09:03", 42);
        let second = exif_payload("2001:01:01 00:00:00", "+00:00", "2001:01:01", 7);
        let bytes = heic_with_exif_items(
            &[(5, &first), (6, &second)],
            vec![ref_box(b"cdsc", 5, &[1]), ref_box(b"cdsc", 6, &[1])],
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ambiguous-exif.heic");
        std::fs::write(&path, &bytes).unwrap();

        assert_eq!(read_source_gps(&path).unwrap(), Default::default());
        assert!(matches!(
            probe_exif(&path).unwrap().native_heif_capture_time,
            HeifNativeCaptureTime::Unreadable
        ));
        let error =
            prepare_metadata_heif(&path, &capture_repair(), ".meta-tmp", fingerprint(&path))
                .err()
                .expect("ambiguous Exif must refuse capture repair");
        assert!(heif::classify_heif_layout_refusal(&error), "{error:#}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}
