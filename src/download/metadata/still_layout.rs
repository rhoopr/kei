//! Structure checks for JPEG and TIFF metadata rewrites.
//!
//! A metadata rewrite may change only metadata. In a JPEG that is the APP1
//! (EXIF and XMP) and APP13 (IPTC) segments: every other segment before the
//! first scan, in order, and every byte from the first scan to the end of
//! the file must come through unchanged, and a Multi-Picture (MPF) segment
//! must keep its distance to the end of the file, since the offsets of the
//! images it lists count from it. In a TIFF the same chain of images must
//! remain, each with the tags that say how to decode it unchanged and the
//! same bytes in every strip, tile and JPEG thumbnail, wherever the rewrite
//! moved them. Anything else is refused before publication.

use anyhow::{Context, Result};

/// Segments before the first scan, and IFDs in a TIFF chain, past which a
/// file is refused rather than walked.
const MAX_PARTS: usize = 65_536;
/// Entries one TIFF IFD may hold.
const MAX_IFD_ENTRIES: usize = 4_096;

/// Check that `rewritten` is `source` with only metadata changed, when
/// `source` is a JPEG or TIFF. Other formats are left to their own checks.
pub(super) fn validate_rewrite(source: &[u8], rewritten: &[u8]) -> Result<()> {
    if !checks(source) {
        Ok(())
    } else if is_jpeg(source) {
        validate_jpeg(source, rewritten)
    } else {
        validate_tiff(source, rewritten)
    }
}

/// Whether [`validate_rewrite`] checks a file that starts with `head`
/// (at least its first 4 bytes): a JPEG or a TIFF.
pub(super) fn checks(head: &[u8]) -> bool {
    is_jpeg(head) || tiff_endian(head).is_some()
}

fn is_jpeg(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF])
}

/// One marker segment before the first scan: its marker and its bytes from
/// the marker's `0xFF` to the end of its payload, at `offset`.
struct Segment<'a> {
    marker: u8,
    offset: usize,
    bytes: &'a [u8],
}

impl Segment<'_> {
    /// APP1 holds EXIF and XMP, APP13 holds IPTC: the segments a metadata
    /// writer may add, change or remove.
    fn is_metadata(&self) -> bool {
        matches!(self.marker, 0xE1 | 0xED)
    }

    fn is_mpf(&self) -> bool {
        self.marker == 0xE2 && self.bytes.get(4..8) == Some(b"MPF\0")
    }
}

struct JpegLayout<'a> {
    segments: Vec<Segment<'a>>,
    /// From the first start-of-scan marker, or an end-of-image marker
    /// before any scan, to the end of the file.
    scan: &'a [u8],
}

fn parse_jpeg(bytes: &[u8]) -> Result<JpegLayout<'_>> {
    anyhow::ensure!(is_jpeg(bytes), "it does not start like a JPEG");
    let mut segments = Vec::new();
    let mut at = 2_usize;
    loop {
        anyhow::ensure!(
            segments.len() < MAX_PARTS,
            "it has more than {MAX_PARTS} segments before its image data"
        );
        anyhow::ensure!(
            bytes.get(at) == Some(&0xFF),
            "a segment at byte {at} does not start with a marker"
        );
        // Fill bytes (0xFF) may come before a marker.
        let mut marker_at = at + 1;
        while bytes.get(marker_at) == Some(&0xFF) {
            marker_at += 1;
        }
        let marker = *bytes
            .get(marker_at)
            .context("it ends before its image data")?;
        let start = marker_at - 1;
        match marker {
            // The first scan, or the end of an image with none.
            0xDA | 0xD9 => {
                let scan = bytes.get(start..).unwrap_or_default();
                return Ok(JpegLayout { segments, scan });
            }
            0x00 | 0x01 | 0xD0..=0xD8 => {
                anyhow::bail!("an unexpected marker 0xFF{marker:02X} is at byte {start}")
            }
            _ => {
                let length = bytes
                    .get(marker_at + 1..marker_at + 3)
                    .and_then(|length| <[u8; 2]>::try_from(length).ok())
                    .map(|length| usize::from(u16::from_be_bytes(length)))
                    .context("a segment header is cut off")?;
                anyhow::ensure!(length >= 2, "a segment at byte {start} has no length");
                let end = marker_at + 1 + length;
                let segment = bytes
                    .get(start..end)
                    .context("a segment runs past the end of the file")?;
                segments.push(Segment {
                    marker,
                    offset: start,
                    bytes: segment,
                });
                at = end;
            }
        }
    }
}

/// The segments that are not metadata: their bytes, whether each is a
/// Multi-Picture list, and its offset.
fn media<'a>(layout: &JpegLayout<'a>) -> Vec<(&'a [u8], bool, usize)> {
    layout
        .segments
        .iter()
        .filter(|segment| !segment.is_metadata())
        .map(|segment| (segment.bytes, segment.is_mpf(), segment.offset))
        .collect()
}

fn validate_jpeg(source: &[u8], rewritten: &[u8]) -> Result<()> {
    let before = parse_jpeg(source)
        .context("kei cannot read this JPEG's structure, so it does not write metadata into it")?;
    let after = parse_jpeg(rewritten)
        .context("Writing metadata into this photo would leave a JPEG kei cannot read")?;
    anyhow::ensure!(
        before.scan == after.scan,
        "Writing metadata into this photo would change its image data"
    );
    let (before_media, after_media) = (media(&before), media(&after));
    anyhow::ensure!(
        before_media.len() == after_media.len(),
        "Writing metadata into this photo would add or remove other parts of the file (a JPEG segment)"
    );
    for ((before_bytes, mpf, before_offset), (after_bytes, _, after_offset)) in
        before_media.into_iter().zip(after_media)
    {
        anyhow::ensure!(
            before_bytes == after_bytes,
            "Writing metadata into this photo would change other parts of the file (a JPEG segment)"
        );
        anyhow::ensure!(
            !mpf || source.len() - before_offset == rewritten.len() - after_offset,
            "Writing metadata into this photo would break the links to the other images stored in it (its MPF list)"
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Endian {
    Little,
    Big,
}

fn tiff_endian(bytes: &[u8]) -> Option<Endian> {
    match bytes.get(..4)? {
        b"II*\0" => Some(Endian::Little),
        b"MM\0*" => Some(Endian::Big),
        _ => None,
    }
}

impl Endian {
    fn u16(self, bytes: &[u8], at: usize) -> Option<u16> {
        let bytes: [u8; 2] = bytes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(match self {
            Self::Little => u16::from_le_bytes(bytes),
            Self::Big => u16::from_be_bytes(bytes),
        })
    }

    fn u32(self, bytes: &[u8], at: usize) -> Option<u32> {
        let bytes: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        })
    }
}

/// Tags that say how an image decodes, compared by value. Offsets are
/// compared through the bytes they point to (see [`DATA_TAGS`]).
const IMAGE_TAGS: &[u16] = &[
    254,   // NewSubfileType
    255,   // SubfileType
    256,   // ImageWidth
    257,   // ImageLength
    258,   // BitsPerSample
    259,   // Compression
    262,   // PhotometricInterpretation
    266,   // FillOrder
    277,   // SamplesPerPixel
    278,   // RowsPerStrip
    279,   // StripByteCounts
    284,   // PlanarConfiguration
    317,   // Predictor
    320,   // ColorMap
    322,   // TileWidth
    323,   // TileLength
    325,   // TileByteCounts
    338,   // ExtraSamples
    339,   // SampleFormat
    347,   // JPEGTables
    514,   // JPEGInterchangeFormatLength
    529,   // YCbCrCoefficients
    530,   // YCbCrSubSampling
    531,   // YCbCrPositioning
    532,   // ReferenceBlackWhite
    34675, // ICC profile
];

/// The tag listing the sub-image directories, such as a full-size image
/// beside a reduced main one.
const SUB_IFDS: u16 = 330;

/// Offset tags and the tags that give the length at each offset: strips,
/// tiles and the JPEG thumbnail.
const DATA_TAGS: &[(u16, u16)] = &[(273, 279), (324, 325), (513, 514)];

struct Entry<'a> {
    tag: u16,
    kind: u16,
    count: u32,
    /// The value's bytes, inline or where its offset points.
    value: &'a [u8],
}

fn type_size(kind: u16) -> Option<u64> {
    match kind {
        1 | 2 | 6 | 7 => Some(1),
        3 | 8 => Some(2),
        4 | 9 | 11 | 13 => Some(4),
        5 | 10 | 12 => Some(8),
        _ => None,
    }
}

/// The images of a TIFF: the main chain of image directories from the
/// header, then the chains each `SubIFDs` tag lists, in the order they are
/// listed, so a full-size image stored in a sub-IFD is checked too.
fn parse_tiff(bytes: &[u8]) -> Result<(Endian, Vec<Vec<Entry<'_>>>)> {
    let endian = tiff_endian(bytes).context("it does not start like a TIFF")?;
    let first = endian.u32(bytes, 4).context("its header is cut off")?;
    let mut ifds = Vec::new();
    let mut seen = std::collections::HashSet::new();
    parse_ifd_chain(bytes, endian, first, &mut seen, &mut ifds)?;
    let mut index = 0;
    while let Some(ifd) = ifds.get(index) {
        let sub_ifds = match find(ifd, SUB_IFDS) {
            Some(entry) => numbers(endian, entry)?,
            None => Vec::new(),
        };
        for offset in sub_ifds {
            let offset = u32::try_from(offset).context("a sub-image offset overflows")?;
            parse_ifd_chain(bytes, endian, offset, &mut seen, &mut ifds)?;
        }
        index += 1;
    }
    Ok((endian, ifds))
}

/// Append the chain of image directories that starts at `next` to `ifds`.
fn parse_ifd_chain<'a>(
    bytes: &'a [u8],
    endian: Endian,
    mut next: u32,
    seen: &mut std::collections::HashSet<u32>,
    ifds: &mut Vec<Vec<Entry<'a>>>,
) -> Result<()> {
    while next != 0 {
        anyhow::ensure!(
            ifds.len() < MAX_PARTS,
            "it has more than {MAX_PARTS} images"
        );
        anyhow::ensure!(seen.insert(next), "its image list loops");
        let at = usize::try_from(next)?;
        let count = usize::from(
            endian
                .u16(bytes, at)
                .context("an image directory is past the end of the file")?,
        );
        anyhow::ensure!(
            count <= MAX_IFD_ENTRIES,
            "an image directory has {count} entries"
        );
        let mut entries = Vec::with_capacity(count);
        for index in 0..count {
            let entry = at + 2 + index * 12;
            let field = |offset| endian.u16(bytes, entry + offset);
            let tag = field(0).context("an image directory is cut off")?;
            let kind = field(2).context("an image directory is cut off")?;
            let count = endian
                .u32(bytes, entry + 4)
                .context("an image directory is cut off")?;
            // A type kei does not know has no size it can check. Only the
            // tags it compares must have one.
            let value = match type_size(kind) {
                Some(size) => {
                    let length = size
                        .checked_mul(u64::from(count))
                        .and_then(|length| usize::try_from(length).ok())
                        .context("a tag's value is too large")?;
                    let start = if length <= 4 {
                        entry + 8
                    } else {
                        usize::try_from(
                            endian
                                .u32(bytes, entry + 8)
                                .context("an image directory is cut off")?,
                        )?
                    };
                    let value = start
                        .checked_add(length)
                        .and_then(|end| bytes.get(start..end));
                    // Only the tags compared below must be readable; a tag
                    // nothing reads, such as a damaged maker note, is not a
                    // reason to refuse the file.
                    if compared(tag) {
                        value.with_context(|| format!("tag {tag} runs past the end of the file"))?
                    } else {
                        value.unwrap_or_default()
                    }
                }
                None => &[],
            };
            entries.push(Entry {
                tag,
                kind,
                count,
                value,
            });
        }
        next = endian
            .u32(bytes, at + 2 + count * 12)
            .context("an image directory is cut off")?;
        ifds.push(entries);
    }
    Ok(())
}

/// Whether [`validate_tiff`] reads tag `tag`'s value.
fn compared(tag: u16) -> bool {
    tag == SUB_IFDS
        || IMAGE_TAGS.contains(&tag)
        || DATA_TAGS
            .iter()
            .any(|&(offsets, lengths)| tag == offsets || tag == lengths)
}

fn find<'e, 'a>(entries: &'e [Entry<'a>], tag: u16) -> Option<&'e Entry<'a>> {
    entries.iter().find(|entry| entry.tag == tag)
}

/// The numbers a SHORT or LONG entry holds.
fn numbers(endian: Endian, entry: &Entry<'_>) -> Result<Vec<u64>> {
    let size = match entry.kind {
        3 => 2,
        4 | 13 => 4,
        kind => anyhow::bail!("tag {} has type {kind}, not a number", entry.tag),
    };
    (0..usize::try_from(entry.count)?)
        .map(|index| {
            let at = index * size;
            if size == 2 {
                endian.u16(entry.value, at).map(u64::from)
            } else {
                endian.u32(entry.value, at).map(u64::from)
            }
            .context("a tag's value is cut off")
        })
        .collect()
}

/// The bytes each offset in `offsets` points to, `lengths` long.
fn data<'a>(
    bytes: &'a [u8],
    endian: Endian,
    offsets: &Entry<'_>,
    lengths: &Entry<'_>,
) -> Result<Vec<&'a [u8]>> {
    let offsets = numbers(endian, offsets)?;
    let lengths = numbers(endian, lengths)?;
    anyhow::ensure!(
        offsets.len() == lengths.len(),
        "an image's offsets and lengths do not match"
    );
    offsets
        .into_iter()
        .zip(lengths)
        .map(|(offset, length)| {
            let start = usize::try_from(offset)?;
            let end = usize::try_from(offset.checked_add(length).context("an offset overflows")?)?;
            bytes
                .get(start..end)
                .context("image data runs past the end of the file")
        })
        .collect()
}

fn validate_tiff(source: &[u8], rewritten: &[u8]) -> Result<()> {
    let (endian, before) = parse_tiff(source)
        .context("kei cannot read this TIFF's structure, so it does not write metadata into it")?;
    let (after_endian, after) = parse_tiff(rewritten)
        .context("Writing metadata into this photo would leave a TIFF kei cannot read")?;
    anyhow::ensure!(
        endian == after_endian,
        "Writing metadata into this photo would change its byte order"
    );
    anyhow::ensure!(
        before.len() == after.len(),
        "Writing metadata into this photo would add or remove an image in it"
    );
    for (before, after) in before.iter().zip(&after) {
        for &tag in IMAGE_TAGS {
            let same = match (find(before, tag), find(after, tag)) {
                (None, None) => true,
                (Some(left), Some(right)) => {
                    left.kind == right.kind
                        && left.count == right.count
                        && left.value == right.value
                        && type_size(left.kind).is_some()
                }
                _ => false,
            };
            anyhow::ensure!(
                same,
                "Writing metadata into this photo would change how its image decodes (TIFF tag {tag})"
            );
        }
        for &(offsets, lengths) in DATA_TAGS {
            match (
                find(before, offsets).zip(find(before, lengths)),
                find(after, offsets).zip(find(after, lengths)),
            ) {
                (None, None) => {}
                (Some((left_offsets, left_lengths)), Some((right_offsets, right_lengths))) => {
                    anyhow::ensure!(
                        data(source, endian, left_offsets, left_lengths)?
                            == data(rewritten, endian, right_offsets, right_lengths)?,
                        "Writing metadata into this photo would change its image data"
                    );
                }
                _ => anyhow::bail!(
                    "Writing metadata into this photo would lose track of its image data"
                ),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::validate_rewrite;

    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xFF, marker];
        bytes.extend(u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        bytes.extend(payload);
        bytes
    }

    fn jpeg(parts: &[Vec<u8>], scan: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8];
        for part in parts {
            bytes.extend(part);
        }
        bytes.extend(segment(0xDA, b"\x01\x01\x00\x00\x3f\x00"));
        bytes.extend(scan);
        bytes.extend([0xFF, 0xD9]);
        bytes
    }

    #[test]
    fn a_jpeg_rewrite_may_change_only_its_metadata_segments() {
        let jfif = segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let quant = segment(0xDB, &[0; 65]);
        let source = jpeg(
            &[jfif.clone(), segment(0xE1, b"Exif\0\0old"), quant.clone()],
            b"pixels",
        );
        // New XMP, a larger EXIF block and IPTC: all metadata.
        let rewritten = jpeg(
            &[
                jfif.clone(),
                segment(0xE1, b"Exif\0\0longer exif"),
                segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x/>"),
                segment(0xED, b"Photoshop 3.0\0"),
                quant.clone(),
            ],
            b"pixels",
        );
        validate_rewrite(&source, &rewritten).unwrap();

        for (broken, why) in [
            (
                jpeg(&[jfif.clone(), quant.clone()], b"pixelz"),
                "image data",
            ),
            (
                jpeg(&[jfif.clone(), segment(0xDB, &[1; 65])], b"pixels"),
                "other parts",
            ),
            (
                jpeg(std::slice::from_ref(&quant), b"pixels"),
                "add or remove",
            ),
            (source[..source.len() / 2].to_vec(), "cannot read"),
        ] {
            let error = format!("{:#}", validate_rewrite(&source, &broken).unwrap_err());
            assert!(error.contains(why), "{why}: {error}");
        }
    }

    /// A Multi-Picture list counts its images' offsets from itself, so
    /// metadata may grow before it but not between it and those images.
    #[test]
    fn a_jpeg_rewrite_keeps_its_multi_picture_offsets() {
        let mpf = segment(0xE2, b"MPF\0II*\0\x08\0\0\0");
        let source = jpeg(&[segment(0xE1, b"Exif\0\0a"), mpf.clone()], b"pixels");
        let before = jpeg(&[segment(0xE1, b"Exif\0\0abcdef"), mpf.clone()], b"pixels");
        validate_rewrite(&source, &before).unwrap();
        let after = jpeg(
            &[
                segment(0xE1, b"Exif\0\0a"),
                mpf,
                segment(0xE1, b"http://ns.adobe.com/xap/1.0/\0<x/>"),
            ],
            b"pixels",
        );
        let error = format!("{:#}", validate_rewrite(&source, &after).unwrap_err());
        assert!(error.contains("other images"), "{error}");
    }

    /// A little-endian TIFF with one 2-byte strip at `strip_at`, holding
    /// `pixels`, and a description tag of `description`.
    pub(in crate::download::metadata) fn tiff(
        description: &[u8],
        strip_at: u32,
        pixels: &[u8; 2],
        width: u16,
    ) -> Vec<u8> {
        let entries: [(u16, u16, u32, u32); 5] = [
            (256, 3, 1, u32::from(width)),
            (257, 3, 1, 1),
            (270, 2, u32::try_from(description.len()).unwrap(), 200),
            (273, 4, 1, strip_at),
            (279, 4, 1, 2),
        ];
        let mut bytes = b"II*\0".to_vec();
        bytes.extend(8u32.to_le_bytes());
        bytes.extend(u16::try_from(entries.len()).unwrap().to_le_bytes());
        for (tag, kind, count, value) in entries {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(kind.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.resize(200, 0);
        bytes.extend(description);
        let strip_at = usize::try_from(strip_at).unwrap();
        if bytes.len() < strip_at + 2 {
            bytes.resize(strip_at + 2, 0);
        }
        bytes[strip_at..strip_at + 2].copy_from_slice(pixels);
        bytes
    }

    /// A little-endian TIFF whose IFD0 lists one sub-IFD with a 2-byte
    /// strip holding `pixels`, and a private tag whose value points past
    /// the end of the file.
    fn tiff_with_sub_ifd(pixels: &[u8; 2]) -> Vec<u8> {
        fn ifd(entries: &[(u16, u16, u32, u32)]) -> Vec<u8> {
            let mut bytes = u16::try_from(entries.len()).unwrap().to_le_bytes().to_vec();
            for &(tag, kind, count, value) in entries {
                bytes.extend(tag.to_le_bytes());
                bytes.extend(kind.to_le_bytes());
                bytes.extend(count.to_le_bytes());
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend(0u32.to_le_bytes());
            bytes
        }
        let mut bytes = b"II*\0".to_vec();
        bytes.extend(8u32.to_le_bytes());
        bytes.extend(ifd(&[
            (256, 3, 1, 1),
            (330, 4, 1, 100),
            (50000, 7, 64, 60_000),
        ]));
        bytes.resize(100, 0);
        bytes.extend(ifd(&[(256, 3, 1, 1), (273, 4, 1, 200), (279, 4, 1, 2)]));
        bytes.resize(200, 0);
        bytes.extend(pixels);
        bytes
    }

    #[test]
    fn a_tiff_rewrite_checks_its_sub_images_and_ignores_unread_tags() {
        let source = tiff_with_sub_ifd(b"px");
        validate_rewrite(&source, &source).unwrap();
        let error = format!(
            "{:#}",
            validate_rewrite(&source, &tiff_with_sub_ifd(b"pz")).unwrap_err()
        );
        assert!(error.contains("image data"), "{error}");
    }

    #[test]
    fn a_tiff_rewrite_may_move_its_strips_but_not_change_them() {
        let source = tiff(b"old caption", 100, b"px", 2);
        // A new caption and the strip moved elsewhere.
        let rewritten = tiff(b"a much longer new caption", 300, b"px", 2);
        validate_rewrite(&source, &rewritten).unwrap();

        for (broken, why) in [
            (tiff(b"old caption", 300, b"pz", 2), "image data"),
            (
                tiff(b"old caption", 100, b"px", 3),
                "decodes (TIFF tag 256)",
            ),
            (source[..20].to_vec(), "cannot read"),
        ] {
            let error = format!("{:#}", validate_rewrite(&source, &broken).unwrap_err());
            assert!(error.contains(why), "{why}: {error}");
        }
    }

    /// The fixtures the writers are tested with parse as JPEGs.
    #[test]
    fn the_jpeg_fixtures_parse() {
        for name in ["metadata.jpg", "pattern.jpg"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/data/media")
                .join(name);
            let bytes = std::fs::read(&path).unwrap();
            super::parse_jpeg(&bytes).unwrap_or_else(|error| panic!("{name}: {error:#}"));
            validate_rewrite(&bytes, &bytes).unwrap();
        }
    }

    #[test]
    fn other_formats_are_left_to_their_own_checks() {
        validate_rewrite(b"\x89PNG\r\n\x1a\n", b"anything").unwrap();
    }
}
