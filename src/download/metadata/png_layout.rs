use anyhow::{Context, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MAX_MEDIA_CHUNKS: usize = 65_536;
const MAX_XMP_BYTES: u32 = 16 * 1024 * 1024;
pub(super) const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
pub(super) const XMP_KEYWORD: &[u8] = b"XML:com.adobe.xmp\0";

#[derive(Debug)]
struct Chunk {
    kind: [u8; 4],
    start: u64,
    end: u64,
    data_start: u64,
    length: u32,
    xmp: bool,
}

pub(super) fn is_png(path: &Path) -> Result<bool> {
    let mut file = File::open(path)?;
    let mut signature = [0; 8];
    let read = file.read(&mut signature)?;
    Ok(read == signature.len() && &signature == PNG_SIGNATURE)
}

pub(super) fn validate_source(path: &Path) -> Result<bool> {
    let chunks = parse(path, false)?;
    let xmp_count = chunks.iter().filter(|chunk| chunk.xmp).count();
    anyhow::ensure!(
        xmp_count <= 1,
        "This PNG has more than one block of XMP metadata (XMP chunk), so kei cannot tell which to update"
    );
    Ok(xmp_count == 1)
}

pub(super) fn validate_rewrite(
    source: &Path,
    rewritten: &Path,
    expected_xmp: &str,
) -> Result<crate::download::file::ExistingFileFingerprint> {
    let source_chunks = parse(source, false)?;
    let mut rewritten_chunks = parse(rewritten, true)?;
    for chunk in rewritten_chunks.iter().filter(|chunk| chunk.xmp) {
        normalize_xmp_padding(rewritten, chunk)?;
    }
    rewritten_chunks = parse(rewritten, true)?;
    let source_media: Vec<_> = source_chunks.iter().filter(|chunk| !chunk.xmp).collect();
    let rewritten_media: Vec<_> = rewritten_chunks.iter().filter(|chunk| !chunk.xmp).collect();
    let xmp_count = rewritten_chunks.iter().filter(|chunk| chunk.xmp).count();
    if xmp_count == 0 {
        anyhow::bail!("PNG rewrite did not persist its XMP chunk");
    }
    anyhow::ensure!(xmp_count == 1, "PNG rewrite produced duplicate XMP chunks");
    anyhow::ensure!(
        source_media.len() == rewritten_media.len(),
        "PNG rewrite changed the non-XMP chunk list"
    );
    let mut source_file = File::open(source)?;
    let mut rewritten_file = File::open(rewritten)?;
    for (before, after) in source_media.into_iter().zip(rewritten_media) {
        anyhow::ensure!(
            before.kind == after.kind && before.end - before.start == after.end - after.start,
            "PNG rewrite changed a non-XMP chunk"
        );
        compare_ranges(
            &mut source_file,
            before.start,
            &mut rewritten_file,
            after.start,
            before.end - before.start,
        )?;
    }
    let mut file = xmp_toolkit::XmpFile::new()?;
    file.open_file(
        rewritten,
        xmp_toolkit::OpenFileOptions::default()
            .for_read()
            .only_xmp()
            .use_smart_handler(),
    )?;
    let actual = file
        .xmp()
        .context("PNG rewrite has no readable XMP packet")?
        .clone();
    let expected = expected_xmp
        .parse::<xmp_toolkit::XmpMeta>()
        .context("Could not parse intended PNG XMP packet")?;
    if canonical_xmp(&actual) != canonical_xmp(&expected) {
        anyhow::bail!("PNG rewrite did not persist the intended XMP");
    }
    drop(file);
    Ok(crate::download::file::fingerprint_regular_file_snapshot_blocking(rewritten)?.fingerprint)
}

fn canonical_xmp(meta: &xmp_toolkit::XmpMeta) -> Vec<(String, String, String)> {
    let mut properties: Vec<_> = meta
        .iter(xmp_toolkit::IterOptions::default())
        .map(|property| {
            (
                property.schema_ns,
                property.name,
                format!("{:?}", property.value),
            )
        })
        .collect();
    properties.sort();
    properties
}

fn parse(path: &Path, validate_xmp_crc: bool) -> Result<Vec<Chunk>> {
    let mut file = File::open(path)?;
    let file_length = file.metadata()?.len();
    let mut signature = [0; PNG_SIGNATURE.len()];
    file.read_exact(&mut signature)?;
    anyhow::ensure!(
        signature == *PNG_SIGNATURE,
        "Not a PNG file: {}",
        path.display()
    );
    let mut offset = u64::try_from(PNG_SIGNATURE.len())?;
    let mut chunks = Vec::new();
    let mut media_chunks = 0;
    let mut xmp_chunks = 0;
    loop {
        let header_end = offset
            .checked_add(8)
            .filter(|end| *end <= file_length)
            .context("This PNG file is cut short (incomplete chunk header)")?;
        file.seek(SeekFrom::Start(offset))?;
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let length = u32::from_be_bytes(header[..4].try_into()?);
        let kind: [u8; 4] = header[4..].try_into()?;
        let data_start = header_end;
        let crc_start = data_start
            .checked_add(u64::from(length))
            .filter(|crc_start| *crc_start <= file_length.saturating_sub(4))
            .context("This PNG file is cut short (incomplete chunk data)")?;
        let chunk_end = crc_start
            .checked_add(4)
            .context("This PNG file is damaged (a chunk size is out of range)")?;
        let mut keyword = [0; XMP_KEYWORD.len()];
        let xmp = if &kind == b"iTXt" && length as usize >= keyword.len() {
            file.seek(SeekFrom::Start(data_start))?;
            file.read_exact(&mut keyword)?;
            keyword == *XMP_KEYWORD
        } else {
            false
        };
        if xmp {
            xmp_chunks += 1;
            anyhow::ensure!(
                xmp_chunks <= 1,
                "This PNG has more than one block of XMP metadata (XMP chunk), so kei cannot tell which to update"
            );
        } else {
            media_chunks += 1;
            anyhow::ensure!(
                media_chunks <= MAX_MEDIA_CHUNKS,
                "This PNG has too many parts for kei to check safely (too many chunks)"
            );
        }
        if xmp && validate_xmp_crc {
            anyhow::ensure!(
                length <= MAX_XMP_BYTES,
                "PNG XMP packet exceeds the metadata limit"
            );
            file.seek(SeekFrom::Start(data_start))?;
            let mut data = vec![0; usize::try_from(length)?];
            file.read_exact(&mut data)?;
            let mut stored = [0; 4];
            file.read_exact(&mut stored)?;
            anyhow::ensure!(
                crc32_bytes(&[&kind, &data]) == u32::from_be_bytes(stored),
                "Invalid PNG XMP chunk checksum"
            );
        }
        chunks.push(Chunk {
            kind,
            start: offset,
            end: chunk_end,
            data_start,
            length,
            xmp,
        });
        offset = chunk_end;
        if &kind == b"IEND" {
            anyhow::ensure!(
                length == 0,
                "This PNG file is damaged: its end marker (IEND chunk) holds data"
            );
            anyhow::ensure!(
                chunk_end == file_length,
                "This PNG has extra data after its end marker (IEND chunk)"
            );
            return Ok(chunks);
        }
    }
}

fn normalize_xmp_padding(path: &Path, chunk: &Chunk) -> Result<()> {
    anyhow::ensure!(
        chunk.length <= MAX_XMP_BYTES,
        "PNG XMP packet exceeds the metadata limit"
    );
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(chunk.data_start))?;
    let mut data = vec![0; usize::try_from(chunk.length)?];
    file.read_exact(&mut data)?;
    let fields = data
        .strip_prefix(XMP_KEYWORD)
        .context("Truncated PNG XMP chunk")?;
    anyhow::ensure!(
        fields.starts_with(&[0, 0]),
        "Unsupported compressed PNG XMP chunk"
    );
    let language_and_packet = fields.get(2..).context("Truncated PNG XMP iTXt fields")?;
    let language_end =
        nul_terminated_end(language_and_packet).context("Malformed PNG XMP iTXt language field")?;
    let translated_and_packet = language_and_packet
        .get(language_end + 1..)
        .context("Malformed PNG XMP iTXt language field")?;
    let translated_end = nul_terminated_end(translated_and_packet)
        .context("Malformed PNG XMP iTXt translated keyword")?;
    let packet_offset = XMP_KEYWORD.len() + 2 + language_end + 1 + translated_end + 1;
    let packet_bytes = data
        .get(packet_offset..)
        .context("Truncated PNG XMP packet")?;
    const END_MARKER: &[u8] = b"<?xpacket end";
    let end = packet_bytes
        .windows(END_MARKER.len())
        .position(|window| window == END_MARKER)
        .context("PNG XMP packet has no end marker")?;
    let close = packet_bytes
        .get(end..)
        .context("PNG XMP packet end marker is out of bounds")?
        .windows(2)
        .position(|window| window == b"?>")
        .map(|close| end + close + 2)
        .context("PNG XMP end marker is truncated")?;
    std::str::from_utf8(
        packet_bytes
            .get(..close)
            .context("PNG XMP packet prefix is out of bounds")?,
    )
    .context("PNG XMP packet is not UTF-8")?;
    let tail = packet_offset + close;
    if data
        .get(tail..)
        .context("PNG XMP packet tail is out of bounds")?
        .iter()
        .any(|byte| !byte.is_ascii_whitespace())
    {
        data.get_mut(tail..)
            .context("PNG XMP packet tail is out of bounds")?
            .fill(b' ');
        let checksum = crc32_bytes(&[&chunk.kind, &data]).to_be_bytes();
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.seek(SeekFrom::Start(chunk.data_start + u64::try_from(tail)?))?;
        file.write_all(
            data.get(tail..)
                .context("PNG XMP packet tail is out of bounds")?,
        )?;
        file.seek(SeekFrom::Start(chunk.end - 4))?;
        file.write_all(&checksum)?;
    }
    Ok(())
}

fn nul_terminated_end(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|byte| *byte == 0)
}

fn compare_ranges(
    left: &mut File,
    left_start: u64,
    right: &mut File,
    right_start: u64,
    length: u64,
) -> Result<()> {
    left.seek(SeekFrom::Start(left_start))?;
    right.seek(SeekFrom::Start(right_start))?;
    let mut left_buffer = [0; 64 * 1024];
    let mut right_buffer = [0; 64 * 1024];
    let mut remaining = length;
    while remaining != 0 {
        let size = usize::try_from(remaining.min(left_buffer.len() as u64))?;
        let left_slice = left_buffer
            .get_mut(..size)
            .context("PNG comparison buffer is too small")?;
        let right_slice = right_buffer
            .get_mut(..size)
            .context("PNG comparison buffer is too small")?;
        left.read_exact(left_slice)?;
        right.read_exact(right_slice)?;
        anyhow::ensure!(
            left_slice == right_slice,
            "PNG rewrite changed non-XMP chunk bytes"
        );
        remaining -= u64::try_from(size)?;
    }
    Ok(())
}

fn crc32_bytes(parts: &[&[u8]]) -> u32 {
    let mut crc = u32::MAX;
    for byte in parts.iter().flat_map(|part| part.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xEDB8_8320
            };
        }
    }
    !crc
}
