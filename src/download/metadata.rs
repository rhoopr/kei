//! Embedded metadata (XMP + native EXIF/IPTC reconciliation).
//!
//! With the default `xmp` feature, JPEG / PNG / TIFF / MP4 / MOV run through
//! Adobe's XMPFiles implementation, which reconciles XMP with native EXIF/IPTC
//! blocks so EXIF-only consumers still see values like `Rating`, GPS, and
//! `DateTimeOriginal`. HEIC / HEIF / AVIF route through the ISO-BMFF helper in
//! [`super::heif`].
//!
//! Without the `xmp` feature, kei still writes the native EXIF subset supported
//! by `little_exif` for JPEG/TIFF and quietly skips formats that need XMP
//! serialization.
//!
//! Owners: `probe` reads existing fields; `source_gps` decodes source EXIF;
//! `values` holds write values; `xmp_fields` owns managed XMP properties.
//! `embedded` dispatches to format writers, which prepare output through
//! `prepared`. Only `prepared` publishes embedded replacements. `sidecar`
//! owns sidecar preparation, ownership, and publication. `formats` owns
//! content detection. Child production dependencies are one-way.
//!
//! Shared test fixtures live in `test_support`. The audited datetime
//! conversion stays in this file so its `UNSAFE.md` entry stays valid.

mod embedded;
mod exif_bounds;
mod formats;
#[cfg(all(feature = "__fuzz_internals", feature = "xmp"))]
mod fuzz;
#[cfg(all(test, feature = "xmp"))]
mod heif_memory_tests;
#[cfg(feature = "xmp")]
mod heif_writer;
#[cfg(feature = "xmp")]
mod movie_layout;
#[cfg(not(feature = "xmp"))]
mod native_writer;
#[cfg(feature = "xmp")]
mod png_layout;
mod prepared;
mod probe;
#[cfg(feature = "xmp")]
mod sidecar;
#[cfg(feature = "xmp")]
mod source_gps;
mod still_layout;
#[cfg(test)]
mod test_support;
mod values;
#[cfg(feature = "xmp")]
mod xmp_fields;
#[cfg(feature = "xmp")]
mod xmp_writer;

pub(super) use embedded::prepare_metadata_with_expected_fingerprint;
pub(crate) use formats::is_embed_writable_path;
pub(super) use prepared::{EmbedTemp, PreparedMetadataFile, free_embed_temp_path};
pub(crate) use prepared::{is_embed_temp_name, is_lasting_refusal};

fn is_missing_native_metadata(error: &std::io::Error) -> bool {
    let message = error.to_string();
    message.contains("No EXIF data found") || message.contains("No metadata found")
}

/// little_exif's reason for rejecting an EXIF block, on one line for logs.
/// For a sub-IFD it nests the inner error's debug form after a line break,
/// such as `Could not decode SubIFD EXIF:\n Custom { kind: Other, error:
/// "Illegal format for known tag! …" }`; this keeps the heading and the
/// quoted message (#1352). An IFD inside a sub-IFD, such as the Interop IFD
/// inside the Exif IFD, nests one level deeper, so each level is unwrapped
/// in turn. Formatted only when a log or message uses it.
struct LittleExifReason<'a>(&'a std::io::Error);

impl std::fmt::Display for LittleExifReason<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut text = self.0.to_string();
        loop {
            let Some((heading, quoted)) = text.split_once('\n').and_then(|(heading, rest)| {
                let (_, quoted) = rest.split_once('"')?;
                let (quoted, _) = quoted.rsplit_once('"')?;
                Some((heading, quoted))
            }) else {
                break;
            };
            write!(f, "{}: ", heading.trim().trim_end_matches(':'))?;
            text = unescape_debug_str(quoted);
        }
        let mut words = text.split_whitespace();
        if let Some(first) = words.next() {
            f.write_str(first)?;
        }
        words.try_for_each(|word| write!(f, " {word}"))
    }
}

/// Undo the escapes `{:?}` adds to a string's contents.
fn unescape_debug_str(escaped: &str) -> String {
    let mut out = String::with_capacity(escaped.len());
    let mut chars = escaped.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(other @ ('\\' | '"' | '\'')) => out.push(other),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(all(feature = "__fuzz_internals", feature = "xmp"))]
pub(crate) use fuzz::{
    fuzz_heif_probe, fuzz_jpeg_rewrite, fuzz_movie_rewrite, fuzz_png_rewrite, fuzz_sidecar_merge,
    fuzz_tiff_rewrite,
};
pub(in crate::download) use probe::original_orientation_missing;
pub(crate) use probe::{ExifProbe, probe_exif};
#[cfg(all(test, feature = "xmp"))]
pub(super) use probe::{HeifNativeCaptureTime, RejectedHeifExif};
#[cfg(feature = "xmp")]
pub(crate) use sidecar::{SidecarReplacementBlocked, write_sidecar};
#[cfg(feature = "__fuzz_internals")]
pub(crate) use source_gps::fuzz_tiff_source_gps;
#[cfg(feature = "xmp")]
pub(crate) use source_gps::read_source_gps;
#[cfg(feature = "xmp")]
pub(crate) use values::SourceGpsMetadata;
pub(crate) use values::{GpsCoords, MetadataWrite};
#[cfg(feature = "xmp")]
pub(crate) use xmp_writer::native_exif_unreadable;
#[cfg(all(test, feature = "xmp"))]
pub(crate) use xmp_writer::{ToolkitWriteHook, after_toolkit_write, take_after_toolkit_write};

/// EXIF stores datetimes as `"YYYY:MM:DD HH:MM:SS"`; XMP wants ISO 8601
/// `"YYYY-MM-DDTHH:MM:SS"`. Best-effort conversion — on malformed input we
/// return the original so XMP Toolkit can reject it with a clear error.
#[allow(
    clippy::indexing_slicing,
    reason = "indices 4, 7, 10 are provably in-bounds under the `bytes.len() == 19` guard"
)]
#[cfg(feature = "xmp")]
fn exif_datetime_to_iso(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() == 19 && bytes[4] == b':' && bytes[7] == b':' && bytes[10] == b' ' {
        let mut out = s.to_owned();
        // SAFETY: `out` is a freshly-owned String with no aliases. The length
        // check above proves indices 4, 7, 10 are in-bounds, and the
        // replacement bytes are all valid 7-bit ASCII, so UTF-8
        // well-formedness is preserved.
        unsafe {
            let b = out.as_bytes_mut();
            b[4] = b'-';
            b[7] = b'-';
            b[10] = b'T';
        }
        out
    } else {
        s.to_owned()
    }
}

/// Whether an explicitly requested metadata repair may replace an existing
/// embedded capture timestamp.
#[must_use]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum CaptureTimestampRepair {
    #[default]
    Preserve,
    ReplaceWithCaptureLocal,
}

#[cfg(test)]
mod little_exif_reason_tests {
    use super::LittleExifReason;

    fn little_exif_reason(error: &std::io::Error) -> String {
        LittleExifReason(error).to_string()
    }

    #[test]
    fn keeps_the_heading_and_the_quoted_reason_of_a_nested_error() {
        let error = std::io::Error::other(
            "Could not decode SubIFD EXIF:\n Custom { kind: Other, error: \"Illegal format for known tag! Tag: SceneType([]) Expected: UNDEF Got: INT16U\" }",
        );
        assert_eq!(
            little_exif_reason(&error),
            "Could not decode SubIFD EXIF: Illegal format for known tag! Tag: SceneType([]) Expected: UNDEF Got: INT16U"
        );
        let error = std::io::Error::other(
            "Could not decode SubIFD EXIF:\n Error { kind: UnexpectedEof, message: \"failed to fill whole buffer\" }",
        );
        assert_eq!(
            little_exif_reason(&error),
            "Could not decode SubIFD EXIF: failed to fill whole buffer"
        );
    }

    #[test]
    fn unwraps_an_ifd_nested_inside_a_sub_ifd() {
        let inner = std::io::Error::other(
            "Could not decode SubIFD INTEROP:\n Custom { kind: Other, error: \"Illegal format for known tag! Tag: InteroperabilityIndex\" }",
        );
        let error = std::io::Error::other(format!("Could not decode SubIFD EXIF:\n {inner:?}"));
        assert_eq!(
            little_exif_reason(&error),
            "Could not decode SubIFD EXIF: Could not decode SubIFD INTEROP: Illegal format for known tag! Tag: InteroperabilityIndex"
        );
    }

    #[test]
    fn puts_any_other_reason_on_one_line() {
        let error = std::io::Error::other("Unknown file format\n  for this  file");
        assert_eq!(
            little_exif_reason(&error),
            "Unknown file format for this file"
        );
    }
}
