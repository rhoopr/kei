//! Fuzz entry points for the XMP Toolkit writer, the sidecar merge and the
//! HEIF metadata probe.
//!
//! Each one drives the production code over arbitrary bytes in a scratch
//! folder and asserts what the code promises, not only that nothing crashes.
//! The movie and PNG checks walk the files in memory, independently of the
//! streaming checks in `movie_layout` and `png_layout` they cross-check.
//! Compiled only for the fuzz harness; absent from production builds.

#![allow(
    clippy::expect_used,
    reason = "fuzz harness: a scratch file kei cannot write or read must stop the run"
)]

use super::formats::is_heif_file;
use super::movie_layout::{XMP_UUID, is_movie_file};
use super::png_layout::{PNG_SIGNATURE, XMP_KEYWORD};
use super::prepared::{EMBED_TEMP_PREFIX, EmbedTemp, fingerprint_bytes};
use super::probe::{probe_exif, read_xmp_packet};
use super::sidecar::{fuzz_parse_sidecar, fuzz_prepare_sidecar};
use super::values::MetadataWrite;
use super::xmp_fields::{
    EXIF_EX_XMP_NS, KEI_MANAGED_FIELDS, KEI_XMP_NS, embedded_fields, ensure_initialized,
    owned_sidecar_properties,
};
use super::xmp_writer::prepare_metadata_xmp_toolkit;
use crate::download::heif::FileLayout;
use crate::fs_util::ConfinedPath;
use crate::photo_metadata::EmbeddedMetadataFields;
use std::fs;
use std::path::{Path, PathBuf};
use xmp_toolkit::{IterOptions, XmpMeta, xmp_ns};

const RATING: u8 = 3;
const TITLE: &str = "kei fuzz title";
const DESCRIPTION: &str = "kei fuzz description";

/// What every harness writes: values that land in the XMP packet, and a
/// caption, which the toolkit also copies into a native EXIF block.
fn fuzz_write(description: bool) -> MetadataWrite {
    MetadataWrite {
        rating: Some(RATING),
        title: Some(TITLE.to_owned()),
        description: description.then(|| DESCRIPTION.to_owned()),
        ..MetadataWrite::default()
    }
}

/// An empty folder of this process's own for `target`'s files.
fn scratch(target: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("kei-fuzz-{}-{target}", std::process::id()));
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("empty the fuzz scratch folder");
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "a fuzz run's own temporary folder"
    )]
    fs::create_dir_all(&dir).expect("create the fuzz scratch folder");
    dir
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .expect("list the fuzz scratch folder")
        .count()
}

/// Parse sidecar bytes as kei reads sidecars.
fn parse_sidecar(bytes: &[u8]) -> Option<XmpMeta> {
    fuzz_parse_sidecar(std::str::from_utf8(bytes).ok()?).ok()
}

/// Whether `fields` hold the rating and title every harness writes.
fn holds_kei_values(fields: &EmbeddedMetadataFields) -> bool {
    fields.rating.as_deref() == Some(RATING.to_string().as_str())
        && fields.title.as_deref() == Some(TITLE)
}

/// Prepare an embedded rewrite of `input`, saved as `name`, and check what
/// every format promises. A refused rewrite leaves no prepared file. An
/// accepted one leaves the media as it was, names the prepared bytes in its
/// output fingerprint, holds the rating and title it wrote, and records as
/// kei's only values the file holds. Then `check` sees the source and the
/// prepared bytes. Returns whether the rewrite was accepted.
fn rewrite_embedded(
    input: &[u8],
    target: &str,
    name: &str,
    check: impl FnOnce(&Path, &[u8]),
) -> bool {
    let dir = scratch(target);
    let source = dir.join(name);
    let temp = dir.join(format!("{EMBED_TEMP_PREFIX}fuzz.kei-tmp"));
    fs::write(&source, input).expect("write the fuzz input");
    let approved = fingerprint_bytes(input).expect("fingerprint the fuzz input");
    let reserved = ConfinedPath::open(&dir, &source)
        .and_then(|copy| copy.sibling(&temp))
        .expect("open the scratch folder");
    let result = prepare_metadata_xmp_toolkit(
        &source,
        &fuzz_write(true),
        EmbedTemp::Reserved(&reserved),
        approved,
    );
    assert!(
        fs::read(&source).expect("read the fuzz input back") == input,
        "preparing a rewrite must leave the media as it is"
    );
    let Ok(prepared) = result else {
        assert!(
            fs::symlink_metadata(&temp).is_err(),
            "a refused rewrite must leave no prepared file"
        );
        return false;
    };
    let output = fs::read(&temp).expect("read the prepared file");
    assert!(
        prepared.output_fingerprint() == fingerprint_bytes(&output).expect("fingerprint output"),
        "the output fingerprint must name the prepared bytes"
    );
    let written = read_xmp_packet(&temp)
        .map(|meta| embedded_fields(&meta))
        .unwrap_or_default();
    assert!(
        holds_kei_values(&written),
        "an accepted rewrite must hold the rating and title it wrote: {written:?}"
    );
    let recorded = &prepared.embedded_fields;
    for (field, recorded, actual) in [
        ("rating", &recorded.rating, &written.rating),
        ("title", &recorded.title, &written.title),
        ("description", &recorded.description, &written.description),
    ] {
        assert!(
            recorded.is_none() || recorded == actual,
            "kei must record the {field} as its own only while the file holds it: recorded {recorded:?}, file holds {actual:?}"
        );
    }
    check(&source, &output);
    drop(prepared);
    assert!(
        fs::symlink_metadata(&temp).is_err(),
        "dropping an unpublished rewrite must remove its prepared file"
    );
    true
}

/// Drive the JPEG writer. An accepted rewrite stays a JPEG.
pub(crate) fn fuzz_jpeg_rewrite(input: &[u8]) -> bool {
    const SOI: &[u8] = &[0xff, 0xd8, 0xff];
    input.starts_with(SOI)
        && rewrite_embedded(input, "jpeg", "photo.jpg", |_, output| {
            assert!(output.starts_with(SOI), "a JPEG rewrite must stay a JPEG");
        })
}

/// Drive the TIFF writer. An accepted rewrite stays a TIFF.
pub(crate) fn fuzz_tiff_rewrite(input: &[u8]) -> bool {
    let is_tiff = |bytes: &[u8]| bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*");
    is_tiff(input)
        && rewrite_embedded(input, "tiff", "photo.tif", |_, output| {
            assert!(is_tiff(output), "a TIFF rewrite must stay a TIFF");
        })
}

/// A PNG's chunks up to `IEND`, each whole (length, type, data and CRC),
/// with whether it is the XMP `iTXt` chunk.
fn png_chunks(bytes: &[u8]) -> Option<Vec<(&[u8], bool)>> {
    let mut rest = bytes.strip_prefix(PNG_SIGNATURE)?;
    let mut chunks = Vec::new();
    loop {
        let length = usize::try_from(u32::from_be_bytes(rest.get(..4)?.try_into().ok()?)).ok()?;
        let chunk = rest.get(..length.checked_add(12)?)?;
        let kind = chunk.get(4..8)?;
        let data = chunk.get(8..8 + length)?;
        chunks.push((chunk, kind == b"iTXt" && data.starts_with(XMP_KEYWORD)));
        rest = rest.get(chunk.len()..)?;
        if kind == b"IEND" {
            return Some(chunks);
        }
    }
}

/// The chunks that are not the XMP chunk.
fn media_chunks<'a>(chunks: &[(&'a [u8], bool)]) -> Vec<&'a [u8]> {
    chunks
        .iter()
        .filter(|(_, xmp)| !*xmp)
        .map(|(chunk, _)| *chunk)
        .collect()
}

/// Drive the PNG writer and its `png_layout` checks. An accepted rewrite
/// stays a PNG with exactly one XMP chunk, and every other chunk keeps its
/// bytes and its order.
pub(crate) fn fuzz_png_rewrite(input: &[u8]) -> bool {
    if !input.starts_with(PNG_SIGNATURE) {
        return false;
    }
    rewrite_embedded(input, "png", "image.png", |_, output| {
        let before = png_chunks(input).expect("an accepted PNG rewrite must start from a PNG");
        let after = png_chunks(output).expect("an accepted PNG rewrite must write a PNG");
        assert_eq!(
            after.iter().filter(|(_, xmp)| *xmp).count(),
            1,
            "an accepted PNG rewrite must hold exactly one XMP chunk"
        );
        assert!(
            media_chunks(&before) == media_chunks(&after),
            "an accepted PNG rewrite must keep every other chunk's bytes, in order"
        );
    })
}

struct Atom<'a> {
    kind: &'a [u8],
    /// Offset in the file.
    start: usize,
    bytes: &'a [u8],
    body: &'a [u8],
}

/// The boxes in `bytes`, which starts at file offset `base`. A QuickTime
/// user-data list may end with four zero bytes.
fn atoms(bytes: &[u8], base: usize, user_data: bool) -> Option<Vec<Atom<'_>>> {
    let mut found = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        let rest = bytes.get(offset..)?;
        if user_data && rest == [0; 4] {
            break;
        }
        let (size, header) = match u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) {
            0 => (rest.len(), 8),
            1 => (
                usize::try_from(u64::from_be_bytes(rest.get(8..16)?.try_into().ok()?)).ok()?,
                16,
            ),
            size => (usize::try_from(size).ok()?, 8),
        };
        if size < header {
            return None;
        }
        found.push(Atom {
            kind: rest.get(4..8)?,
            start: base + offset,
            bytes: rest.get(..size)?,
            body: rest.get(header..size)?,
        });
        offset += size;
    }
    Some(found)
}

fn is_padding(kind: &[u8]) -> bool {
    matches!(kind, b"free" | b"skip" | b"wide")
}

/// What `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA` keeps: every top-level box
/// outside the `moov`, padding and the XMP `uuid` box, with its offset; the
/// `moov` children outside `udta` and padding; and the `udta` children
/// outside the XMP packet, padding and the toolkit's `Cr8r` and `cprt`.
#[derive(PartialEq, Debug)]
struct ProtectedMovie<'a> {
    top_level: Vec<(usize, &'a [u8])>,
    movie: Vec<&'a [u8]>,
    user_data: Vec<&'a [u8]>,
}

fn protected_movie(bytes: &[u8]) -> Option<ProtectedMovie<'_>> {
    let top = atoms(bytes, 0, false)?;
    let mut moov = top.iter().filter(|atom| atom.kind == b"moov");
    let (Some(movie), None) = (moov.next(), moov.next()) else {
        return None;
    };
    let mut protected = ProtectedMovie {
        top_level: top
            .iter()
            .filter(|atom| {
                atom.kind != b"moov"
                    && !is_padding(atom.kind)
                    && !(atom.kind == b"uuid" && atom.body.starts_with(&XMP_UUID))
            })
            .map(|atom| (atom.start, atom.bytes))
            .collect(),
        movie: Vec::new(),
        user_data: Vec::new(),
    };
    for child in atoms(movie.body, 0, false)? {
        if child.kind == b"udta" {
            for item in atoms(child.body, 0, true)? {
                if !matches!(item.kind, b"XMP_" | b"Cr8r" | b"cprt") && !is_padding(item.kind) {
                    protected.user_data.push(item.bytes);
                }
            }
        } else if !is_padding(child.kind) {
            protected.movie.push(child.bytes);
        }
    }
    Some(protected)
}

/// Drive the movie writer and its `movie_layout` checks. An accepted rewrite
/// of a file the toolkit opens as a movie keeps everything
/// `MOVIE_EMBED_REWRITE_PRESERVES_MEDIA` protects.
pub(crate) fn fuzz_movie_rewrite(input: &[u8]) -> bool {
    rewrite_embedded(input, "movie", "clip.mov", |source, output| {
        if !is_movie_file(source).expect("check the fuzz input's layout") {
            return;
        }
        let before =
            protected_movie(input).expect("an accepted movie rewrite must start from one movie");
        let after =
            protected_movie(output).expect("an accepted movie rewrite must write one movie");
        assert!(
            before == after,
            "an accepted movie rewrite must keep every protected box's bytes, and every top-level box its offset"
        );
    })
}

/// The top-level property a property path is in, without its prefix:
/// `Rating` for `xmp:Rating`, `title` for `dc:title[1]/?xml:lang`.
fn root_property(path: &str) -> &str {
    let root = path.split(['[', '/']).next().unwrap_or_default();
    root.rsplit_once(':').map_or(root, |(_, name)| name)
}

/// Merge kei's fields into arbitrary existing sidecar bytes. The merge
/// either refuses, leaving the folder as it was, or keeps a sidecar that
/// already holds them, or stages one that parses as kei reads sidecars,
/// holds kei's fields and lists them as kei's, and keeps the value of every
/// property kei neither wrote nor listed as its own before. Returns whether
/// the merge was accepted.
pub(crate) fn fuzz_sidecar_merge(input: &[u8]) -> bool {
    ensure_initialized();
    let dir = scratch("sidecar");
    let media = dir.join("photo.jpg");
    let sidecar = dir.join("photo.jpg.xmp");
    fs::write(&media, b"media").expect("write the fuzz media");
    fs::write(&sidecar, input).expect("write the fuzz sidecar");
    let result = fuzz_prepare_sidecar(&dir, &media, &fuzz_write(false));
    assert!(
        fs::read(&sidecar).expect("read the fuzz sidecar back") == input,
        "preparing a merge must leave the existing sidecar as it is"
    );
    let staged = match result {
        Err(_) => {
            assert_eq!(entries(&dir), 2, "a refused merge must stage nothing");
            return false;
        }
        Ok(staged) => staged,
    };
    let existing =
        parse_sidecar(input).expect("kei merges into an existing sidecar only when it reads it");
    let Some(staged) = staged else {
        assert_eq!(
            entries(&dir),
            2,
            "a sidecar kept as it is must stage nothing"
        );
        assert!(
            holds_kei_values(&embedded_fields(&existing)),
            "kei keeps a sidecar as it is only when it already holds kei's fields"
        );
        return true;
    };
    let bytes = fs::read(&staged).expect("read the staged sidecar");
    let merged = parse_sidecar(&bytes).expect("a merged sidecar must parse as kei reads sidecars");
    let fields = embedded_fields(&merged);
    assert!(holds_kei_values(&fields), "{fields:?}");
    let owned = owned_sidecar_properties(&merged);
    for property in [(xmp_ns::XMP, "Rating"), (xmp_ns::DC, "title")] {
        assert!(
            owned.contains(&property),
            "a merged sidecar must list {property:?} as kei's: {owned:?}"
        );
    }
    let mut may_change = owned_sidecar_properties(&existing);
    may_change.extend([
        (xmp_ns::XMP, "Rating"),
        (xmp_ns::DC, "title"),
        (KEI_XMP_NS, KEI_MANAGED_FIELDS),
    ]);
    let kept: Vec<_> = merged
        .iter(IterOptions::default())
        .map(|property| (property.schema_ns, property.name, property.value))
        .collect();
    // Writing a packet and reading it back can change a property's form
    // without kei: an aliased simple `dc:language` comes back as a bag. Kept
    // means kept as the toolkit reads the existing packet once it is written.
    let written_back = fuzz_parse_sidecar(&existing.to_string()).unwrap_or(existing);
    for property in written_back.iter(IterOptions::default()) {
        let root = root_property(&property.name);
        if root.is_empty()
            || may_change
                .iter()
                .any(|(namespace, name)| *namespace == property.schema_ns && *name == root)
        {
            continue;
        }
        let expected = (property.schema_ns, property.name, property.value);
        assert!(
            kept.contains(&expected),
            "a sidecar merge must keep properties kei did not write: {expected:?}"
        );
    }
    fs::remove_file(&staged).expect("remove the staged sidecar");
    true
}

/// Probe `input` as a HEIC file, as the metadata pass does before it adds a
/// capture date or location. Whatever the native EXIF holds, the probe must
/// report what a readable XMP packet says. Returns whether `input` held one.
pub(crate) fn fuzz_heif_probe(input: &[u8]) -> bool {
    let path = scratch("heif-probe").join("photo.heic");
    fs::write(&path, input).expect("write the scratch photo");
    if !is_heif_file(&path) {
        return false;
    }
    let Ok(probe) = probe_exif(&path) else {
        return false;
    };
    let mut source = std::io::Cursor::new(input);
    let Some(packet) = FileLayout::read(&mut source, input.len() as u64)
        .and_then(|layout| layout.xmp(&mut source))
        .ok()
        .flatten()
        .and_then(|packet| String::from_utf8(packet).ok())
        .and_then(|packet| packet.parse::<XmpMeta>().ok())
    else {
        return false;
    };
    let value = |namespace, name| packet.property(namespace, name).map(|found| found.value);
    for (written, reported) in [
        (
            value(xmp_ns::EXIF, "DateTimeOriginal"),
            &probe.datetime_original,
        ),
        (
            value(EXIF_EX_XMP_NS, "OffsetTimeOriginal"),
            &probe.offset_time_original,
        ),
    ] {
        assert!(
            written.is_none() || written == *reported,
            "the XMP packet says {written:?}, the probe {reported:?}"
        );
    }
    for name in ["OffsetTime", "OffsetTimeDigitized"] {
        assert!(
            probe.has_other_datetime_offset || value(EXIF_EX_XMP_NS, name).is_none(),
            "the probe must report {name}"
        );
    }
    for name in ["GPSLatitude", "GPSLongitude"] {
        assert!(
            probe.has_gps || value(xmp_ns::EXIF, name).is_none(),
            "the probe must report {name}"
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::test_support::heic_with_xmp_packet;

    /// Damaged copies of `bytes`: cut in half, and with one byte flipped.
    fn damaged(bytes: &[u8]) -> [Vec<u8>; 2] {
        let mut flipped = bytes.to_vec();
        if let Some(byte) = flipped.get_mut(bytes.len() / 3) {
            *byte ^= 0x5a;
        }
        [
            bytes.get(..bytes.len() / 2).unwrap_or_default().to_vec(),
            flipped,
        ]
    }

    /// The fuzz checks hold for the checked-in media, which each writer
    /// accepts, and for damaged copies, so `cargo test` exercises the harness
    /// logic the nightly fuzz pass runs.
    #[test]
    fn fuzz_checks_hold_for_fixture_media() {
        let sidecar = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:kei="https://github.com/rhoopr/kei/ns/1.0/" xmp:Rating="5" kei:managedFields="xmp:Rating,dc:subject"><dc:creator><rdf:Seq><rdf:li>User author</rdf:li></rdf:Seq></dc:creator><dc:subject><rdf:Bag><rdf:li>beach</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>"#;
        let dated = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/" xmlns:exifEX="http://cipa.jp/exif/1.0/" exif:DateTimeOriginal="2024-01-01T12:00:00" exifEX:OffsetTimeOriginal="+02:00" exif:GPSLatitude="37,46.5N"/></rdf:RDF></x:xmpmeta>"#;
        let offset = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:exifEX="http://cipa.jp/exif/1.0/" exifEX:OffsetTime="+02:00"/></rdf:RDF></x:xmpmeta>"#;
        let mut without_exif = Vec::new();
        crate::download::heif::rewrite_xmp(
            include_bytes!("../../../tests/data/heif-rewrite/replacement-grows"),
            offset,
            &mut without_exif,
        )
        .unwrap();
        for (check, input) in [
            (
                super::fuzz_jpeg_rewrite as fn(&[u8]) -> bool,
                &include_bytes!("../../../tests/data/media/pattern.jpg")[..],
            ),
            (
                super::fuzz_jpeg_rewrite,
                include_bytes!("../../../tests/data/media/metadata.jpg"),
            ),
            (
                super::fuzz_tiff_rewrite,
                include_bytes!("../../../tests/data/media/pattern.dng"),
            ),
            (
                super::fuzz_png_rewrite,
                include_bytes!("../../../tests/data/media/pattern.png"),
            ),
            (
                super::fuzz_movie_rewrite,
                include_bytes!("../../../tests/data/media/pattern.mov"),
            ),
            (
                super::fuzz_movie_rewrite,
                include_bytes!("../../../tests/data/media/pattern.mp4"),
            ),
            (super::fuzz_sidecar_merge, sidecar),
            (super::fuzz_heif_probe, &heic_with_xmp_packet(dated)),
            (super::fuzz_heif_probe, &without_exif),
        ] {
            assert!(check(input), "a fixture must reach the accepted checks");
            for damaged in damaged(input) {
                check(&damaged);
            }
        }
    }
}
