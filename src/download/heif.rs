//! ISO-BMFF helpers for reading and safely updating metadata in HEIC / HEIF /
//! AVIF files.
//!
//! Adobe's XMP Toolkit has no HEIF handler, so kei parses the HEIF item map
//! itself. The writer edits only the selected metadata item and raw box
//! headers. All other boxes and payloads are copied byte-for-byte.
//!
//! Ownership stays inside this facade and its child modules. Every file read
//! (source GPS, the probe and the writer) goes through `stream`'s
//! `FileLayout`, so all of them select the same XMP and Exif items. In-memory
//! layout and references use `boxes`, `items`, and `relationships`; native
//! Exif repair is in `exif` and XMP writes in `xmp_write`. Production
//! children do not depend on test builders or on `oracle`, the test-only
//! item-map decoder built on [`mp4_atom`].

#![allow(
    clippy::map_err_ignore,
    reason = "Malformed untrusted bytes are reduced to stable typed layout errors at this boundary."
)]
#![allow(
    clippy::type_complexity,
    reason = "The parser returns a fixed group of layout coordinates used together for one rewrite."
)]

mod boxes;
mod exif;
#[cfg(feature = "__fuzz_internals")]
mod fuzz;
mod items;
#[cfg(test)]
mod oracle;
mod relationships;
mod stream;
#[cfg(test)]
mod test_support;
mod xmp_write;

#[cfg(test)]
use mp4_atom::FourCC;

pub(crate) use boxes::{is_heif_content, is_heif_path};
#[cfg(feature = "__fuzz_internals")]
pub(crate) use fuzz::fuzz_rewrite_xmp_preserves;

pub(crate) use stream::{ExifTiff, FileLayout};
#[cfg(test)]
pub(crate) use test_support::{
    apple_multi_exif_heic, apple_multi_xmp_heic, apple_tmap_conflicting_xmp_heic,
    heic_with_exif_items, heic_with_short_scene_type, heic_with_short_scene_type_and, ref_box,
    set_test_file_item_extent,
};
#[cfg(test)]
pub(crate) use xmp_write::rewrite_xmp;

/// Check that `rewritten` keeps every item payload of `input` except the
/// primary image's XMP packet, and every opaque `meta` sub-box, byte for
/// byte. This is the check the writer runs before publication, over
/// in-memory bytes for tests and the fuzz harness.
#[cfg(any(test, feature = "__fuzz_internals"))]
pub(crate) fn validate_rewrite_preserves_non_xmp_items(
    input: &[u8],
    rewritten: &[u8],
) -> Result<(), HeifError> {
    let mut source = std::io::Cursor::new(input);
    let mut output = std::io::Cursor::new(rewritten);
    let before = FileLayout::read(&mut source, input.len() as u64)?;
    let after = FileLayout::read(&mut output, rewritten.len() as u64)?;
    before.validate(&mut source, &after, &mut output, None)
}

/// Typed failures from the HEIC writer. Each variant names the precise mode
/// so call-site logging and any future fall-back logic can distinguish
/// "file is truncated" from "kei's own re-encoder failed" from "this isn't
/// a HEIC at all" — instead of grepping anyhow strings.
#[derive(Debug, thiserror::Error)]
pub(crate) enum HeifError {
    #[error(
        "This HEIC file's metadata is too large for kei to handle safely, so kei leaves the file as it is ({kind} needs {bytes} bytes; the limit is {budget})"
    )]
    MetadataLimit {
        kind: &'static str,
        bytes: u64,
        budget: usize,
    },
    #[cfg(test)]
    #[error("Could not read HEIC metadata box `{kind}`: {source}")]
    MetaSubBoxDecode {
        kind: FourCC,
        #[source]
        source: mp4_atom::Error,
    },

    /// A damaged file, or a layout kei does not support. All of them end the
    /// same way for the user, so `reason` goes to the DEBUG log only.
    #[error("This HEIC file's metadata is damaged or stored in a way kei does not support")]
    InvalidLayout { reason: &'static str },

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Classify bounded metadata refusals through anyhow context at the owner boundary.
#[must_use]
pub(crate) fn classify_heif_metadata_limit(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<HeifError>()
        .is_some_and(|error| matches!(error, HeifError::MetadataLimit { .. }))
}

/// Whether the writer refused the file's item layout. That answer depends only
/// on the bytes, so the caller need not retry the same bytes every cycle.
#[must_use]
pub(crate) fn classify_heif_layout_refusal(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<HeifError>()
        .is_some_and(|error| matches!(error, HeifError::InvalidLayout { .. }))
}

#[derive(Debug)]
pub(crate) struct ExifCaptureTime {
    pub(crate) datetime_original: Option<String>,
    pub(crate) subseconds_original: Option<String>,
    pub(crate) offset_time_original: Option<String>,
}

fn invalid_layout(reason: &'static str) -> HeifError {
    tracing::debug!(reason, "Refused a HEIC layout");
    HeifError::InvalidLayout { reason }
}

#[cfg(test)]
mod tests {

    #[tracing_test::traced_test]
    #[test]
    fn a_layout_refusal_logs_its_reason_and_shows_one_sentence() {
        let error = super::invalid_layout("iloc box is truncated");
        assert!(logs_contain("DEBUG"));
        assert!(logs_contain("iloc box is truncated"));
        assert_eq!(
            error.to_string(),
            "This HEIC file's metadata is damaged or stored in a way kei does not support"
        );
    }

    #[test]
    fn classify_heif_metadata_limit_preserves_context_and_rejects_text_matches() {
        let bounded = anyhow::Error::new(super::HeifError::MetadataLimit {
            kind: "test packet",
            bytes: 9 * 1024 * 1024,
            budget: 8 * 1024 * 1024,
        })
        .context("probe context");
        assert!(super::classify_heif_metadata_limit(&bounded));
        assert!(!super::classify_heif_metadata_limit(&anyhow::anyhow!(
            "HEIF metadata exceeds the bounded rewrite limits"
        )));
        assert!(!super::classify_heif_metadata_limit(&anyhow::Error::new(
            super::invalid_layout("unsupported item map")
        )));
    }
}
