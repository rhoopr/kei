//! Fuzz entry points that exercise the production writer and preservation checks.

use super::boxes::{find_meta_layout, is_heif_content};
use super::items::parse_iloc;
use super::validate_rewrite_preserves_non_xmp_items;
use super::xmp_write::{locate_xmp, rewrite_xmp};

/// Fuzz-only driver that exercises [`rewrite_xmp`] with a fixed XMP marker and
/// asserts the writer's safety contract, rather than merely that it does not
/// crash. A rejected rewrite must emit nothing. A rewrite counts as accepted
/// only when the check before publication passes, as in production, because
/// that check alone refuses damaged layouts such as an item inside `meta`. An
/// accepted rewrite must keep the container HEIF, make the written packet
/// readable again, and keep every other item's bytes by a comparison of its
/// own.
/// Compiled only for the fuzz harness; absent from production builds.
#[cfg(feature = "__fuzz_internals")]
pub(crate) fn fuzz_rewrite_xmp_preserves(input: &[u8]) {
    const MARKER: &[u8] = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF><rdf:Description><xmp:Rating xmlns:xmp='http://ns.adobe.com/xap/1.0/'>3</xmp:Rating></rdf:Description></rdf:RDF></x:xmpmeta>";
    let mut output = Vec::new();
    if rewrite_xmp(input, MARKER, &mut output).is_err() {
        assert!(
            output.is_empty(),
            "a rejected HEIC rewrite must not emit bytes"
        );
        return;
    }
    if validate_rewrite_preserves_non_xmp_items(input, &output).is_err() {
        return;
    }
    assert!(
        is_heif_content(&output),
        "writer output must remain HEIF content"
    );
    let (packet, after) = fuzz_items(&output);
    assert_eq!(
        packet.map(<[u8]>::trim_ascii_end),
        Some(MARKER),
        "the written XMP packet must be locatable and round-trip"
    );
    for item in fuzz_items(input).1 {
        assert!(
            after.contains(&item),
            "accepted rewrite changed item {}",
            item.0
        );
    }
}

/// The XMP packet through the writer's own locator (`locate_xmp`), and every
/// other file-stored item's ID and bytes, read straight from the item table.
#[cfg(feature = "__fuzz_internals")]
#[allow(clippy::type_complexity, reason = "One caller takes it apart at once.")]
fn fuzz_items(bytes: &[u8]) -> (Option<&[u8]>, Vec<(u32, Vec<Option<&[u8]>>)>) {
    let Ok((_, iinf, iloc, iref, primary_item_id, _)) = find_meta_layout(bytes) else {
        return (None, Vec::new());
    };
    let (Ok((location, xmp_item_id, ..)), Ok(layout)) = (
        locate_xmp(bytes, iinf, iloc, iref, primary_item_id, bytes.len()),
        parse_iloc(bytes, iloc),
    ) else {
        return (None, Vec::new());
    };
    let slice = |start: usize, length: usize| bytes.get(start..start.checked_add(length)?);
    let packet = location.and_then(|found| slice(found.extent_start, found.extent_length));
    let items = layout
        .items
        .iter()
        .filter(|item| item.construction_method == 0 && Some(item.item_id) != xmp_item_id)
        .map(|item| {
            let extents = item.extents.iter().map(|extent| {
                let start = item.base_offset.checked_add(extent.offset)?;
                slice(start.try_into().ok()?, extent.length.try_into().ok()?)
            });
            (item.item_id, extents.collect())
        })
        .collect();
    (packet, items)
}
