//! Native Exif extraction and in-place TIFF capture timestamp repair.

use super::{ExifCaptureTime, HeifError, invalid_layout};
use std::ops::Range;

#[derive(Clone, Copy)]
enum TiffEndian {
    Little,
    Big,
}

#[derive(Clone, Copy)]
struct TiffEntry {
    start: usize,
    tag: u16,
    field_type: u16,
    count: u32,
    value_or_offset: u32,
}

fn tiff_u16_at(bytes: &[u8], offset: usize, endian: TiffEndian) -> Result<u16, HeifError> {
    let value = bytes
        .get(offset..offset.saturating_add(2))
        .ok_or_else(|| invalid_layout("TIFF field is truncated"))?
        .try_into()
        .map_err(|_| invalid_layout("TIFF field is invalid"))?;
    Ok(match endian {
        TiffEndian::Little => u16::from_le_bytes(value),
        TiffEndian::Big => u16::from_be_bytes(value),
    })
}

fn tiff_u32_at(bytes: &[u8], offset: usize, endian: TiffEndian) -> Result<u32, HeifError> {
    let value = bytes
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| invalid_layout("TIFF field is truncated"))?
        .try_into()
        .map_err(|_| invalid_layout("TIFF field is invalid"))?;
    Ok(match endian {
        TiffEndian::Little => u32::from_le_bytes(value),
        TiffEndian::Big => u32::from_be_bytes(value),
    })
}

fn read_tiff_ifd(
    tiff: &[u8],
    ifd_offset: usize,
    endian: TiffEndian,
) -> Result<Vec<TiffEntry>, HeifError> {
    let count = usize::from(tiff_u16_at(tiff, ifd_offset, endian)?);
    let entries_start = ifd_offset
        .checked_add(2)
        .ok_or_else(|| invalid_layout("TIFF IFD offset overflows"))?;
    count
        .checked_mul(12)
        .and_then(|length| entries_start.checked_add(length))
        .and_then(|end| end.checked_add(4))
        .filter(|end| *end <= tiff.len())
        .ok_or_else(|| invalid_layout("TIFF IFD is truncated"))?;
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let start = index
            .checked_mul(12)
            .and_then(|offset| entries_start.checked_add(offset))
            .ok_or_else(|| invalid_layout("TIFF entry offset overflows"))?;
        entries.push(TiffEntry {
            start,
            tag: tiff_u16_at(tiff, start, endian)?,
            field_type: tiff_u16_at(tiff, start + 2, endian)?,
            count: tiff_u32_at(tiff, start + 4, endian)?,
            value_or_offset: tiff_u32_at(tiff, start + 8, endian)?,
        });
    }
    Ok(entries)
}

fn find_tiff_entry(
    tiff: &[u8],
    ifd_offset: usize,
    tag: u16,
    endian: TiffEndian,
) -> Result<Option<TiffEntry>, HeifError> {
    let mut found = None;
    for entry in read_tiff_ifd(tiff, ifd_offset, endian)? {
        if entry.tag != tag {
            continue;
        }
        if found.is_some() {
            return Err(invalid_layout("TIFF contains duplicate metadata tags"));
        }
        found = Some(entry);
    }
    Ok(found)
}

fn tiff_ascii_range(tiff: &[u8], entry: TiffEntry) -> Result<Range<usize>, HeifError> {
    if entry.field_type != 2 || entry.count == 0 {
        return Err(invalid_layout(
            "HEIF Exif datetime tag is not a non-empty ASCII value",
        ));
    }
    let length = usize::try_from(entry.count)
        .map_err(|_| invalid_layout("HEIF Exif datetime tag is too large"))?;
    let start = if length <= 4 {
        entry
            .start
            .checked_add(8)
            .ok_or_else(|| invalid_layout("TIFF inline value offset overflows"))?
    } else {
        usize::try_from(entry.value_or_offset)
            .map_err(|_| invalid_layout("TIFF value offset is too large"))?
    };
    let end = start
        .checked_add(length)
        .filter(|end| *end <= tiff.len())
        .ok_or_else(|| invalid_layout("HEIF Exif datetime value is truncated"))?;
    Ok(start..end)
}

fn tiff_exif_ifd(tiff: &[u8]) -> Result<(TiffEndian, Option<usize>), HeifError> {
    let endian = match tiff.get(..2) {
        Some(b"II") => TiffEndian::Little,
        Some(b"MM") => TiffEndian::Big,
        _ => return Err(invalid_layout("HEIF Exif TIFF byte order is invalid")),
    };
    if tiff_u16_at(tiff, 2, endian)? != 42 {
        return Err(invalid_layout("HEIF Exif TIFF header is invalid"));
    }
    let ifd0_offset = usize::try_from(tiff_u32_at(tiff, 4, endian)?)
        .map_err(|_| invalid_layout("HEIF Exif IFD0 offset is too large"))?;
    let Some(exif_pointer) = find_tiff_entry(tiff, ifd0_offset, 0x8769, endian)? else {
        return Ok((endian, None));
    };
    if exif_pointer.field_type != 4 || exif_pointer.count != 1 {
        return Err(invalid_layout("HEIF Exif IFD pointer is invalid"));
    }
    let exif_ifd_offset = usize::try_from(exif_pointer.value_or_offset)
        .map_err(|_| invalid_layout("HEIF Exif IFD offset is too large"))?;
    Ok((endian, Some(exif_ifd_offset)))
}

fn tiff_ascii_value(tiff: &[u8], entry: TiffEntry) -> Result<String, HeifError> {
    let range = tiff_ascii_range(tiff, entry)?;
    let value = tiff
        .get(range)
        .ok_or_else(|| invalid_layout("HEIF Exif datetime value is truncated"))?;
    let value = std::str::from_utf8(value)
        .map_err(|_| invalid_layout("HEIF Exif datetime value is not UTF-8"))?
        .trim_matches('\0')
        .trim()
        .to_string();
    Ok(value)
}

pub(super) fn extract_tiff_capture_time(tiff: &[u8]) -> Result<ExifCaptureTime, HeifError> {
    let (endian, exif_ifd_offset) = tiff_exif_ifd(tiff)?;
    let Some(exif_ifd_offset) = exif_ifd_offset else {
        return Ok(ExifCaptureTime {
            datetime_original: None,
            subseconds_original: None,
            offset_time_original: None,
        });
    };
    let datetime_original = find_tiff_entry(tiff, exif_ifd_offset, 0x9003, endian)?
        .map(|entry| tiff_ascii_value(tiff, entry))
        .transpose()?;
    let offset_time_original = find_tiff_entry(tiff, exif_ifd_offset, 0x9011, endian)?
        .map(|entry| tiff_ascii_value(tiff, entry))
        .transpose()?;
    let subseconds_original = find_tiff_entry(tiff, exif_ifd_offset, 0x9291, endian)?
        .map(|entry| tiff_ascii_value(tiff, entry))
        .transpose()?
        .filter(|value| !value.is_empty());
    Ok(ExifCaptureTime {
        datetime_original,
        subseconds_original,
        offset_time_original,
    })
}

fn replace_tiff_ascii(tiff: &mut [u8], range: Range<usize>, value: &str) -> Result<(), HeifError> {
    if !value.is_ascii() || value.as_bytes().contains(&0) || value.len() + 1 > range.len() {
        return Err(invalid_layout(
            "replacement HEIF Exif datetime does not fit its existing field",
        ));
    }
    let target = tiff
        .get_mut(range)
        .ok_or_else(|| invalid_layout("HEIF Exif datetime value is truncated"))?;
    target.fill(0);
    target
        .get_mut(..value.len())
        .ok_or_else(|| invalid_layout("HEIF Exif datetime value is truncated"))?
        .copy_from_slice(value.as_bytes());
    Ok(())
}

/// Replace an existing native capture timestamp and offset in a TIFF without
/// resizing or re-encoding it. Returns `false` when the TIFF has no native
/// `DateTimeOriginal`. A native timestamp without a safely writable paired
/// offset or requested subsecond storage is rejected so its durable marker
/// remains. Existing subseconds are cleared for whole seconds.
pub(super) fn rewrite_tiff_capture_time(
    tiff: &mut [u8],
    datetime: &str,
    offset: &str,
    subseconds: Option<&str>,
) -> Result<bool, HeifError> {
    if datetime.len() != 19
        || offset.len() != 6
        || subseconds.is_some_and(|value| {
            value.is_empty() || value.len() > 9 || !value.bytes().all(|b| b.is_ascii_digit())
        })
    {
        return Err(invalid_layout(
            "replacement HEIF Exif capture time is invalid",
        ));
    }
    let (endian, exif_ifd_offset) = tiff_exif_ifd(tiff)?;
    let Some(exif_ifd_offset) = exif_ifd_offset else {
        return Ok(false);
    };
    let Some(datetime_original) = find_tiff_entry(tiff, exif_ifd_offset, 0x9003, endian)? else {
        return Ok(false);
    };
    let offset_time_original = find_tiff_entry(tiff, exif_ifd_offset, 0x9011, endian)?
        .ok_or_else(|| invalid_layout("HEIF Exif timestamp has no writable paired offset"))?;

    let datetime_original_range = tiff_ascii_range(tiff, datetime_original)?;
    let offset_time_original_range = tiff_ascii_range(tiff, offset_time_original)?;

    let subsecond_range = find_tiff_entry(tiff, exif_ifd_offset, 0x9291, endian)?
        .map(|entry| tiff_ascii_range(tiff, entry))
        .transpose()?;
    if subsecond_range.is_none() && subseconds.is_some() {
        return Err(invalid_layout(
            "HEIF Exif timestamp has no writable paired subseconds",
        ));
    }

    replace_tiff_ascii(tiff, datetime_original_range, datetime)?;
    replace_tiff_ascii(tiff, offset_time_original_range, offset)?;
    if let Some(range) = subsecond_range {
        replace_tiff_ascii(tiff, range, subseconds.unwrap_or(""))?;
    }

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::ExifCaptureTime;
    use super::super::HeifError;
    use super::super::oracle::exif_tiff_bytes;
    use super::super::stream::FileLayout;
    use super::super::test_support::{
        HeicSpec, ItemSpec, build_heic, capture_exif_payload, heic_with_exif_items, ref_box,
    };
    use std::io::Cursor;

    // The production file-backed reader and repair patch, over in-memory
    // bytes, so these tests exercise the code that rewrites real files.
    fn extract_exif_tiff_bytes(bytes: &[u8]) -> Result<Option<Vec<u8>>, HeifError> {
        let mut source = Cursor::new(bytes);
        FileLayout::read(&mut source, bytes.len() as u64)?.tiff(&mut source)
    }

    fn extract_exif_capture_time(bytes: &[u8]) -> Result<Option<ExifCaptureTime>, HeifError> {
        let mut source = Cursor::new(bytes);
        FileLayout::read(&mut source, bytes.len() as u64)?.capture_time(&mut source)
    }

    fn rewrite_exif_capture_time(
        bytes: &[u8],
        datetime: &str,
        offset: &str,
        subseconds: Option<&str>,
    ) -> Result<Option<Vec<u8>>, HeifError> {
        let mut source = Cursor::new(bytes);
        let layout = FileLayout::read(&mut source, bytes.len() as u64)?;
        let patch = layout.capture_patch(&mut source, datetime, offset, subseconds)?;
        let mut output = Vec::new();
        layout.write(&mut source, &[patch], &mut output)?;
        Ok(Some(output))
    }

    #[test]
    fn extract_exif_capture_time_rejects_duplicate_native_tags() {
        let exif = capture_exif_payload(true);
        let input = heic_with_exif_items(&[(2, &exif)], vec![ref_box(b"cdsc", 2, &[1])]);

        assert!(
            matches!(
                extract_exif_capture_time(&input),
                Err(HeifError::InvalidLayout { reason })
                    if reason.contains("duplicate metadata tags")
            ),
            "duplicate native timestamps must be ambiguous"
        );
    }

    #[test]
    fn rewrite_exif_capture_time_changes_only_native_datetime_values() {
        use little_exif::exif_tag::ExifTag;
        use little_exif::filetype::FileExtension;
        use little_exif::metadata::Metadata;

        const OLD_DATETIME: &[u8] = b"2023:09:03 09:28:14";
        const NEW_DATETIME: &[u8] = b"2024:06:15 10:00:00";
        const OLD_OFFSET: &[u8] = b"+03:00";
        const NEW_OFFSET: &[u8] = b"+11:00";

        fn occurrences(bytes: &[u8], value: &[u8]) -> usize {
            bytes
                .windows(value.len())
                .filter(|candidate| *candidate == value)
                .count()
        }

        let input = include_bytes!("../../../tests/data/sample.heic");
        let output = rewrite_exif_capture_time(
            input,
            std::str::from_utf8(NEW_DATETIME).unwrap(),
            std::str::from_utf8(NEW_OFFSET).unwrap(),
            Some("307"),
        )
        .expect("native Exif capture time rewrite")
        .expect("sample HEIC has a native capture timestamp");
        assert_eq!(input.len(), output.len());
        assert_eq!(occurrences(&output, OLD_DATETIME), 2);
        assert_eq!(occurrences(&output, NEW_DATETIME), 1);
        assert_eq!(occurrences(&output, OLD_OFFSET), 2);
        assert_eq!(occurrences(&output, NEW_OFFSET), 1);
        let expected_changes = OLD_DATETIME
            .iter()
            .zip(NEW_DATETIME)
            .chain(OLD_OFFSET.iter().zip(NEW_OFFSET))
            .filter(|(before, after)| before != after)
            .count();
        assert_eq!(
            input
                .iter()
                .zip(&output)
                .filter(|(before, after)| before != after)
                .count(),
            expected_changes,
            "only DateTimeOriginal and OffsetTimeOriginal may change"
        );

        // Read the result back through the independent decoder.
        let tiff = exif_tiff_bytes(&output)
            .expect("rewritten HEIC item map")
            .expect("rewritten native Exif item");
        let metadata = Metadata::new_from_vec(&tiff, FileExtension::TIFF).unwrap();
        assert!(metadata
            .get_tag(&ExifTag::DateTimeOriginal(String::new()))
            .any(|tag| matches!(tag, ExifTag::DateTimeOriginal(value) if value == "2024:06:15 10:00:00")));
        assert!(
            metadata
                .get_tag(&ExifTag::OffsetTimeOriginal(String::new()))
                .any(|tag| matches!(tag, ExifTag::OffsetTimeOriginal(value) if value == "+11:00"))
        );
    }

    #[test]
    fn rewrite_exif_capture_time_updates_and_clears_inline_subseconds() {
        let input = include_bytes!("../../../tests/data/sample.heic");
        for fraction in [Some("629"), Some("007"), None] {
            let output =
                rewrite_exif_capture_time(input, "2024:06:15 10:00:00", "+11:00", fraction)
                    .unwrap()
                    .unwrap();
            let capture = extract_exif_capture_time(&output).unwrap().unwrap();
            assert_eq!(
                capture.datetime_original.as_deref(),
                Some("2024:06:15 10:00:00")
            );
            assert_eq!(capture.offset_time_original.as_deref(), Some("+11:00"));
            assert_eq!(capture.subseconds_original.as_deref(), fraction);
            assert_eq!(output.len(), input.len());
            let tiff = extract_exif_tiff_bytes(input).unwrap().unwrap();
            let (endian, ifd) = super::tiff_exif_ifd(&tiff).unwrap();
            let entry = super::find_tiff_entry(&tiff, ifd.unwrap(), 0x9291, endian)
                .unwrap()
                .unwrap();
            let range = super::tiff_ascii_range(&tiff, entry).unwrap();
            assert!(range.len() <= 4, "fixture exercises inline ASCII storage");
            let mut expected = tiff.clone();
            for (tag, value) in [
                (0x9003, "2024:06:15 10:00:00"),
                (0x9011, "+11:00"),
                (0x9291, fraction.unwrap_or("")),
            ] {
                let entry = super::find_tiff_entry(&tiff, ifd.unwrap(), tag, endian)
                    .unwrap()
                    .unwrap();
                super::replace_tiff_ascii(
                    &mut expected,
                    super::tiff_ascii_range(&tiff, entry).unwrap(),
                    value,
                )
                .unwrap();
            }
            assert_eq!(
                exif_tiff_bytes(&output).unwrap().unwrap(),
                expected,
                "no unrelated TIFF bytes may change"
            );
        }
    }

    #[test]
    fn rewrite_exif_capture_time_refuses_missing_or_short_subsecond_storage() {
        use little_exif::{exif_tag::ExifTag, filetype::FileExtension, metadata::Metadata};
        for (fraction, why) in [(None, "paired subseconds"), (Some(""), "does not fit")] {
            let mut metadata = Metadata::new();
            metadata.set_tag(ExifTag::DateTimeOriginal("2023:09:03 09:28:14".into()));
            metadata.set_tag(ExifTag::OffsetTimeOriginal("+03:00".into()));
            if let Some(value) = fraction {
                metadata.set_tag(ExifTag::SubSecTimeOriginal(value.into()));
            }
            let exif = metadata.as_u8_vec(FileExtension::HEIF).unwrap();
            let input = heic_with_exif_items(&[(2, &exif)], vec![ref_box(b"cdsc", 2, &[1])]);
            let result =
                rewrite_exif_capture_time(&input, "2024:06:15 10:00:00", "+11:00", Some("629"));
            assert!(
                matches!(result, Err(HeifError::InvalidLayout { reason }) if reason.contains(why)),
                "{why}: {result:?}"
            );
        }
    }

    #[test]
    fn rewrite_exif_capture_time_refuses_an_unpaired_native_timestamp() {
        use little_exif::exif_tag::ExifTag;
        use little_exif::filetype::FileExtension;
        use little_exif::metadata::Metadata;

        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::DateTimeOriginal("2023:09:03 09:28:14".to_string()));
        let exif = metadata.as_u8_vec(FileExtension::HEIF).unwrap();
        let input = heic_with_exif_items(&[(2, &exif)], vec![ref_box(b"cdsc", 2, &[1])]);

        let result = rewrite_exif_capture_time(&input, "2024:06:15 10:00:00", "+11:00", None);
        assert!(
            matches!(result, Err(HeifError::InvalidLayout { reason }) if reason.contains("paired offset")),
            "a timestamp without a writable native offset must remain pending"
        );
    }

    #[test]
    fn rewrite_exif_capture_time_refuses_item_offset_dependants() {
        use little_exif::exif_tag::ExifTag;
        use little_exif::filetype::FileExtension;
        use little_exif::metadata::Metadata;

        let mut metadata = Metadata::new();
        metadata.set_tag(ExifTag::DateTimeOriginal("2023:09:03 09:28:14".to_string()));
        metadata.set_tag(ExifTag::OffsetTimeOriginal("+03:00".to_string()));
        let exif = metadata.as_u8_vec(FileExtension::HEIF).unwrap();
        let input = build_heic(&HeicSpec {
            iloc_version: 1,
            offset_size: 4,
            length_size: 4,
            base_offset_size: 4,
            index_size: 0,
            primary_id: 1,
            items: vec![
                ItemSpec {
                    item_id: 1,
                    item_type: *b"hvc1",
                    infe_version: 2,
                    construction_method: 0,
                    data: (0u8..32).collect(),
                    offset: 0,
                    length: 0,
                },
                ItemSpec {
                    item_id: 2,
                    item_type: *b"Exif",
                    infe_version: 2,
                    construction_method: 0,
                    data: exif,
                    offset: 0,
                    length: 0,
                },
                ItemSpec {
                    item_id: 3,
                    item_type: *b"hvc1",
                    infe_version: 2,
                    construction_method: 2,
                    data: Vec::new(),
                    offset: 0,
                    length: 16,
                },
            ],
            idat: None,
            iref_children: vec![ref_box(b"cdsc", 2, &[1]), ref_box(b"dimg", 1, &[3])],
        });

        let result = rewrite_exif_capture_time(&input, "2024:06:15 10:00:00", "+11:00", None);
        assert!(
            matches!(result, Err(HeifError::InvalidLayout { reason }) if reason.contains("item-offset")),
            "item-offset dependants make in-place Exif repair unsafe"
        );
    }

    #[test]
    fn exif_probe_selects_item_associated_with_primary_image() {
        let spec = HeicSpec {
            iloc_version: 0,
            offset_size: 4,
            length_size: 4,
            base_offset_size: 4,
            index_size: 0,
            primary_id: 1,
            items: vec![
                ItemSpec {
                    item_id: 1,
                    item_type: *b"hvc1",
                    infe_version: 2,
                    construction_method: 0,
                    data: (0u8..32).collect(),
                    offset: 0,
                    length: 0,
                },
                ItemSpec {
                    item_id: 2,
                    item_type: *b"Exif",
                    infe_version: 2,
                    construction_method: 0,
                    data: b"\0\0\0\0MM\0*".to_vec(),
                    offset: 0,
                    length: 0,
                },
                ItemSpec {
                    item_id: 3,
                    item_type: *b"Exif",
                    infe_version: 2,
                    construction_method: 0,
                    data: b"\0\0\0\0II*\0".to_vec(),
                    offset: 0,
                    length: 0,
                },
            ],
            idat: None,
            iref_children: vec![ref_box(b"cdsc", 3, &[1])],
        };
        let input = build_heic(&spec);

        assert_eq!(
            extract_exif_tiff_bytes(&input).unwrap().as_deref(),
            Some(b"II*\0".as_slice())
        );
    }

    #[test]
    fn exif_probe_ignores_lone_item_associated_with_an_auxiliary_image() {
        let input = heic_with_exif_items(&[(2, b"\0\0\0\0MM\0*")], vec![ref_box(b"cdsc", 2, &[4])]);

        assert!(
            extract_exif_tiff_bytes(&input).unwrap().is_none(),
            "an auxiliary image's Exif item must not answer for the primary image"
        );
    }
}
