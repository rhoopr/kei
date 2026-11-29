//! Extract metadata from iCloud CloudKit records.
//!
//! Maps iCloud-specific fields (e.g. `isFavorite`, `captionEnc`, `locationEnc`,
//! `assetSubtype`) into the canonical `AssetMetadata` schema. `provider_data`
//! holds only facts kei derives itself (explicit field absence and original
//! orientation evidence), never raw provider fields.

use serde_json::{Value, json};
use std::sync::Arc;

use crate::state::types::embedded_absence;
use crate::state::{AssetMetadata, VersionSizeKey};

use super::asset::f64_to_millis_datetime;
use super::enc;

/// Source identifier stored on every iCloud-sourced asset record.
pub const SOURCE: &str = "icloud";

/// Extract `AssetMetadata` from an iCloud CPLMaster + CPLAsset record pair.
///
/// `master_fields` is the `fields` object of the CPLMaster record; `asset_fields`
/// is the `fields` object of the CPLAsset record. Most metadata lives on the
/// asset record; the master record is consulted as fallback.
pub fn extract(master_fields: &Value, asset_fields: &Value) -> AssetMetadata {
    let mut meta = AssetMetadata {
        source: Some(Arc::<str>::from(SOURCE)),
        ..AssetMetadata::default()
    };

    meta.is_favorite = bool_field(asset_fields, "isFavorite").unwrap_or(false);
    if meta.is_favorite {
        // Apple uses a boolean favorite flag. Mapping to a 5-star rating lets
        // downstream consumers (Immich, XMP sidecars) render favorites
        // consistently without special-casing iCloud.
        meta.rating = Some(5);
    }
    meta.is_hidden = change_flag_is_set(asset_fields, "isHidden");
    meta.is_deleted = change_flag_is_set(asset_fields, "isDeleted");
    meta.deleted_at = f64_field(asset_fields, "dateExpunged").and_then(f64_to_millis_datetime);

    if let Some(loc) = enc::decode_location_with_fallback(asset_fields) {
        meta.latitude = Some(loc.latitude);
        meta.longitude = Some(loc.longitude);
        meta.altitude = loc.altitude;
    }

    meta.timezone_offset =
        i64_field(asset_fields, "timeZoneOffset").and_then(|v| i32::try_from(v).ok());

    meta.title = enc::decode_string(asset_fields, "captionEnc");
    meta.description = enc::decode_string(asset_fields, "extendedDescEnc");

    if let Some(keywords) = enc::decode_keywords(asset_fields)
        && !keywords.is_empty()
    {
        meta.keywords = serde_json::to_string(&keywords).ok();
    }

    meta.media_subtype = map_media_subtype(asset_fields);
    meta.burst_id = string_field(asset_fields, "burstId");

    meta.provider_data = collect_provider_data(master_fields, asset_fields);
    meta.refresh_hash();
    meta
}

/// PHAssetMediaSubtype bit flags. Values match Apple's PhotoKit enum as
/// observed in CloudKit responses.
mod subtype {
    pub const PANORAMA: u64 = 1;
    pub const HDR: u64 = 1 << 1;
    pub const SCREENSHOT: u64 = 1 << 2;
    pub const LIVE_PHOTO: u64 = 1 << 3;
    pub const PORTRAIT: u64 = 1 << 4;
    pub const VIDEO_HIGH_FRAME_RATE: u64 = 1 << 17;
    pub const VIDEO_TIMELAPSE: u64 = 1 << 18;
}

/// Priority-ordered mapping: specific subtypes resolve first so a photo tagged
/// as both Portrait and HDR reports as Portrait.
const MEDIA_SUBTYPE_MAP: &[(u64, &str)] = &[
    (subtype::PORTRAIT, "portrait"),
    (subtype::LIVE_PHOTO, "live_photo"),
    (subtype::SCREENSHOT, "screenshot"),
    (subtype::HDR, "hdr"),
    (subtype::PANORAMA, "panorama"),
    (subtype::VIDEO_HIGH_FRAME_RATE, "slo_mo"),
    (subtype::VIDEO_TIMELAPSE, "timelapse"),
];

/// Apple's `assetSubtypeV2` / `assetSubtype` integer bit-flag enum mapped to
/// canonical string values. Unknown values leave `media_subtype` as `None`;
/// the raw integer is preserved in `provider_data` for downstream use.
fn map_media_subtype(fields: &Value) -> Option<String> {
    let raw = u64_field(fields, "assetSubtypeV2").or_else(|| u64_field(fields, "assetSubtype"))?;
    MEDIA_SUBTYPE_MAP
        .iter()
        .find(|(flag, _)| raw & flag != 0)
        .map(|(_, name)| (*name).into())
}

fn collect_provider_data(master_fields: &Value, asset_fields: &Value) -> Option<String> {
    let mut obj = serde_json::Map::new();
    let empty = |key: &str| {
        asset_fields
            .get(key)
            .and_then(|field| field.get("value"))
            .is_some_and(|value| value.is_null() || value.as_str() == Some(""))
    };
    let mut absent = 0_u8;
    if [
        "locationV2Enc",
        "locationEnc",
        "locationLatitude",
        "locationLongitude",
    ]
    .into_iter()
    .all(empty)
    {
        absent |= embedded_absence::GPS;
    }
    if bool_field(asset_fields, "isFavorite") == Some(false) {
        absent |= embedded_absence::RATING;
    }
    if empty("captionEnc") {
        absent |= embedded_absence::TITLE;
    }
    if empty("extendedDescEnc") && empty("captionEnc") {
        absent |= embedded_absence::DESCRIPTION;
    }
    if empty("keywordsEnc")
        || enc::decode_keywords(asset_fields).is_some_and(|values| values.is_empty())
    {
        absent |= embedded_absence::KEYWORDS;
    }
    if absent != 0 {
        obj.insert("kei_explicit_absence".into(), json!(absent));
    }
    // Only the master's original resource describes unrendered original pixels.
    // An asset-level resource takes precedence in extract_versions, so even an
    // identically named asset resource must not inherit the master's orientation.
    if asset_fields.get("resOriginalRes").is_none()
        && let Some(orientation) =
            u64_field(master_fields, "originalOrientation").filter(|value| (1..=8).contains(value))
        && let Some(checksum) = master_fields
            .pointer("/resOriginalRes/value/fileChecksum")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        && matches!(
            master_fields
                .pointer("/resOriginalFileType/value")
                .and_then(Value::as_str),
            Some("public.jpeg" | "public.tiff")
        )
    {
        obj.insert(
            "kei_original_orientation".into(),
            json!({"checksum":checksum, "orientation":orientation}),
        );
    }
    if obj.is_empty() {
        None
    } else {
        serde_json::to_string(&Value::Object(obj)).ok()
    }
}

/// Return only orientation evidence bound to this exact untransformed original.
/// Legacy catalogue orientation alone is not rendition provenance.
pub(crate) fn original_orientation(
    metadata: &AssetMetadata,
    version: VersionSizeKey,
    checksum: &str,
) -> Option<u8> {
    if version != VersionSizeKey::Original || metadata.source.as_deref() != Some(SOURCE) {
        return None;
    }
    let data: Value = serde_json::from_str(metadata.provider_data.as_deref()?).ok()?;
    let proof = data.get("kei_original_orientation")?;
    if proof.get("checksum")?.as_str()? != checksum || checksum.trim().is_empty() {
        return None;
    }
    proof
        .get("orientation")?
        .as_u64()
        .filter(|value| (1..=8).contains(value))
        .and_then(|value| u8::try_from(value).ok())
}

/// Missing or malformed provider fields are unobserved, never clear authority.
pub(crate) fn explicit_metadata_absence(metadata: &AssetMetadata) -> u8 {
    if metadata.source.as_deref() != Some(SOURCE) {
        return 0;
    }
    metadata
        .provider_data
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value.get("kei_explicit_absence").and_then(Value::as_u64))
        .and_then(|value| u8::try_from(value).ok())
        .unwrap_or_default()
}

/// Only boolean true and integer 1 assert a remote deletion or visibility flag.
pub(super) fn change_flag_is_set(fields: &Value, key: &str) -> bool {
    fields
        .get(key)
        .and_then(|field| field.get("value"))
        .is_some_and(|value| value.as_bool() == Some(true) || value.as_i64() == Some(1))
}

fn bool_field(fields: &Value, key: &str) -> Option<bool> {
    let entry = fields.get(key)?.get("value")?;
    match entry {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => Some(n.as_i64().map(|v| v != 0).unwrap_or(false)),
        _ => None,
    }
}

fn f64_field(fields: &Value, key: &str) -> Option<f64> {
    fields.get(key)?.get("value")?.as_f64()
}

fn u64_field(fields: &Value, key: &str) -> Option<u64> {
    fields.get(key)?.get("value")?.as_u64()
}

fn i64_field(fields: &Value, key: &str) -> Option<i64> {
    fields.get(key)?.get("value")?.as_i64()
}

fn string_field(fields: &Value, key: &str) -> Option<String> {
    fields
        .get(key)?
        .get("value")?
        .as_str()
        .map(std::string::ToString::to_string)
}

#[cfg(test)]
mod tests {
    #[test]
    fn explicit_field_absence_survives_roundtrip_without_treating_missing_as_removed() {
        use crate::state::types::embedded_absence;
        let unknown = super::extract(&serde_json::json!({}), &serde_json::json!({}));
        assert_eq!(super::explicit_metadata_absence(&unknown), 0);
        let invalid = super::extract(
            &serde_json::json!({}),
            &serde_json::json!({"keywordsEnc":{"value":"not-base64","type":"ENCRYPTED_BYTES"},"isFavorite":{"value":"invalid"}}),
        );
        assert_eq!(super::explicit_metadata_absence(&invalid), 0);
        let cleared = super::extract(
            &serde_json::json!({}),
            &serde_json::json!({
                "isFavorite":{"value":0},"captionEnc":{"value":null},"extendedDescEnc":{"value":null},"keywordsEnc":{"value":null},
                "locationV2Enc":{"value":null},"locationEnc":{"value":null},"locationLatitude":{"value":null},"locationLongitude":{"value":null}
            }),
        );
        let reopened = serde_json::from_str(&serde_json::to_string(&cleared).unwrap()).unwrap();
        assert_eq!(
            super::explicit_metadata_absence(&reopened),
            embedded_absence::RATING
                | embedded_absence::TITLE
                | embedded_absence::DESCRIPTION
                | embedded_absence::KEYWORDS
                | embedded_absence::GPS
        );
        assert_eq!(cleared.compute_hash(), reopened.compute_hash());
    }
    use super::*;
    use base64::Engine;
    use plist::Value as PlistValue;

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn bplist(value: PlistValue) -> Vec<u8> {
        let mut out = Vec::new();
        plist::to_writer_binary(&mut out, &value).unwrap();
        out
    }

    #[test]
    fn extract_sets_source_icloud() {
        let m = extract(&json!({}), &json!({}));
        assert_eq!(m.source.as_deref(), Some("icloud"));
    }

    #[test]
    fn extract_maps_favorite_to_rating_5() {
        let m = extract(&json!({}), &json!({"isFavorite": {"value": 1}}));
        assert!(m.is_favorite);
        assert_eq!(m.rating, Some(5));
    }

    #[test]
    fn extract_not_favorite_leaves_rating_none() {
        let m = extract(&json!({}), &json!({"isFavorite": {"value": 0}}));
        assert!(!m.is_favorite);
        assert_eq!(m.rating, None);
    }

    #[test]
    fn extract_hidden_and_deleted_flags() {
        let m = extract(
            &json!({}),
            &json!({
                "isHidden": {"value": 1},
                "isDeleted": {"value": 1},
                "dateExpunged": {"value": 1_700_000_000_000_f64},
            }),
        );
        assert!(m.is_hidden);
        assert!(m.is_deleted);
        assert!(m.deleted_at.is_some());
    }

    #[test]
    fn extract_location_from_plist() {
        let mut dict = plist::Dictionary::new();
        dict.insert("lat".into(), PlistValue::Real(10.0));
        dict.insert("lon".into(), PlistValue::Real(-20.0));
        dict.insert("alt".into(), PlistValue::Real(5.0));
        let bp = bplist(PlistValue::Dictionary(dict));
        let m = extract(
            &json!({}),
            &json!({"locationEnc": {"value": b64(&bp), "type": "ENCRYPTED_BYTES"}}),
        );
        assert_eq!(m.latitude, Some(10.0));
        assert_eq!(m.longitude, Some(-20.0));
        assert_eq!(m.altitude, Some(5.0));
    }

    #[test]
    fn extract_location_from_plain_fallback() {
        let m = extract(
            &json!({}),
            &json!({
                "locationLatitude": {"value": 1.0},
                "locationLongitude": {"value": 2.0},
            }),
        );
        assert_eq!(m.latitude, Some(1.0));
        assert_eq!(m.longitude, Some(2.0));
        assert_eq!(m.altitude, None);
    }

    #[test]
    fn extract_caption_and_description() {
        let m = extract(
            &json!({}),
            &json!({
                "captionEnc": {"value": "title", "type": "STRING"},
                "extendedDescEnc": {"value": "longer", "type": "STRING"},
            }),
        );
        assert_eq!(m.title.as_deref(), Some("title"));
        assert_eq!(m.description.as_deref(), Some("longer"));
    }

    #[test]
    fn extract_keywords_serializes_as_json_array() {
        let bp = bplist(PlistValue::Array(vec![
            PlistValue::String("a".into()),
            PlistValue::String("b".into()),
        ]));
        let m = extract(
            &json!({}),
            &json!({"keywordsEnc": {"value": b64(&bp), "type": "ENCRYPTED_BYTES"}}),
        );
        assert_eq!(m.keywords.as_deref(), Some(r#"["a","b"]"#));
    }

    #[test]
    fn extract_keywords_empty_stays_none() {
        let bp = bplist(PlistValue::Array(vec![]));
        let m = extract(
            &json!({}),
            &json!({"keywordsEnc": {"value": b64(&bp), "type": "ENCRYPTED_BYTES"}}),
        );
        assert_eq!(m.keywords, None);
    }

    #[test]
    fn extract_timezone() {
        let m = extract(&json!({}), &json!({"timeZoneOffset": {"value": -28800}}));
        assert_eq!(m.timezone_offset, Some(-28800));
    }

    #[test]
    fn extract_media_subtype_portrait() {
        let m = extract(&json!({}), &json!({"assetSubtypeV2": {"value": 16}}));
        assert_eq!(m.media_subtype.as_deref(), Some("portrait"));
    }

    #[test]
    fn extract_media_subtype_live_photo() {
        let m = extract(&json!({}), &json!({"assetSubtypeV2": {"value": 8}}));
        assert_eq!(m.media_subtype.as_deref(), Some("live_photo"));
    }

    #[test]
    fn extract_media_subtype_falls_back_to_v1() {
        let m = extract(&json!({}), &json!({"assetSubtype": {"value": 4}}));
        assert_eq!(m.media_subtype.as_deref(), Some("screenshot"));
    }

    #[test]
    fn extract_media_subtype_unknown_bit_is_none() {
        // Bit 5 (value 32) is not one of the canonical subtype flags.
        let m = extract(&json!({}), &json!({"assetSubtype": {"value": 32}}));
        assert_eq!(m.media_subtype, None);
    }

    #[test]
    fn extract_media_subtype_none_flags_is_none() {
        let m = extract(&json!({}), &json!({"assetSubtype": {"value": 0}}));
        assert_eq!(m.media_subtype, None);
    }

    #[test]
    fn extract_burst_id_plain() {
        let m = extract(&json!({}), &json!({"burstId": {"value": "burst_abc"}}));
        assert_eq!(m.burst_id.as_deref(), Some("burst_abc"));
    }

    #[test]
    fn extract_provider_data_never_copies_raw_provider_fields() {
        let m = extract(
            &json!({"originalOrientation": {"value": 6}}),
            &json!({
                "remappedRef": {"value": {"recordName": "R1"}},
                "burstFlags": {"value": 3},
                "assetSubtype": {"value": 4},
                "adjustmentSimpleDataEnc": {"value": "ZGF0YQ==", "type": "ENCRYPTED_BYTES"},
                "containerId": {"value": "c1"},
            }),
        );
        assert_eq!(m.provider_data, None);
        assert_eq!(m.media_subtype.as_deref(), Some("screenshot"));
    }

    #[test]
    fn extract_provider_data_none_when_no_unmapped_fields() {
        let m = extract(&json!({}), &json!({}));
        assert_eq!(m.provider_data, None);
    }

    #[test]
    fn extract_populates_metadata_hash() {
        let m = extract(&json!({}), &json!({"isFavorite": {"value": 1}}));
        assert!(m.metadata_hash.is_some());
    }
}
