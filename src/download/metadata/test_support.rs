//! Shared metadata test fixtures and invocation helpers.

#[cfg(feature = "xmp")]
use super::embedded::apply_metadata;
#[cfg(feature = "xmp")]
use super::sidecar::write_sidecar;
#[cfg(feature = "xmp")]
use super::values::{MetadataWrite, XmpRational};
#[cfg(all(test, feature = "xmp"))]
use super::xmp_fields::build_xmp_packet;
#[cfg(feature = "xmp")]
use super::xmp_fields::ensure_initialized;
#[cfg(feature = "xmp")]
use crate::download::heif;
#[cfg(feature = "xmp")]
use anyhow::Result;
use std::fs;
use std::path::Path;
#[cfg(feature = "xmp")]
use std::path::PathBuf;
#[cfg(feature = "xmp")]
use xmp_toolkit::{OpenFileOptions, XmpFile, XmpMeta};

/// The fingerprint a planner would approve for `path`: its current bytes.
pub(super) fn current_fingerprint(path: &Path) -> crate::download::file::ExistingFileFingerprint {
    let mut file = std::fs::File::open(path).expect("open media to approve its bytes");
    super::prepared::fingerprint_open_file(&mut file, path).expect("fingerprint media")
}

/// The native EXIF latitude and longitude in signed degrees.
pub(super) fn native_location(path: &Path) -> (f64, f64) {
    use little_exif::exif_tag::ExifTag;
    let metadata = little_exif::metadata::Metadata::new_from_path(path).unwrap();
    let degrees = |values: &[little_exif::rational::uR64]| {
        let [degrees, minutes, seconds] = values else {
            panic!("expected degrees, minutes and seconds, got {values:?}");
        };
        let value = |part: &little_exif::rational::uR64| {
            f64::from(part.nominator) / f64::from(part.denominator)
        };
        value(degrees) + value(minutes) / 60.0 + value(seconds) / 3600.0
    };
    let (mut latitude, mut longitude) = (0.0, 0.0);
    let (mut north, mut east) = (0.0, 0.0);
    let sign = |value: &str, positive: &str, negative: &str| {
        if value == positive {
            1.0
        } else if value == negative {
            -1.0
        } else {
            panic!("expected {positive} or {negative}, got {value:?}")
        }
    };
    for tag in &metadata {
        match tag {
            ExifTag::GPSLatitude(values) => latitude = degrees(values),
            ExifTag::GPSLongitude(values) => longitude = degrees(values),
            ExifTag::GPSLatitudeRef(value) => north = sign(value, "N", "S"),
            ExifTag::GPSLongitudeRef(value) => east = sign(value, "E", "W"),
            _ => {}
        }
    }
    (latitude * north, longitude * east)
}

/// Both coordinates within a millionth of a degree, about 10 cm.
pub(super) fn assert_location(actual: (f64, f64), expected: (f64, f64)) {
    assert!(
        (actual.0 - expected.0).abs() < 1e-6 && (actual.1 - expected.1).abs() < 1e-6,
        "{actual:?} is not {expected:?}"
    );
}

#[cfg(feature = "xmp")]
pub(super) fn apply_metadata_with_default_suffix(
    path: &std::path::Path,
    write: &MetadataWrite,
) -> Result<()> {
    apply_metadata(path, write, ".meta-tmp")
}

#[cfg(feature = "xmp")]
pub(super) fn write_sidecar_with_default_suffix(
    path: &std::path::Path,
    write: &MetadataWrite,
) -> Result<()> {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME
        .get_or_init(|| tokio::runtime::Runtime::new().expect("sidecar test runtime"))
        .block_on(write_sidecar(
            path.parent().expect("media has a folder"),
            path,
            write,
            ".meta-tmp",
        ))
        .map(|_| ())
}

#[cfg(feature = "xmp")]
pub(super) fn xmp_rational(numerator: u32, denominator: u32) -> XmpRational {
    XmpRational {
        numerator,
        denominator,
    }
}

#[cfg(feature = "xmp")]
pub(super) fn test_tmp_dir(subdir: &str) -> PathBuf {
    std::env::temp_dir().join("kei-metadata-tests").join(subdir)
}

#[cfg(feature = "xmp")]
/// Minimal valid JPEG (SOI + APP0 JFIF + EOI).
pub(super) fn minimal_jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
    ]
}

#[cfg(feature = "xmp")]
pub(super) fn fresh_jpeg(dir: &Path, name: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, minimal_jpeg()).unwrap();
    path
}

#[cfg(feature = "xmp")]
pub(super) fn read_meta(path: &Path) -> XmpMeta {
    ensure_initialized();
    let mut file = XmpFile::new().unwrap();
    file.open_file(path, OpenFileOptions::default().for_read())
        .unwrap();
    file.xmp().expect("no XMP in file")
}

#[cfg(feature = "xmp")]
pub(super) const SAMPLE_HEIC: &[u8] = include_bytes!("../../../tests/data/sample.heic");

#[cfg(feature = "xmp")]
pub(super) const SAMPLE_AVIF: &[u8] = include_bytes!("../../../tests/data/white_1x1.avif");

#[cfg(feature = "xmp")]
pub(super) fn fresh_heic(dir: &Path, name: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, SAMPLE_HEIC).unwrap();
    path
}

#[cfg(feature = "xmp")]
pub(super) fn embed_temp_entries(dir: &Path, temp_suffix: &str) -> Vec<PathBuf> {
    let prefix = format!("kei-metadata-{}-", std::process::id());
    fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            (name.starts_with(&prefix) && name.ends_with(temp_suffix)).then(|| entry.path())
        })
        .collect()
}

#[cfg(feature = "xmp")]
pub(super) fn heic_with_xmp_packet(xmp: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    heif::rewrite_xmp(SAMPLE_HEIC, xmp, &mut bytes)
        .expect("sample HEIC should accept a seed XMP packet");
    bytes
}

#[cfg(feature = "xmp")]
pub(super) fn write_seeded_heic(dir: &Path, name: &str, seed: &MetadataWrite) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    let seed_xmp = build_xmp_packet(seed).expect("seed XMP packet");
    fs::write(&path, heic_with_xmp_packet(&seed_xmp)).unwrap();
    path
}

/// An XMP packet as kei 0.10 to 0.26 left it with `embed_xmp` on: a
/// title, the four retired `kei:` values, and a value another program wrote.
#[cfg(feature = "xmp")]
pub(super) fn packet_with_retired_kei_fields() -> XmpMeta {
    use super::xmp_fields::KEI_XMP_NS;
    use xmp_toolkit::{XmpValue, xmp_ns};
    ensure_initialized();
    let mut meta = XmpMeta::new().unwrap();
    meta.set_localized_text(xmp_ns::DC, "title", None, "x-default", "Old title")
        .unwrap();
    meta.set_property_bool(KEI_XMP_NS, "hidden", &XmpValue::new(true))
        .unwrap();
    meta.set_property_bool(KEI_XMP_NS, "archived", &XmpValue::new(true))
        .unwrap();
    meta.set_property(
        KEI_XMP_NS,
        "mediaSubtype",
        &XmpValue::new("portrait".to_owned()),
    )
    .unwrap();
    meta.set_property(KEI_XMP_NS, "burstId", &XmpValue::new("burst-1".to_owned()))
        .unwrap();
    XmpMeta::register_namespace(OTHER_APP_NS, "otherApp").unwrap();
    meta.set_property(OTHER_APP_NS, "label", &XmpValue::new("keep me".to_owned()))
        .unwrap();
    meta
}

/// A namespace another program writes, which kei must leave alone.
#[cfg(feature = "xmp")]
pub(super) const OTHER_APP_NS: &str = "https://example.com/other-app/1.0/";

/// Whether `meta` still holds any retired `kei:` value.
#[cfg(feature = "xmp")]
pub(super) fn has_retired_kei_fields(meta: &XmpMeta) -> bool {
    use super::xmp_fields::KEI_XMP_NS;
    ["hidden", "archived", "mediaSubtype", "burstId"]
        .into_iter()
        .any(|name| meta.contains_property(KEI_XMP_NS, name))
}

#[cfg(feature = "xmp")]
pub(super) fn heif_ftyp_without_meta() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&24u32.to_be_bytes());
    bytes.extend_from_slice(b"ftyp");
    bytes.extend_from_slice(b"heic");
    bytes.extend_from_slice(&0u32.to_be_bytes());
    bytes.extend_from_slice(b"heic");
    bytes.extend_from_slice(b"mif1");
    bytes
}

#[cfg(not(feature = "xmp"))]
/// Minimal valid JPEG (SOI + APP0 JFIF + EOI).
pub(super) fn minimal_jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
    ]
}

#[cfg(not(feature = "xmp"))]
pub(super) fn fresh_jpeg(dir: &Path, name: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    fs::write(&path, minimal_jpeg()).unwrap();
    path
}
