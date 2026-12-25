use std::path::PathBuf;

use tempfile::TempDir;

use crate::download::error::DownloadError;

use super::{
    classify_magic, detect_error_sentinel, parse_content_range_start,
    rejecting_content_type_reason, validate_downloaded_file,
};

fn validate_downloaded_content(
    part_path: &std::path::Path,
    download_path: &std::path::Path,
) -> Result<(), DownloadError> {
    validate_with_content_type(part_path, download_path, None)
}

fn validate_with_content_type(
    part_path: &std::path::Path,
    download_path: &std::path::Path,
    content_type: Option<&str>,
) -> Result<(), DownloadError> {
    let mut file = std::fs::File::open(part_path).map_err(|e| DownloadError::Disk(Box::new(e)))?;
    validate_downloaded_file(&mut file, download_path, content_type)
}

// --- Content validation tests ---

fn write_temp_file(name: &str, content: &[u8]) -> (PathBuf, PathBuf, TempDir) {
    let dir = TempDir::new().unwrap();
    let part_path = dir.path().join(format!("{name}.part"));
    let download_path = dir.path().join(name);
    std::fs::write(&part_path, content).unwrap();
    (part_path, download_path, dir)
}

#[test]
fn validate_rejects_html_for_unknown_extension() {
    let (part, dest, _dir) = write_temp_file("file.xyz", b"<!DOCTYPE html><html>");
    let err = validate_downloaded_content(&part, &dest).unwrap_err();
    assert!(matches!(err, DownloadError::InvalidContent { .. }));
}

#[test]
fn validate_accepts_xml_for_unknown_extension() {
    // AAE files are XML plists — should not be rejected
    let (part, dest, _dir) = write_temp_file("photo.aae", b"<?xml version=\"1.0\"?>");
    assert!(validate_downloaded_content(&part, &dest).is_ok());
}

#[test]
fn validate_rejects_json_error_envelope_as_jpeg() {
    let body = b"{\"error\": \"Forbidden\", \"code\": 403}";
    let (part, dest, _dir) = write_temp_file("photo.jpg", body);
    let err = validate_downloaded_content(&part, &dest).unwrap_err();
    match err {
        DownloadError::InvalidContent { reason, .. } => {
            assert!(
                reason.contains("JSON error envelope"),
                "expected JSON-sentinel reason, got: {reason}"
            );
        }
        other => panic!("expected InvalidContent, got {other:?}"),
    }
}

#[test]
fn detect_error_sentinel_unit() {
    assert!(detect_error_sentinel(b"<!doctype html>").is_some());
    assert!(detect_error_sentinel(b"<!DOCTYPE HTML>").is_some());
    assert!(detect_error_sentinel(b"<html><body>x</body></html>").is_some());
    assert!(detect_error_sentinel(b"  \n<HTML>").is_some());
    assert!(detect_error_sentinel(b"{\"error\": 1}").is_some());
    assert!(detect_error_sentinel(b"{\"ERROR\": 1}").is_some());
    assert!(detect_error_sentinel(b"{\"errors\":[]}").is_some());
    assert!(detect_error_sentinel(b"{\"message\":\"foo\"}").is_some());
    assert!(detect_error_sentinel(b"{\"code\":403}").is_some());

    // Valid starts that must NOT be flagged
    assert!(detect_error_sentinel(b"<?xml version=\"1.0\"?>").is_none());
    assert!(detect_error_sentinel(&[0xFF, 0xD8, 0xFF, 0xE0]).is_none());
    assert!(detect_error_sentinel(b"").is_none());
    // A JSON-looking body that isn't an error envelope should pass through
    assert!(detect_error_sentinel(b"{\"width\":1024}").is_none());
}

#[test]
fn rejecting_content_type_reason_classifies_error_document_types() {
    assert_eq!(
        rejecting_content_type_reason("text/html; charset=utf-8"),
        Some("HTML")
    );
    assert_eq!(
        rejecting_content_type_reason("Application/JSON"),
        Some("JSON")
    );
    assert_eq!(
        rejecting_content_type_reason("application/problem+json"),
        Some("JSON")
    );

    assert_eq!(rejecting_content_type_reason("image/jpeg"), None);
    assert_eq!(
        rejecting_content_type_reason("application/octet-stream"),
        None
    );
}

#[test]
fn validate_rejects_empty_file() {
    for name in ["empty.jpg", "empty.aae", "empty.xyz"] {
        let (part, dest, _dir) = write_temp_file(name, b"");
        let err = validate_downloaded_content(&part, &dest).unwrap_err();
        assert!(
            matches!(&err, DownloadError::InvalidContent { reason, .. }
                if reason.contains("empty (zero bytes)")),
            "{name}: {err}"
        );
    }
}

/// Build a 12-byte ISO-BMFF-style header with `box_type` at offset 4.
fn mov_header(box_type: &[u8; 4]) -> [u8; 12] {
    let mut buf = [0u8; 12];
    buf[0..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x08]);
    buf[4..8].copy_from_slice(box_type);
    buf
}

#[test]
fn classify_magic_accepts_mov_ftyp() {
    assert_eq!(classify_magic("mov", &mov_header(b"ftyp")), Some(true));
}

#[test]
fn classify_magic_accepts_mov_classic_qt_atoms() {
    // Live photos and HEVC MOVs from iCloud commonly begin with a classic
    // QuickTime atom instead of `ftyp` (see issue #247).
    for atom in [b"wide", b"mdat", b"moov", b"free", b"skip", b"pnot"] {
        assert_eq!(
            classify_magic("mov", &mov_header(atom)),
            Some(true),
            "{:?} should be accepted as a classic QuickTime top-level atom",
            std::str::from_utf8(atom).unwrap(),
        );
    }
}

#[test]
fn classify_magic_rejects_mov_unknown_atom() {
    // An unrecognized box type should still warn — we accept only the
    // documented QuickTime top-level atoms plus ISO-BMFF `ftyp`.
    assert_eq!(classify_magic("mov", &mov_header(b"xxxx")), Some(false));
}

#[test]
fn classify_magic_rejects_mov_too_short() {
    assert_eq!(
        classify_magic("mov", &[0x00, 0x00, 0x00, 0x08]),
        Some(false)
    );
}

#[test]
fn classify_magic_heic_requires_ftyp() {
    // HEIC/HEIF are strict ISO-BMFF: classic QuickTime atoms are not valid.
    assert_eq!(classify_magic("heic", &mov_header(b"wide")), Some(false));
    assert_eq!(classify_magic("heif", &mov_header(b"mdat")), Some(false));
    assert_eq!(classify_magic("heic", &mov_header(b"ftyp")), Some(true));
}

#[test]
fn classify_magic_mp4_requires_ftyp() {
    // MP4/M4V are strict ISO-BMFF: no classic QuickTime atom acceptance.
    assert_eq!(classify_magic("mp4", &mov_header(b"wide")), Some(false));
    assert_eq!(classify_magic("m4v", &mov_header(b"moov")), Some(false));
    assert_eq!(classify_magic("mp4", &mov_header(b"ftyp")), Some(true));
}

#[test]
fn classify_magic_dng_accepts_tiff_magic() {
    // DNG is TIFF-based; accept both byte orders.
    assert_eq!(
        classify_magic("dng", &[0x49, 0x49, 0x2A, 0x00, 0x08, 0x00]),
        Some(true),
    );
    assert_eq!(
        classify_magic("dng", &[0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x08]),
        Some(true),
    );
}

#[test]
fn classify_magic_dng_rejects_non_tiff_header() {
    assert_eq!(
        classify_magic("dng", &[0xFF, 0xD8, 0xFF, 0xE0]),
        Some(false)
    );
}

#[test]
fn classify_magic_unknown_extension_returns_none() {
    assert_eq!(classify_magic("bin", &[0x00, 0x01, 0x02, 0x03]), None);
    assert_eq!(classify_magic("", &[0xFF, 0xD8]), None);
    assert_eq!(classify_magic("aae", b"<?xml version=\"1.0\"?>"), None);
}

#[test]
fn parse_content_range_start_accepts_valid_byte_ranges() {
    assert_eq!(parse_content_range_start("bytes 4-7/8"), Some(4));
    assert_eq!(parse_content_range_start("Bytes 100-179/*"), Some(100));
}

#[test]
fn parse_content_range_start_rejects_malformed_ranges() {
    assert_eq!(parse_content_range_start("items 4-7/8"), None);
    assert_eq!(parse_content_range_start("bytes 7-4/8"), None);
    assert_eq!(parse_content_range_start("bytes */8"), None);
    assert_eq!(parse_content_range_start("bytes 4-7"), None);
}

#[test]
fn classify_magic_basic_image_types() {
    assert_eq!(classify_magic("jpg", &[0xFF, 0xD8]), Some(true));
    assert_eq!(classify_magic("jpeg", &[0xFF, 0xD8]), Some(true));
    assert_eq!(classify_magic("jpg", &[0x89, 0x50]), Some(false));
    assert_eq!(classify_magic("png", &[0x89, 0x50, 0x4E, 0x47]), Some(true),);
    assert_eq!(classify_magic("gif", b"GIF89a"), Some(true));
    assert_eq!(classify_magic("gif", b"GIF77a"), Some(false));
}

#[test]
fn validate_accepts_known_media_with_mismatched_heic_extension() {
    // Non-ftyp header with .heic extension is not HEIC, but it is valid
    // QuickTime media. Keep Apple's advertised filename and warn.
    let mut buf = [0u8; 12];
    buf[0..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x08]);
    buf[4..8].copy_from_slice(b"wide");
    let (part, dest, _dir) = write_temp_file("photo.heic", &buf);
    assert!(validate_downloaded_content(&part, &dest).is_ok());
}

#[test]
fn validate_accepts_known_media_with_mismatched_jpeg_extension() {
    let (part, dest, _dir) = write_temp_file(
        "photo.jpg",
        &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A],
    );
    assert!(validate_downloaded_content(&part, &dest).is_ok());
}

/// The download is complete, so contents kei does not know are saved, with
/// one warning that names the photo and says what to do.
#[test]
#[tracing_test::traced_test]
fn validate_saves_contents_kei_does_not_know_with_a_warning() {
    // Bytes of another camera's raw format, a header that only starts like
    // markup, and plain text.
    let bodies: [&[u8]; 4] = [
        b"FUJIFILMCCD-RAW 0201",
        &[0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77],
        &[b'<', 0x00, 0x01, 0x02],
        b"not media bytes",
    ];
    for (index, body) in bodies.into_iter().enumerate() {
        let name = format!("IMG_{index}.JPG");
        let (part, dest, _dir) = write_temp_file(&name, body);
        validate_with_content_type(&part, &dest, Some("application/octet-stream")).unwrap();
        logs_assert(|lines: &[&str]| {
            let warnings: Vec<_> = lines.iter().filter(|line| line.contains(&name)).collect();
            match warnings.as_slice() {
                [line]
                    if line.contains("WARN")
                        && line.contains("kei does not know this kind of file")
                        && line.contains("run `kei reconcile`") =>
                {
                    Ok(())
                }
                other => Err(format!("{name}: {other:?}")),
            }
        });
    }
}

/// A web page, XML or JSON in place of a photo is refused, by its content or
/// by the content type the server gave.
#[test]
fn validate_rejects_markup_and_json_in_place_of_a_photo() {
    let bodies: [(&[u8], Option<&str>); 7] = [
        (b"<?xml version=\"1.0\"?>", None),
        (b"<Error><Code>AccessDenied", None),
        (b"\n  <body>", None),
        (b"\xEF\xBB\xBF<?xml version=", None),
        (b"{\"status\": 503}", None),
        (b"[{\"reason\":\"x\"}]", None),
        (b"Access denied", Some("application/xml; charset=utf-8")),
    ];
    for (body, content_type) in bodies {
        for name in ["photo.jpg", "clip.MOV", "raw.dng"] {
            let (part, dest, _dir) = write_temp_file(name, body);
            let err = validate_with_content_type(&part, &dest, content_type).unwrap_err();
            assert!(
                matches!(&err, DownloadError::InvalidContent { reason, .. }
                    if reason.contains("in place of a ")),
                "{name} {body:?}: {err}"
            );
        }
    }
}

/// The check for XML and JSON never refuses a photo kei knows, or a format
/// that is text by nature.
#[test]
fn validate_accepts_text_formats_and_photos_served_as_xml() {
    for (name, body) in [
        ("drawing.svg", &b"<svg xmlns=\"http"[..]),
        ("photo.aae", b"<?xml version=\"1.0\"?>"),
        ("photo.raf", b"FUJIFILMCCD-RAW "),
        ("photo.jpg", &[0xFF, 0xD8, 0xFF, 0xE0]),
    ] {
        let (part, dest, _dir) = write_temp_file(name, body);
        validate_with_content_type(&part, &dest, Some("text/xml")).unwrap();
    }
}

#[test]
fn validate_accepts_tiff_little_endian() {
    let (part, dest, _dir) = write_temp_file("photo.tiff", &[0x49, 0x49, 0x2A, 0x00, 0x08, 0x00]);
    assert!(validate_downloaded_content(&part, &dest).is_ok());
}

/// End-to-end regression for issue #247: the exact header Wouter reported
/// (`00 00 00 08 77 69 64 65` == `0x00000008 "wide"`) on a live-photo MOV
/// must validate cleanly, with no warning worth following up on.
#[test]
fn validate_accepts_hevc_live_photo_mov_header_issue_247() {
    let header = [0x00, 0x00, 0x00, 0x08, 0x77, 0x69, 0x64, 0x65];
    let (part, dest, _dir) = write_temp_file("IMG_1410_HEVC.MOV", &header);
    assert!(validate_downloaded_content(&part, &dest).is_ok());
    // Confirm the classifier treats this header as a positive match, not
    // just a tolerated warning.
    assert_eq!(classify_magic("mov", &header), Some(true));
}

#[test]
fn validate_accepts_tiff_big_endian() {
    let (part, dest, _dir) = write_temp_file("photo.tif", &[0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x08]);
    assert!(validate_downloaded_content(&part, &dest).is_ok());
}

#[test]
fn validate_accepts_webp() {
    let mut buf = [0u8; 16];
    buf[0..4].copy_from_slice(b"RIFF");
    buf[4..8].copy_from_slice(&[0x00, 0x00, 0x00, 0x00]); // file size (irrelevant)
    buf[8..12].copy_from_slice(b"WEBP");
    let (part, dest, _dir) = write_temp_file("photo.webp", &buf);
    assert!(validate_downloaded_content(&part, &dest).is_ok());
}
