//! Test-only item-map decoder, independent of the production parser.
//!
//! Production reads HEIF metadata through `stream::FileLayout`, whose `iinf`
//! and `iloc` parsing lives in `items`. This module decodes the same boxes
//! with [`mp4_atom`] instead, so tests can read back what the writer produced
//! without trusting the parser that planned the write. Item selection still
//! uses the production rules in `relationships`: the point is an independent
//! decode of the item map, not a second policy. ExifTool is the other
//! independent reader (see `xmp_write`'s tests).

use super::boxes::find_meta_layout;
use super::relationships::{select_exif_item_id, select_xmp_item_id};
use super::{HeifError, invalid_layout};
use mp4_atom::{Atom, Buf, DecodeMaybe, FourCC, Header, Iinf, Iloc};

#[derive(Clone, Copy)]
enum Item {
    Xmp,
    Exif,
}

/// Locate the primary image's embedded XMP packet, if any. Returns the raw
/// RDF/XML payload of the `mime` item with content_type
/// `"application/rdf+xml"` that [`select_xmp_item_id`] resolves to the primary
/// image.
pub(crate) fn extract_xmp_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    extract_xmp_strict(bytes).unwrap_or_default()
}

/// Strict variant of [`extract_xmp_bytes`] that distinguishes "the primary
/// image has no XMP item" (`Ok(None)`) from a file that cannot be resolved:
/// `Err(MetaSubBoxDecode)` when the iinf/iloc structure fails to decode, and
/// `Err(InvalidLayout)` when several packets are equally plausible candidates
/// for the primary image.
pub(crate) fn extract_xmp_strict(bytes: &[u8]) -> Result<Option<Vec<u8>>, HeifError> {
    extract_item(bytes, Item::Xmp)
}

/// The TIFF inside the primary image's native Exif item, decoded through
/// [`mp4_atom`]. HEIF prefixes the item with a four-byte offset from the end
/// of that field to the TIFF header.
pub(crate) fn exif_tiff_bytes(bytes: &[u8]) -> Result<Option<Vec<u8>>, HeifError> {
    let Some(payload) = extract_item(bytes, Item::Exif)? else {
        return Ok(None);
    };
    let offset = payload
        .get(..4)
        .and_then(|prefix| prefix.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or_else(|| invalid_layout("Exif item offset is truncated"))?;
    let start = usize::try_from(offset)
        .ok()
        .and_then(|offset| offset.checked_add(4))
        .ok_or_else(|| invalid_layout("Exif TIFF offset overflows"))?;
    payload
        .get(start..)
        .map(|tiff| Some(tiff.to_vec()))
        .ok_or_else(|| invalid_layout("Exif TIFF offset is outside the item"))
}

fn extract_item(bytes: &[u8], item: Item) -> Result<Option<Vec<u8>>, HeifError> {
    let mut cursor: &[u8] = bytes;
    while cursor.has_remaining() {
        let Some(header) = Header::decode_maybe(&mut cursor).ok().flatten() else {
            return Ok(None);
        };
        let body_size = header.size.unwrap_or(cursor.remaining());
        if body_size > cursor.remaining() {
            return Ok(None);
        }
        if header.kind == FourCC::new(b"meta") {
            let Some(body) = cursor.get(..body_size) else {
                return Ok(None);
            };
            // HEIC has at most one top-level `meta` box; stop either way.
            return extract_from_meta(bytes, body, item);
        }
        cursor.advance(body_size);
    }
    Ok(None)
}

/// Pull the iinf + iloc out of a `meta` box body and resolve the item's
/// extents against the original file bytes. Walks the meta sub-boxes by
/// header and decodes only `iinf` and `iloc`.
///
/// Returns `Err(MetaSubBoxDecode)` if iinf or iloc decode fails, and
/// `Ok(None)` for legitimately-absent XMP (no iinf, no XMP item, etc).
fn extract_from_meta(
    file_bytes: &[u8],
    meta_body: &[u8],
    item: Item,
) -> Result<Option<Vec<u8>>, HeifError> {
    let mut cursor: &[u8] = meta_body;

    // Two on-the-wire formats for `meta`:
    //   - ISO/IEC 14496-12: 4-byte version+flags, then sub-boxes (first is hdlr).
    //   - Apple QuickTime: starts with hdlr directly, no version+flags.
    // Detect by peeking offset 4..8 for "hdlr"; same heuristic as
    // mp4_atom::Meta::decode_body.
    if cursor.len() >= 8 && cursor.get(4..8) != Some(b"hdlr".as_slice()) {
        if cursor.len() < 4 {
            return Ok(None);
        }
        cursor.advance(4);
    }

    // Skip hdlr; we don't need its contents.
    let Some(hdlr) = Header::decode_maybe(&mut cursor).ok().flatten() else {
        return Ok(None);
    };
    let hdlr_size = hdlr.size.unwrap_or(cursor.remaining());
    if hdlr_size > cursor.remaining() {
        return Ok(None);
    }
    cursor.advance(hdlr_size);

    let mut iinf: Option<Iinf> = None;
    let mut iloc: Option<Iloc> = None;
    while cursor.has_remaining() {
        let Some(h) = Header::decode_maybe(&mut cursor).ok().flatten() else {
            return Ok(None);
        };
        let sz = h.size.unwrap_or(cursor.remaining());
        if sz > cursor.remaining() {
            return Ok(None);
        }
        let Some(body) = cursor.get(..sz) else {
            return Ok(None);
        };
        if h.kind == FourCC::new(b"iinf") {
            iinf = Some(Iinf::decode_body(&mut &body[..]).map_err(|source| {
                HeifError::MetaSubBoxDecode {
                    kind: FourCC::new(b"iinf"),
                    source,
                }
            })?);
        } else if h.kind == FourCC::new(b"iloc") {
            iloc = Some(Iloc::decode_body(&mut &body[..]).map_err(|source| {
                HeifError::MetaSubBoxDecode {
                    kind: FourCC::new(b"iloc"),
                    source,
                }
            })?);
        }
        cursor.advance(sz);
    }

    let (Some(iinf), Some(iloc)) = (iinf, iloc) else {
        return Ok(None);
    };
    let item_id = match item {
        Item::Xmp => {
            let xmp_item_ids: Vec<u32> = iinf
                .item_infos
                .iter()
                .filter(|e| {
                    e.item_type == Some(FourCC::new(b"mime"))
                        && e.content_type.as_deref() == Some("application/rdf+xml")
                })
                .map(|e| e.item_id)
                .collect();
            if xmp_item_ids.is_empty() {
                return Ok(None);
            }
            match find_meta_layout(file_bytes) {
                Ok((_, _, _, iref, primary_item_id, _)) => {
                    match select_xmp_item_id(file_bytes, iref, primary_item_id, &xmp_item_ids)? {
                        Some(item_id) => item_id,
                        None => return Ok(None),
                    }
                }
                // Without a resolvable item graph there is no association to
                // read, so a lone packet still answers for the primary image.
                Err(err) => match xmp_item_ids.as_slice() {
                    [item_id] => *item_id,
                    _ => return Err(err),
                },
            }
        }
        Item::Exif => {
            let known: Vec<u32> = iinf.item_infos.iter().map(|e| e.item_id).collect();
            let exif_item_ids: Vec<u32> = iinf
                .item_infos
                .iter()
                .filter(|e| e.item_type == Some(FourCC::new(b"Exif")))
                .map(|e| e.item_id)
                .collect();
            if exif_item_ids.is_empty() {
                return Ok(None);
            }
            let (_, _, _, iref, primary_item_id, _) = find_meta_layout(file_bytes)?;
            match select_exif_item_id(file_bytes, iref, primary_item_id, &exif_item_ids, &known)? {
                Some(item_id) => item_id,
                None => return Ok(None),
            }
        }
    };
    let Some(loc) = iloc.item_locations.iter().find(|l| l.item_id == item_id) else {
        return Ok(None);
    };
    if loc.data_reference_index != 0 {
        return Err(invalid_layout("item uses an external data reference"));
    }
    if loc.construction_method != 0 {
        return Ok(None);
    }
    let extents = match item {
        // The XMP reader has always read the first extent only.
        Item::Xmp => &loc.extents[..loc.extents.len().min(1)],
        Item::Exif => &loc.extents[..],
    };
    if extents.is_empty() {
        return Ok(None);
    }
    let mut payload = Vec::new();
    for extent in extents {
        let (Ok(base), Ok(offset), Ok(length)) = (
            usize::try_from(loc.base_offset),
            usize::try_from(extent.offset),
            usize::try_from(extent.length),
        ) else {
            return Ok(None);
        };
        let Some(range) = base
            .checked_add(offset)
            .and_then(|start| Some(start..start.checked_add(length)?))
        else {
            return Ok(None);
        };
        let Some(bytes) = file_bytes.get(range) else {
            return Ok(None);
        };
        payload.extend_from_slice(bytes);
    }
    Ok(Some(payload))
}

#[cfg(test)]
mod tests {
    use super::exif_tiff_bytes;
    use crate::download::heif::FileLayout;

    #[test]
    fn exif_oracle_agrees_with_the_production_reader() {
        let tiff = crate::test_helpers::minimal_tiff_with_source_gps();
        for (name, bytes) in [
            (
                "sample",
                include_bytes!("../../../tests/data/sample.heic").to_vec(),
            ),
            (
                "Apple HDR capture",
                include_bytes!("../../../tests/data/apple-hdr-gainmap.heic").to_vec(),
            ),
            (
                "several Exif items",
                crate::download::heif::apple_multi_exif_heic(&tiff),
            ),
        ] {
            let mut source = std::io::Cursor::new(&bytes);
            let production = FileLayout::read(&mut source, bytes.len() as u64)
                .and_then(|layout| layout.tiff(&mut source))
                .unwrap();
            assert!(production.is_some(), "{name}");
            assert_eq!(exif_tiff_bytes(&bytes).unwrap(), production, "{name}");
        }
    }
}
