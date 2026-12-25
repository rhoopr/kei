use std::collections::HashMap;
use std::sync::LazyLock;

use serde_json::{Value, json};

use super::types::{AssetItemType, AssetVersionSize};

/// `CloudKit` field names requested in every query. Each one has a reader:
/// filename resolution, rendition resources and types, sync and deletion
/// state, grouping (merged duplicates, bursts, albums), or a metadata field
/// kei writes. A field with no reader is not requested; the catalog stores
/// only these fields (`feed::stored_body`). `addedDate` is the
/// `kei manifest` `added_at` column, and kept for a planned date-added
/// option. `importedByDisplayNameEnc` and `importedByBundleIdentifierEnc`
/// name the app that imported the photo, for the `kei manifest` columns
/// users sort photos into albums by (#941).
pub(crate) const DESIRED_KEYS: &[&str] = &[
    "resJPEGFullFileType",
    "resJPEGFullRes",
    "resJPEGMedFileType",
    "resJPEGMedRes",
    "resJPEGThumbFileType",
    "resJPEGThumbRes",
    "resVidFullFileType",
    "resVidFullRes",
    "resVidMedFileType",
    "resVidMedRes",
    "resVidSmallFileType",
    "resVidSmallRes",
    "itemType",
    "filenameEnc",
    "originalOrientation",
    "resOriginalFileType",
    "resOriginalRes",
    "resOriginalAltFileType",
    "resOriginalAltRes",
    "resOriginalVidComplFileType",
    "resOriginalVidComplRes",
    "resVidComplFileType",
    "resVidComplRes",
    "isDeleted",
    "dateExpunged",
    "remappedRef",
    "recordName",
    "recordType",
    "recordChangeTag",
    "masterRef",
    "assetDate",
    "addedDate",
    "isFavorite",
    "isHidden",
    "importedByDisplayNameEnc",
    "importedByBundleIdentifierEnc",
    "burstFlags",
    "burstId",
    "captionEnc",
    "locationEnc",
    "locationV2Enc",
    "locationLatitude",
    "locationLongitude",
    "timeZoneOffset",
    "keywordsEnc",
    "extendedDescEnc",
    "adjustmentTimestampEnc",
    "containerId",
    "itemId",
];

pub(crate) static DESIRED_KEYS_VALUES: LazyLock<Vec<Value>> = LazyLock::new(|| {
    DESIRED_KEYS
        .iter()
        .map(|k| Value::String((*k).to_string()))
        .collect()
});

// Identity lookups must not lose sparse-share evidence returned by the delta API.
// Keep these fields out of the ordinary media enumeration projection.
pub(crate) static IDENTITY_LOOKUP_KEYS_VALUES: LazyLock<Vec<Value>> = LazyLock::new(|| {
    DESIRED_KEYS_VALUES
        .iter()
        .cloned()
        .chain(
            [
                "isSparsePrivateRecord",
                "linkedShareRecordName",
                "linkedShareZoneName",
                "linkedShareZoneOwner",
            ]
            .into_iter()
            .map(|key| Value::String(key.to_owned())),
        )
        .collect()
});

/// Keys the change feed asks for: every photo field kei stores, the
/// sparse-share evidence, and the album fields. iCloud returns only the
/// fields a request names, so an album without these arrives without its
/// name, kind or parent.
pub(crate) static FEED_KEYS_VALUES: LazyLock<Vec<Value>> = LazyLock::new(|| {
    IDENTITY_LOOKUP_KEYS_VALUES
        .iter()
        .cloned()
        .chain(
            ["albumNameEnc", "albumName", "albumType", "parentId"]
                .into_iter()
                .map(|key| Value::String(key.to_owned())),
        )
        .collect()
});

pub(crate) fn item_type_from_str(s: &str) -> Option<AssetItemType> {
    match s {
        "public.heic"
        | "public.heif"
        | "public.jpeg"
        | "public.png"
        | "com.adobe.raw-image"
        | "com.canon.cr2-raw-image"
        | "com.canon.crw-raw-image"
        | "com.sony.arw-raw-image"
        | "com.fuji.raw-image"
        | "com.panasonic.rw2-raw-image"
        | "com.nikon.nrw-raw-image"
        | "com.pentax.raw-image"
        | "com.nikon.raw-image"
        | "com.olympus.raw-image"
        | "com.canon.cr3-raw-image"
        | "com.olympus.or-raw-image"
        | "org.webmproject.webp" => Some(AssetItemType::Image),
        "com.apple.quicktime-movie" => Some(AssetItemType::Movie),
        _ => None,
    }
}

/// Maps logical version sizes to pre-computed `CloudKit` field names.
/// Tuple: (size, resource field, file-type field).
pub(crate) const PHOTO_VERSION_LOOKUP: &[(AssetVersionSize, &str, &str)] = &[
    (
        AssetVersionSize::Original,
        "resOriginalRes",
        "resOriginalFileType",
    ),
    (
        AssetVersionSize::Alternative,
        "resOriginalAltRes",
        "resOriginalAltFileType",
    ),
    (
        AssetVersionSize::Medium,
        "resJPEGMedRes",
        "resJPEGMedFileType",
    ),
    (
        AssetVersionSize::Thumb,
        "resJPEGThumbRes",
        "resJPEGThumbFileType",
    ),
    (
        AssetVersionSize::Adjusted,
        "resJPEGFullRes",
        "resJPEGFullFileType",
    ),
    // `resVidFull` is the video-asset spelling of an adjusted rendition; a
    // photo asset's adjusted live video is `resVidCompl` on the CPLAsset,
    // mirroring `resOriginalVidCompl` on the CPLMaster.
    (
        AssetVersionSize::LiveAdjusted,
        "resVidComplRes",
        "resVidComplFileType",
    ),
    (
        AssetVersionSize::LiveOriginal,
        "resOriginalVidComplRes",
        "resOriginalVidComplFileType",
    ),
    (
        AssetVersionSize::LiveMedium,
        "resVidMedRes",
        "resVidMedFileType",
    ),
    (
        AssetVersionSize::LiveThumb,
        "resVidSmallRes",
        "resVidSmallFileType",
    ),
];

pub(crate) const VIDEO_VERSION_LOOKUP: &[(AssetVersionSize, &str, &str)] = &[
    (
        AssetVersionSize::Original,
        "resOriginalRes",
        "resOriginalFileType",
    ),
    (
        AssetVersionSize::Adjusted,
        "resVidFullRes",
        "resVidFullFileType",
    ),
    (
        AssetVersionSize::Medium,
        "resVidMedRes",
        "resVidMedFileType",
    ),
    (
        AssetVersionSize::Thumb,
        "resVidSmallRes",
        "resVidSmallFileType",
    ),
];

pub(crate) fn encode_params(params: &HashMap<String, Value>) -> String {
    use std::borrow::Cow;

    let mut pairs: Vec<(&str, Cow<'_, str>)> = params
        .iter()
        .map(|(k, v)| {
            let val = match v {
                Value::String(s) => Cow::Borrowed(s.as_str()),
                Value::Bool(b) => Cow::Owned(b.to_string()),
                Value::Number(n) => Cow::Owned(n.to_string()),
                other => Cow::Owned(other.to_string()),
            };
            (k.as_str(), val)
        })
        .collect();
    pairs.sort_unstable_by_key(|(key, _)| *key);

    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

/// Build the request body for `/changes/zone`.
/// If `sync_token` is `None`, requests full history enumeration.
/// If `Some`, requests changes since the token.
///
/// IMPORTANT: `None` means full history. Empty string means caught-up (returns 0 records).
/// Always use `Option<&str>` with `None`, never empty string, for "no token".
pub(crate) fn build_changes_zone_request(
    zone_id: &super::cloudkit::ZoneId,
    sync_token: Option<&str>,
    results_limit: u32,
) -> Value {
    let mut zone_entry = json!({
        "zoneID": zone_id,
        "resultsLimit": results_limit,
    });
    if let Some(token) = sync_token
        && let Some(obj) = zone_entry.as_object_mut()
    {
        obj.insert("syncToken".into(), json!(token));
    }
    json!({"zones": [zone_entry]})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_item_type_from_str_images() {
        for item_type in [
            "public.heic",
            "public.heif",
            "public.jpeg",
            "public.png",
            "org.webmproject.webp",
            "com.adobe.raw-image",
            "com.canon.cr2-raw-image",
            "com.canon.cr3-raw-image",
            "com.canon.crw-raw-image",
            "com.fuji.raw-image",
            "com.nikon.nrw-raw-image",
            "com.nikon.raw-image",
            "com.olympus.or-raw-image",
            "com.olympus.raw-image",
            "com.panasonic.rw2-raw-image",
            "com.pentax.raw-image",
            "com.sony.arw-raw-image",
        ] {
            assert_eq!(
                item_type_from_str(item_type),
                Some(AssetItemType::Image),
                "{item_type}"
            );
        }
    }

    #[test]
    fn test_item_type_from_str_webp() {
        assert_eq!(
            item_type_from_str("org.webmproject.webp"),
            Some(AssetItemType::Image)
        );
    }

    #[test]
    fn test_item_type_from_str_movie() {
        assert_eq!(
            item_type_from_str("com.apple.quicktime-movie"),
            Some(AssetItemType::Movie)
        );
    }

    #[test]
    fn test_item_type_from_str_unknown() {
        assert_eq!(item_type_from_str("unknown/type"), None);
        assert_eq!(item_type_from_str(""), None);
    }

    #[test]
    fn test_encode_params_special_chars() {
        let mut params = HashMap::new();
        params.insert("q".to_string(), Value::String("hello world".to_string()));
        let encoded = encode_params(&params);
        assert_eq!(encoded, "q=hello+world");
    }

    #[test]
    fn test_encode_params_bool() {
        let mut params = HashMap::new();
        params.insert("flag".to_string(), Value::Bool(true));
        let encoded = encode_params(&params);
        assert_eq!(encoded, "flag=true");
    }

    #[test]
    fn test_encode_params_multiple_sorted() {
        let mut params = HashMap::new();
        params.insert("z".to_string(), Value::String("last".to_string()));
        params.insert("a".to_string(), Value::String("first".to_string()));
        let encoded = encode_params(&params);
        assert_eq!(encoded, "a=first&z=last");
    }

    #[test]
    fn test_item_type_all_raw_images() {
        let raw_types = [
            "com.adobe.raw-image",
            "com.canon.cr2-raw-image",
            "com.canon.crw-raw-image",
            "com.sony.arw-raw-image",
            "com.fuji.raw-image",
            "com.panasonic.rw2-raw-image",
            "com.nikon.nrw-raw-image",
            "com.pentax.raw-image",
            "com.nikon.raw-image",
            "com.olympus.raw-image",
            "com.canon.cr3-raw-image",
            "com.olympus.or-raw-image",
        ];
        for raw in raw_types {
            assert_eq!(
                item_type_from_str(raw),
                Some(AssetItemType::Image),
                "{raw} should be Image"
            );
        }
    }

    /// A photo's still sizes are JPEG renditions; a Live Photo's motion part
    /// is its video complement, with the plain video renditions as its smaller
    /// sizes.
    #[test]
    fn test_photo_version_lookup_contains_all_sizes() {
        use AssetVersionSize as Size;
        assert_eq!(
            PHOTO_VERSION_LOOKUP,
            &[
                (Size::Original, "resOriginalRes", "resOriginalFileType"),
                (
                    Size::Alternative,
                    "resOriginalAltRes",
                    "resOriginalAltFileType"
                ),
                (Size::Medium, "resJPEGMedRes", "resJPEGMedFileType"),
                (Size::Thumb, "resJPEGThumbRes", "resJPEGThumbFileType"),
                (Size::Adjusted, "resJPEGFullRes", "resJPEGFullFileType"),
                (Size::LiveAdjusted, "resVidComplRes", "resVidComplFileType"),
                (
                    Size::LiveOriginal,
                    "resOriginalVidComplRes",
                    "resOriginalVidComplFileType"
                ),
                (Size::LiveMedium, "resVidMedRes", "resVidMedFileType"),
                (Size::LiveThumb, "resVidSmallRes", "resVidSmallFileType"),
            ]
        );
    }

    #[test]
    fn test_video_version_lookup_has_expected_sizes() {
        use AssetVersionSize as Size;
        assert_eq!(
            VIDEO_VERSION_LOOKUP,
            &[
                (Size::Original, "resOriginalRes", "resOriginalFileType"),
                (Size::Adjusted, "resVidFullRes", "resVidFullFileType"),
                (Size::Medium, "resVidMedRes", "resVidMedFileType"),
                (Size::Thumb, "resVidSmallRes", "resVidSmallFileType"),
            ]
        );
    }

    #[test]
    fn rendition_fields_are_requested_for_every_mapping() {
        for (_, resource, file_type) in PHOTO_VERSION_LOOKUP.iter().chain(VIDEO_VERSION_LOOKUP) {
            assert!(DESIRED_KEYS.contains(resource), "{resource}");
            assert!(DESIRED_KEYS.contains(file_type), "{file_type}");
        }
    }

    #[test]
    fn test_desired_keys_contains_critical_fields() {
        // Fields essential for the download pipeline
        let critical = [
            "resOriginalRes",
            "resOriginalFileType",
            "itemType",
            "filenameEnc",
            "assetDate",
            "isDeleted",
        ];
        for field in critical {
            assert!(
                DESIRED_KEYS.contains(&field),
                "Missing critical field: {field}"
            );
        }
    }

    #[test]
    fn live_adjusted_maps_to_the_photo_asset_vidcompl_fields() {
        let (_, res_field, type_field) = PHOTO_VERSION_LOOKUP
            .iter()
            .find(|(size, ..)| *size == AssetVersionSize::LiveAdjusted)
            .expect("LiveAdjusted must be mapped");
        assert_eq!(*res_field, "resVidComplRes");
        assert_eq!(*type_field, "resVidComplFileType");
        for field in ["resVidComplRes", "resVidComplFileType"] {
            assert!(
                DESIRED_KEYS.contains(&field),
                "LiveAdjusted field not requested: {field}"
            );
        }
    }

    #[test]
    fn adjusted_video_asset_still_maps_to_the_vidfull_fields() {
        let (_, res_field, type_field) = VIDEO_VERSION_LOOKUP
            .iter()
            .find(|(size, ..)| *size == AssetVersionSize::Adjusted)
            .expect("Adjusted must be mapped");
        assert_eq!(*res_field, "resVidFullRes");
        assert_eq!(*type_field, "resVidFullFileType");
    }

    #[test]
    fn test_build_changes_zone_request_without_token() {
        use super::super::cloudkit::ZoneId;
        let zone_id = ZoneId::named("PrimarySync");
        let body = build_changes_zone_request(&zone_id, None, 200);
        let zones = body["zones"].as_array().unwrap();
        assert_eq!(zones.len(), 1);
        let entry = &zones[0];
        assert_eq!(entry["zoneID"], json!({"zoneName": "PrimarySync"}));
        assert_eq!(entry["resultsLimit"], 200);
        assert!(entry.get("syncToken").is_none());
    }

    #[test]
    fn test_build_changes_zone_request_with_token() {
        use super::super::cloudkit::ZoneId;
        let zone_id = ZoneId::named("PrimarySync");
        let body = build_changes_zone_request(&zone_id, Some("tok_abc"), 200);
        let zones = body["zones"].as_array().unwrap();
        assert_eq!(zones.len(), 1);
        let entry = &zones[0];
        assert_eq!(entry["zoneID"], json!({"zoneName": "PrimarySync"}));
        assert_eq!(entry["resultsLimit"], 200);
        assert_eq!(entry["syncToken"], "tok_abc");
    }
}
