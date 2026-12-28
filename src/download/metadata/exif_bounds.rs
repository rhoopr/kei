//! Checks an EXIF block before little_exif decodes it.
//!
//! little_exif 0.6 trusts the sizes and offsets in a file's EXIF directories.
//! It allocates a value's byte count before checking that the bytes are
//! there, so one entry can ask for 4 GiB. It follows a directory link that
//! points back to an earlier directory forever, and panics when one
//! directory names the same sub-directory twice or when a GPS byte value is
//! stored in a form it cannot convert. Photos come from iCloud,
//! where any file can be damaged, so every decode goes through
//! [`decode_native`], which walks the directories first the way little_exif
//! does and refuses a block that would do any of that. A refused block is
//! reported as one little_exif cannot read, so callers treat it as they
//! already treat an unreadable EXIF block (#1352). A panic the walk does
//! not foresee is reported the same way.
//!
//! The walk finds the block as little_exif does: a TIFF file is the block,
//! a JPEG's block is its first APP1 segment, and a PNG's is its first
//! `eXIf` chunk. A PNG whose EXIF is in a text chunk is passed on unchecked.

use little_exif::filetype::FileExtension;
use little_exif::metadata::Metadata;
use std::collections::HashSet;

/// Decode the native EXIF block in `bytes`, refusing one that would make
/// little_exif allocate more than the file holds, loop or panic.
#[allow(
    clippy::ptr_arg,
    reason = "little_exif reads a &Vec<u8>; taking a slice would copy the whole file"
)]
pub(super) fn decode_native(
    bytes: &Vec<u8>,
    file_type: FileExtension,
) -> std::io::Result<Metadata> {
    if let Some(problem) = exif_block(bytes, file_type).and_then(check_block) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            problem,
        ));
    }
    // little_exif also asserts on some values it converts. The walk does not
    // follow every conversion, so a panic left is an unreadable block too.
    std::panic::catch_unwind(|| Metadata::new_from_vec(bytes, file_type)).unwrap_or_else(|_| {
        Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "little_exif stopped on a value it cannot convert",
        ))
    })
}

/// The bytes little_exif decodes as the EXIF block, where kei can find them.
fn exif_block(bytes: &[u8], file_type: FileExtension) -> Option<&[u8]> {
    match file_type {
        FileExtension::TIFF => Some(bytes),
        FileExtension::JPEG => jpeg_app1(bytes),
        FileExtension::PNG { .. } => png_exif(bytes),
        _ => None,
    }
}

/// The payload of the first APP1 segment, found the way little_exif walks a
/// JPEG: byte by byte, skipping each segment and the image data after a
/// start-of-scan marker.
fn jpeg_app1(bytes: &[u8]) -> Option<&[u8]> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut at = 2_usize;
    let mut marker_prefix = false;
    loop {
        let byte = *bytes.get(at)?;
        at += 1;
        if !marker_prefix {
            marker_prefix = byte == 0xFF;
            continue;
        }
        marker_prefix = false;
        if byte == 0xD9 {
            return None;
        }
        let length = usize::from(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        at += 2;
        let remaining = length.checked_sub(2)?;
        match byte {
            0xE1 => return bytes.get(at..at + remaining),
            0xDA => {
                at += remaining;
                // The image data ends at a marker that is not a restart
                // marker or a stuffed 0xFF 0x00.
                let mut previous = false;
                loop {
                    let byte = *bytes.get(at)?;
                    at += 1;
                    if previous {
                        if !matches!(byte, 0xD0..=0xD7 | 0x00) {
                            at -= 2;
                            break;
                        }
                        previous = false;
                    } else {
                        previous = byte == 0xFF;
                    }
                }
            }
            _ => at += remaining,
        }
    }
}

/// The data of a PNG's first `eXIf` chunk, unless a text chunk little_exif
/// would read instead comes first.
fn png_exif(bytes: &[u8]) -> Option<&[u8]> {
    const RAW_PROFILE: &[u8] = b"Raw profile type exif";
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    loop {
        let length = usize::try_from(u32::from_be_bytes(rest.get(..4)?.try_into().ok()?)).ok()?;
        let kind = rest.get(4..8)?;
        let data = rest.get(8..8_usize.checked_add(length)?)?;
        match kind {
            b"eXIf" => return Some(data),
            b"tEXt" | b"zTXt" | b"iTXt" if data.starts_with(RAW_PROFILE) => return None,
            _ => {}
        }
        rest = rest.get(length.checked_add(12)?..)?;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Group {
    Generic,
    Exif,
    Gps,
    Interop,
}

/// Why little_exif must not decode a block.
type Refusal = &'static str;

/// How a directory ends, as little_exif decodes it.
enum Step {
    /// It links to the next generic directory.
    Next(u32),
    /// The walk ends here without an error.
    End,
    /// little_exif fails here on its own, before reading anything unsafe.
    Fails,
}

/// Why little_exif must not decode `block`, if it must not.
fn check_block(block: &[u8]) -> Option<Refusal> {
    let tiff = block.strip_prefix(b"Exif\0\0").unwrap_or(block);
    let big_endian = match tiff.get(..4)? {
        b"II*\0" => false,
        b"MM\0*" => true,
        _ => return None,
    };
    let mut walk = Walk {
        tiff,
        big_endian,
        offsets: HashSet::new(),
        directories: HashSet::new(),
    };
    let mut next = walk.u32_at(4)?;
    let mut number = 0_u32;
    loop {
        match walk.directory(next, Group::Generic, number) {
            Ok(Step::Next(link)) => next = link,
            Ok(Step::End | Step::Fails) => return None,
            Err(refusal) => return Some(refusal),
        }
        number = number.checked_add(1)?;
    }
}

struct Walk<'a> {
    tiff: &'a [u8],
    big_endian: bool,
    /// Every directory offset entered: a second visit loops or recurses.
    offsets: HashSet<usize>,
    /// The group and generic number of every directory little_exif keeps:
    /// it panics on a repeat.
    directories: HashSet<(Group, u32)>,
}

impl Walk<'_> {
    fn u16_at(&self, at: usize) -> Option<u16> {
        self.read_u16(self.tiff.get(at..at.checked_add(2)?)?)
    }

    /// A 2-byte value; anything else is not one.
    fn read_u16(&self, bytes: &[u8]) -> Option<u16> {
        let bytes: [u8; 2] = bytes.try_into().ok()?;
        Some(if self.big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    }

    fn u32_at(&self, at: usize) -> Option<u32> {
        self.read_u32(self.tiff.get(at..at.checked_add(4)?)?)
    }

    /// A 4-byte value; anything else is not one.
    fn read_u32(&self, bytes: &[u8]) -> Option<u32> {
        let bytes: [u8; 4] = bytes.try_into().ok()?;
        Some(if self.big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    }

    /// Refuse a value of more `bytes` than the file holds: little_exif would
    /// allocate them all.
    fn check_size(&self, bytes: u32) -> Result<(), Refusal> {
        if usize::try_from(bytes).unwrap_or(usize::MAX) > self.tiff.len() {
            return Err("an EXIF value claims more bytes than the file holds");
        }
        Ok(())
    }

    /// Walk the directory at `offset` in the order little_exif decodes it:
    /// each entry, recursing into a sub-directory where one is named, then
    /// the strips and thumbnail.
    fn directory(&mut self, offset: u32, group: Group, number: u32) -> Result<Step, Refusal> {
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        // little_exif reads nothing from a directory with fewer than 6
        // bytes left, and fails on one whose entries run past the end.
        if self.tiff.len().saturating_sub(start) < 6 {
            return Ok(Step::End);
        }
        if !self.offsets.insert(start) {
            return Err("the EXIF directories link back to themselves");
        }
        let Some(count) = self.u16_at(start) else {
            return Ok(Step::Fails);
        };
        let entries_end = start + 2 + 12 * usize::from(count);
        if entries_end + 4 > self.tiff.len() {
            return Ok(Step::Fails);
        }
        let (mut strip_offsets, mut strip_lengths) = (None, None);
        let (mut thumbnail_offsets, mut thumbnail_lengths) = (None, None);
        for entry in (start + 2..entries_end).step_by(12) {
            let (Some(tag), Some(format), Some(components)) = (
                self.u16_at(entry),
                self.u16_at(entry + 2),
                self.u32_at(entry + 4),
            ) else {
                return Ok(Step::Fails);
            };
            let size: u32 = match format {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 => 4,
                5 | 10 | 12 => 8,
                _ => return Ok(Step::Fails),
            };
            let Some(byte_count) = size.checked_mul(components) else {
                return Ok(Step::Fails);
            };
            let value = if byte_count > 4 {
                // little_exif allocates the value before it reads it.
                self.check_size(byte_count)?;
                let at = self.u32_at(entry + 8).map_or(usize::MAX, |at| at as usize);
                let Some(value) = self.tiff.get(at..at.saturating_add(byte_count as usize)) else {
                    return Ok(Step::Fails);
                };
                value
            } else {
                let Some(value) = self.tiff.get(entry + 8..entry + 8 + byte_count as usize) else {
                    return Ok(Step::Fails);
                };
                value
            };
            let sub_group = match (tag, group) {
                (0x8769, Group::Generic) => Some(Group::Exif),
                (0x8825, Group::Generic) => Some(Group::Gps),
                (0xA005, Group::Exif) => Some(Group::Interop),
                _ => None,
            };
            if let Some(sub_group) = sub_group {
                let Some(link) = self.read_u32(value) else {
                    return Ok(Step::Fails);
                };
                // A sub-directory's own link is not followed.
                if let Step::Fails = self.directory(link, sub_group, number)? {
                    return Ok(Step::Fails);
                }
                continue;
            }
            // GPSVersionID and GPSAltitudeRef are the only tags little_exif
            // expects as bytes. It asserts that a 16-bit value fits in one,
            // and reads the first character of a text GPSAltitudeRef.
            if group == Group::Gps && matches!(tag, 0x0000 | 0x0005) {
                let too_big = format == 3
                    && value
                        .chunks_exact(2)
                        .filter_map(|bytes| self.read_u16(bytes))
                        .any(|number| number > 0xFF);
                if too_big {
                    return Err("a GPS byte value is larger than a byte");
                }
                if tag == 0x0005 && format == 2 && value.is_empty() {
                    return Err("the GPS altitude reference is empty text");
                }
            }
            let slot = match tag {
                0x0111 => &mut strip_offsets,
                0x0117 => &mut strip_lengths,
                0x0201 => &mut thumbnail_offsets,
                0x0202 => &mut thumbnail_lengths,
                _ => continue,
            };
            // little_exif reads these as unsigned integers and fails on any
            // other format.
            let numbers: Vec<u32> = match format {
                1 => value.iter().map(|byte| u32::from(*byte)).collect(),
                3 => value
                    .chunks_exact(2)
                    .filter_map(|bytes| self.read_u16(bytes))
                    .map(u32::from)
                    .collect(),
                4 => value
                    .chunks_exact(4)
                    .filter_map(|bytes| self.read_u32(bytes))
                    .collect(),
                _ => return Ok(Step::Fails),
            };
            *slot = Some(numbers);
        }
        // little_exif copies each strip, and a lone thumbnail, out of the
        // block.
        if let (Some(offsets), Some(lengths)) = (strip_offsets, strip_lengths) {
            for length in lengths.into_iter().take(offsets.len()) {
                self.check_size(length)?;
            }
        }
        if let (Some(offsets), Some(lengths)) = (thumbnail_offsets, thumbnail_lengths)
            && let ([_], [length]) = (&offsets[..], &lengths[..])
        {
            self.check_size(*length)?;
        }
        if !self.directories.insert((group, number)) {
            return Err("an EXIF directory names the same sub-directory twice");
        }
        Ok(self
            .u32_at(entries_end)
            .filter(|link| *link != 0)
            .map_or(Step::End, Step::Next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A little-endian TIFF block: a header, then IFD0 at offset 8 with
    /// `entries`, then a zero link, then `tail`.
    fn tiff(entries: &[[u8; 12]], tail: &[u8]) -> Vec<u8> {
        let mut bytes = b"II*\0\x08\0\0\0".to_vec();
        bytes.extend((entries.len() as u16).to_le_bytes());
        for entry in entries {
            bytes.extend(entry);
        }
        bytes.extend([0; 4]);
        bytes.extend(tail);
        bytes
    }

    fn entry(tag: u16, format: u16, count: u32, value: u32) -> [u8; 12] {
        let mut entry = [0; 12];
        entry[..2].copy_from_slice(&tag.to_le_bytes());
        entry[2..4].copy_from_slice(&format.to_le_bytes());
        entry[4..8].copy_from_slice(&count.to_le_bytes());
        entry[8..].copy_from_slice(&value.to_le_bytes());
        entry
    }

    #[test]
    fn a_well_formed_block_is_decoded() {
        // ImageDescription, ASCII, 8 bytes at offset 26.
        let bytes = tiff(&[entry(0x010E, 2, 8, 26)], b"a title\0");
        assert_eq!(check_block(&bytes), None);
        assert!(decode_native(&bytes, FileExtension::TIFF).is_ok());
    }

    #[test]
    fn a_value_larger_than_the_file_is_refused_before_little_exif_allocates_it() {
        // An UNDEFINED value of almost 4 GiB.
        let bytes = tiff(&[entry(0x927C, 7, 0xE800_0000, 26)], &[]);
        let error = decode_native(&bytes, FileExtension::TIFF).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(
            error.to_string().contains("more bytes than the file holds"),
            "{error}"
        );
    }

    #[test]
    fn a_directory_that_links_to_itself_is_refused() {
        let mut bytes = tiff(&[], &[]);
        // IFD0's link points back to IFD0.
        let link = bytes.len() - 4;
        bytes[link..].copy_from_slice(&8_u32.to_le_bytes());
        assert_eq!(
            check_block(&bytes),
            Some("the EXIF directories link back to themselves")
        );
    }

    #[test]
    fn a_sub_directory_named_twice_is_refused() {
        // Two Exif sub-directory links in IFD0, to two empty directories.
        let bytes = tiff(
            &[entry(0x8769, 4, 1, 38), entry(0x8769, 4, 1, 44)],
            &[0; 12],
        );
        assert_eq!(
            check_block(&bytes),
            Some("an EXIF directory names the same sub-directory twice")
        );
    }

    /// A block whose GPS directory holds only `gps_entry`.
    fn gps_block(gps_entry: [u8; 12]) -> Vec<u8> {
        let mut gps = 1_u16.to_le_bytes().to_vec();
        gps.extend(gps_entry);
        gps.extend([0; 4]);
        tiff(&[entry(0x8825, 4, 1, 26)], &gps)
    }

    #[test]
    fn a_gps_byte_value_little_exif_cannot_convert_is_refused() {
        // GPSVersionID and GPSAltitudeRef as SHORT, GPSAltitudeRef as ASCII.
        for (gps_entry, refusal) in [
            (
                entry(0x0000, 3, 1, 0xFFFF),
                "a GPS byte value is larger than a byte",
            ),
            (
                entry(0x0000, 3, 2, 0x0100_0002),
                "a GPS byte value is larger than a byte",
            ),
            (
                entry(0x0005, 3, 1, 0x0100),
                "a GPS byte value is larger than a byte",
            ),
            (
                entry(0x0005, 2, 0, 0),
                "the GPS altitude reference is empty text",
            ),
        ] {
            assert_eq!(check_block(&gps_block(gps_entry)), Some(refusal));
        }
    }

    #[test]
    fn a_gps_byte_value_little_exif_can_convert_is_decoded() {
        for gps_entry in [
            entry(0x0000, 1, 4, 0x0000_0302),
            entry(0x0000, 3, 2, 0x00FF_0002),
            entry(0x0005, 3, 1, 1),
            entry(0x0005, 2, 2, u32::from(b'1')),
        ] {
            let bytes = gps_block(gps_entry);
            assert_eq!(check_block(&bytes), None);
            assert!(decode_native(&bytes, FileExtension::TIFF).is_ok());
        }
    }

    #[test]
    fn the_jpeg_block_is_the_first_app1_segment() {
        let block = tiff(&[entry(0x927C, 7, 0xE800_0000, 26)], &[]);
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xE1];
        jpeg.extend(((block.len() + 8) as u16).to_be_bytes());
        jpeg.extend(b"Exif\0\0");
        jpeg.extend(&block);
        jpeg.extend([0xFF, 0xD9]);
        assert_eq!(
            exif_block(&jpeg, FileExtension::JPEG).map(<[u8]>::len),
            Some(block.len() + 6)
        );
        let error = decode_native(&jpeg, FileExtension::JPEG).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(
            error.to_string().contains("more bytes than the file holds"),
            "{error}"
        );
    }

    #[test]
    fn the_png_block_is_the_first_exif_chunk() {
        let block = tiff(&[], &[]);
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend((block.len() as u32).to_be_bytes());
        png.extend(b"eXIf");
        png.extend(&block);
        png.extend([0; 4]);
        let found = exif_block(
            &png,
            FileExtension::PNG {
                as_zTXt_chunk: false,
            },
        );
        assert_eq!(found, Some(&block[..]));
    }

    #[test]
    fn the_fuzzed_tiff_that_asked_for_4_gib_is_refused() {
        // fuzz/seeds/tiff_rewrite/regression-exif-oom.tif: an entry in the
        // second directory claims 3.9 GB.
        let bytes = vec![
            0x4d, 0x4d, 0x00, 0x2a, 0x00, 0x00, 0x00, 0x08, 0x00, 0x09, 0x01, 0x00, 0x00, 0x03,
            0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x01, 0x01, 0x00, 0x03, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x01, 0x02, 0x00, 0x03, 0x74, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00, 0x00, 0x01, 0x00, 0x00, 0xcf, 0xc1,
            0x07, 0x00, 0x50, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00,
            0x80, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x01, 0x02, 0x00, 0x03, 0x00,
            0x00, 0x00, 0xcf, 0xc1, 0x07, 0x00, 0x50, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02,
            0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x80,
        ];
        assert_eq!(
            check_block(&bytes),
            Some("an EXIF value claims more bytes than the file holds")
        );
    }
}
