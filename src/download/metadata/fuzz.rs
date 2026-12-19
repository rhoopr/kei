//! Fuzz entry points for the XMP Toolkit writer and the sidecar merge.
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

use super::movie_layout::is_movie_file;
use super::prepared::{EMBED_TEMP_PREFIX, EmbedTemp, fingerprint_bytes};
use super::sidecar::{fuzz_parse_sidecar, fuzz_prepare_sidecar};
use super::values::MetadataWrite;
use super::xmp_fields::{
    KEI_MANAGED_FIELDS, KEI_XMP_NS, embedded_fields, ensure_initialized, owned_sidecar_properties,
};
use super::xmp_writer::prepare_metadata_xmp_toolkit;
use crate::fs_util::{ConfinedPath, ConfinedRoot};
use std::fs;
use std::path::{Path, PathBuf};
use xmp_toolkit::{IterOptions, OpenFileOptions, XmpFile, XmpMeta, xmp_ns};

const RATING: &str = "3";
const TITLE: &str = "kei fuzz title";
const DESCRIPTION: &str = "kei fuzz description";

/// What every harness writes: values that land in the XMP packet, and a
/// caption, which the toolkit also copies into a native EXIF block.
fn fuzz_write(description: bool) -> MetadataWrite {
    MetadataWrite {
        rating: Some(3),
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
    fs::create_dir_all(&dir).expect("create the fuzz scratch folder");
    dir
}

fn entries(dir: &Path) -> usize {
    fs::read_dir(dir)
        .expect("list the fuzz scratch folder")
        .count()
}

/// Read a file's XMP packet the way kei's probe does, without reconciling
/// native metadata into it.
fn read_xmp(path: &Path) -> Option<XmpMeta> {
    let mut file = XmpFile::new().ok()?;
    file.open_file(path, OpenFileOptions::default().for_read().only_xmp())
        .ok()?;
    file.xmp()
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
    let reserved = ConfinedPath::open(&dir, &source, ConfinedRoot::Trusted)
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
    let written = read_xmp(&temp).map(|meta| embedded_fields(&meta));
    let written = written.unwrap_or_default();
    assert_eq!(
        written.rating.as_deref(),
        Some(RATING),
        "an accepted rewrite must hold the rating it wrote"
    );
    assert_eq!(
        written.title.as_deref(),
        Some(TITLE),
        "an accepted rewrite must hold the title it wrote"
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

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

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
        chunks.push((
            chunk,
            kind == b"iTXt" && data.starts_with(b"XML:com.adobe.xmp\0"),
        ));
        rest = rest.get(chunk.len()..)?;
        if kind == b"IEND" {
            return Some(chunks);
        }
    }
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
        let media = |chunks: &[(&[u8], bool)]| -> Vec<Vec<u8>> {
            chunks
                .iter()
                .filter(|(_, xmp)| !*xmp)
                .map(|(chunk, _)| chunk.to_vec())
                .collect()
        };
        assert!(
            media(&before) == media(&after),
            "an accepted PNG rewrite must keep every other chunk's bytes, in order"
        );
    })
}

/// XMP packet wrapper UUID for ISO base media files (XMP Specification Part 3).
const XMP_UUID: [u8; 16] = [
    0xbe, 0x7a, 0xcf, 0xcb, 0x97, 0xa9, 0x42, 0xe8, 0x9c, 0x71, 0x99, 0x94, 0x91, 0xe3, 0xaf, 0xac,
];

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
    let existing = std::str::from_utf8(input)
        .ok()
        .and_then(|text| fuzz_parse_sidecar(text).ok())
        .expect("kei merges into an existing sidecar only when it reads it");
    let Some(staged) = staged else {
        assert_eq!(
            entries(&dir),
            2,
            "a sidecar kept as it is must stage nothing"
        );
        let fields = embedded_fields(&existing);
        assert!(
            fields.rating.as_deref() == Some(RATING) && fields.title.as_deref() == Some(TITLE),
            "kei keeps a sidecar as it is only when it already holds kei's fields"
        );
        return true;
    };
    let bytes = fs::read(&staged).expect("read the staged sidecar");
    let merged = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| fuzz_parse_sidecar(text).ok())
        .expect("a merged sidecar must parse as kei reads sidecars");
    let fields = embedded_fields(&merged);
    assert_eq!(fields.rating.as_deref(), Some(RATING));
    assert_eq!(fields.title.as_deref(), Some(TITLE));
    let listed = merged
        .property(KEI_XMP_NS, KEI_MANAGED_FIELDS)
        .map(|value| value.value)
        .unwrap_or_default();
    for token in ["xmp:Rating", "dc:title[x-default]"] {
        assert!(
            listed.split(',').any(|listed| listed == token),
            "a merged sidecar must list {token} as kei's: {listed:?}"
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

#[cfg(test)]
mod tests {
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
        ] {
            assert!(check(input), "a fixture must reach the accepted checks");
            for damaged in damaged(input) {
                check(&damaged);
            }
        }
    }
}
