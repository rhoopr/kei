use std::sync::Arc;

use crate::dates::{LocalTime, Timestamp};
use serde_json::Value;

use super::cloudkit::Record;
use super::enc;
use super::metadata;
use super::queries::{PHOTO_VERSION_LOOKUP, VIDEO_VERSION_LOOKUP, item_type_from_str};
use super::types::{AssetItemType, AssetVersion, AssetVersionSize, ChangeReason};
use crate::photo_metadata::AssetMetadata;

/// Type alias for the versions map.
///
/// Most assets have 1-3 versions (original + optional medium/thumb +
/// optional live photo), so a compact vector keeps the representation simple.
pub type VersionsMap = Vec<(AssetVersionSize, AssetVersion)>;

/// Sparse-share metadata is evidence, not a resolved master or deletion proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SparseShareEvidence {
    /// A sparse marker and a share link. The target is unverified.
    Linked(SparseShareLink),
    /// Share metadata was present but its marker or link was unusable.
    Malformed,
}

#[derive(Clone, PartialEq, Eq)]
struct SparseShareId(Box<str>);

/// An opaque, unverified share link. Debug output never includes provider IDs.
#[derive(Clone, PartialEq, Eq)]
pub struct SparseShareLink {
    record_name: SparseShareId,
    zone_name: SparseShareId,
}

impl std::fmt::Debug for SparseShareLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SparseShareLink(<redacted>)")
    }
}

impl SparseShareLink {
    /// The linked record's zone and record name.
    pub(crate) fn target(&self) -> (&str, &str) {
        (&self.zone_name.0, &self.record_name.0)
    }
}

impl SparseShareEvidence {
    pub(crate) fn from_fields(fields: &Value) -> Option<Self> {
        let has_link = [
            "linkedShareRecordName",
            "linkedShareZoneName",
            "linkedShareZoneOwner",
        ]
        .iter()
        .any(|key| fields.get(key).is_some());
        let marker = fields.get("isSparsePrivateRecord");
        let marker_value = marker
            .and_then(|field| field.get("value"))
            .and_then(Value::as_i64);
        if !has_link && (marker.is_none() || marker_value == Some(0)) {
            return None;
        }
        let identifier = |key: &str| {
            fields
                .get(key)?
                .get("value")?
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(|s| SparseShareId(s.into()))
        };
        let link = (marker_value == Some(1))
            .then(|| {
                Some(SparseShareLink {
                    record_name: identifier("linkedShareRecordName")?,
                    zone_name: identifier("linkedShareZoneName")?,
                })
            })
            .flatten();
        Some(link.map_or(Self::Malformed, Self::Linked))
    }
}

/// A photo or video asset from iCloud.
///
/// Fields are ordered for optimal memory layout:
/// - Heap types first (`Arc<str>`, `Option<Box<str>>`)
/// - `VersionsMap`
/// - f64 primitives
/// - Small enums last
///
/// Record IDs are `Arc<str>` so downstream consumers (producer dedup,
/// `DownloadTask`, deferred state writes) can share the same allocation via
/// refcount bumps instead of re-cloning IDs at every stage boundary.
#[derive(Debug, Clone)]
pub struct PhotoAsset {
    // Heap types first
    record_name: Arc<str>,
    asset_record_name: Arc<str>,
    filename: Option<Box<str>>,
    // Metadata behind Arc so downstream consumers (AssetRecord, the
    // pipeline's metadata-hash comparisons) can share the same
    // allocation via refcount bumps. Immutable after construction.
    asset_metadata: Arc<AssetMetadata>,
    versions: VersionsMap,
    // f64 primitives
    asset_date_ms: Option<f64>,
    // Small enum (1 byte)
    item_type_val: Option<AssetItemType>,
}

/// Decode filename from `CloudKit`'s `filenameEnc` field.
/// Apple uses either plain STRING or base64-encoded `ENCRYPTED_BYTES` depending
/// on the user's iCloud configuration.
///
/// An empty string is treated as missing so downstream path construction
/// routes through the fingerprint fallback rather than producing a
/// directory-only path like `2026-04-19/` or an extension-only hidden file
/// like `.JPG`.
fn decode_filename(fields: &Value) -> Option<String> {
    let name = enc::decode_string(fields, "filenameEnc")?;
    if name.is_empty() {
        return None;
    }
    Some(name)
}

/// Convert an `f64` millisecond timestamp to an instant, returning `None`
/// if the value is out of range.
pub(crate) fn f64_to_millis_datetime(ms: f64) -> Option<Timestamp> {
    crate::dates::from_unix_millis_f64(ms)
}

/// Whether the original is a photo or a video, by iCloud's type, else by the
/// filename's extension, else by the versions iCloud made of it. `None` when
/// none of them tells, so nothing that leaves out photos or videos may leave
/// it out (#1406).
fn resolve_item_type(
    master_fields: &Value,
    asset_fields: &Value,
    filename: Option<&str>,
) -> Option<AssetItemType> {
    master_fields
        .get("itemType")
        .and_then(|f| f.get("value"))
        .and_then(Value::as_str)
        .and_then(item_type_from_str)
        .or_else(|| item_type_from_extension(filename?))
        .or_else(|| {
            let has = |field| {
                [master_fields, asset_fields]
                    .iter()
                    .any(|fields| fields.get(field).is_some())
            };
            if has("resOriginalVidComplRes") {
                // Only a Live Photo has a motion video.
                Some(AssetItemType::Image)
            } else if ["resVidFullRes", "resVidMedRes", "resVidSmallRes"]
                .into_iter()
                .any(has)
            {
                Some(AssetItemType::Movie)
            } else {
                None
            }
        })
}

fn item_type_from_extension(filename: &str) -> Option<AssetItemType> {
    let extension = std::path::Path::new(filename).extension()?.to_str()?;
    match extension.to_ascii_lowercase().as_str() {
        "heic" | "heif" | "avif" | "jpg" | "jpeg" | "png" | "webp" | "gif" | "tif" | "tiff"
        | "bmp" | "dng" | "cr2" | "cr3" | "crw" | "nef" | "nrw" | "arw" | "raf" | "rw2" | "orf"
        | "pef" => Some(AssetItemType::Image),
        "mov" | "mp4" | "m4v" | "mpg" | "mpeg" | "avi" | "3gp" | "3g2" | "mts" | "m2ts" => {
            Some(AssetItemType::Movie)
        }
        _ => None,
    }
}

/// Pre-parse version URLs at construction so `PhotoAsset` carries no raw
/// JSON, reducing per-asset memory and making `versions()` infallible.
/// Incomplete entries (missing URL or checksum) are logged and skipped;
/// the caller sees an empty map rather than a runtime error.
/// Placeholder URL scheme for versions rebuilt from catalog records. It is
/// never fetched: transfers use URLs from a fresh record lookup.
pub(crate) const STORED_URL_PREFIX: &str = "kei-stored:";

/// `require_url` is false only for catalog records, which never retain
/// download URLs. Their versions carry an empty URL and are refreshed by
/// record lookup before any transfer.
fn extract_versions_with(
    item_type: Option<AssetItemType>,
    master_fields: &Value,
    asset_fields: &Value,
    record_name: &str,
    require_url: bool,
) -> VersionsMap {
    let lookup = if item_type == Some(AssetItemType::Movie) {
        VIDEO_VERSION_LOOKUP
    } else {
        PHOTO_VERSION_LOOKUP
    };

    let mut versions = VersionsMap::with_capacity(4);
    for (key, res_field, type_field) in lookup {
        // Asset record has adjusted versions; master has originals.
        // Prefer asset record so adjusted/edited versions take priority.
        let fields = if asset_fields.get(res_field).is_some() {
            asset_fields
        } else if master_fields.get(res_field).is_some() {
            master_fields
        } else {
            continue;
        };

        let res_entry = fields
            .get(res_field)
            .and_then(|f| f.get("value"))
            .unwrap_or(&Value::Null);
        if res_entry.is_null() {
            continue;
        }

        let size = if let Some(s) = res_entry.get("size").and_then(Value::as_u64) {
            s
        } else {
            tracing::warn!(
                asset = %crate::redact::alias(record_name),
                field = format_args!("{res_field}.size"),
                "iCloud left out the file size for one version of a photo or video; skipping that version"
            );
            continue;
        };

        let url: Box<str> = match res_entry.get("downloadURL").and_then(Value::as_str) {
            Some(u) => match validate_download_url(u) {
                Ok(()) => u.into(),
                Err(reason) => {
                    tracing::warn!(
                        asset = %crate::redact::alias(record_name),
                        field = format_args!("{res_field}.downloadURL"),
                        host = %crate::redact::host(u),
                        reason,
                        "iCloud gave an unexpected download link for one version of a photo or video; skipping that version"
                    );
                    continue;
                }
            },
            None if !require_url => Box::from(""),
            None => {
                tracing::warn!(
                    asset = %crate::redact::alias(record_name),
                    field = format_args!("{res_field}.downloadURL"),
                    "iCloud left out the download link for one version of a photo or video; skipping that version"
                );
                continue;
            }
        };

        let checksum: Box<str> = match res_entry.get("fileChecksum").and_then(Value::as_str) {
            Some(c) if !c.is_empty() => c.into(),
            Some(_) => {
                tracing::warn!(
                    asset = %crate::redact::alias(record_name),
                    field = format_args!("{res_field}.fileChecksum"),
                    "iCloud left out the checksum for one version of a photo or video; skipping that version"
                );
                continue;
            }
            None => {
                tracing::warn!(
                    asset = %crate::redact::alias(record_name),
                    field = format_args!("{res_field}.fileChecksum"),
                    "iCloud left out the checksum for one version of a photo or video; skipping that version"
                );
                continue;
            }
        };

        let asset_type: Arc<str> = match fields
            .get(type_field)
            .and_then(|f| f.get("value"))
            .and_then(Value::as_str)
        {
            Some(s) if !s.is_empty() => Arc::<str>::from(s),
            _ => {
                tracing::warn!(
                    asset = %crate::redact::alias(record_name),
                    field = %type_field,
                    "iCloud left out the file type for one version of a photo or video; skipping that version"
                );
                continue;
            }
        };

        // Stored versions stand in for their URL with the resource checksum,
        // so path derivation still tells distinct resources apart.
        let url = if url.is_empty() {
            format!("{STORED_URL_PREFIX}{checksum}").into_boxed_str()
        } else {
            url
        };
        versions.push((
            *key,
            AssetVersion {
                size,
                url,
                asset_type,
                checksum,
            },
        ));
    }
    versions
}

/// Validate that a CloudKit-provided download URL is a usable https URL. On
/// reject, returns a short reason suitable for a log line. Any host is
/// allowed: the session's cookies are only sent to the domains that set them.
pub(crate) fn validate_download_url(raw: &str) -> Result<(), &'static str> {
    let parsed = url::Url::parse(raw).map_err(|_e| "malformed URL")?;
    // Tests, and the kill-test build, serve media from a local HTTP server.
    #[cfg(any(test, feature = "__test_kill_points"))]
    if parsed.scheme() == "http" && parsed.host_str().is_some_and(is_test_loopback_host) {
        return Ok(());
    }
    if parsed.scheme() != "https" {
        return Err("non-https scheme");
    }
    Ok(())
}

#[cfg(any(test, feature = "__test_kill_points"))]
fn is_test_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "::1" | "[::1]" | "localhost")
}

impl PhotoAsset {
    /// Metadata extracted at construction time, shared by every rendition.
    #[must_use]
    pub fn metadata_arc(&self) -> Arc<AssetMetadata> {
        Arc::clone(&self.asset_metadata)
    }

    /// Construct from raw JSON values (used by tests).
    #[cfg(test)]
    pub fn new(master_record: Value, asset_record: Value) -> Self {
        let record_name: Arc<str> = master_record["recordName"].as_str().unwrap_or("").into();
        let master_fields = master_record.get("fields").cloned().unwrap_or(Value::Null);
        let asset_fields = asset_record.get("fields").cloned().unwrap_or(Value::Null);
        let filename = decode_filename(&master_fields).map(String::into_boxed_str);
        let item_type_val = resolve_item_type(&master_fields, &asset_fields, filename.as_deref());
        let asset_date_ms = asset_fields["assetDate"]["value"].as_f64();
        let versions = extract_versions_with(
            item_type_val,
            &master_fields,
            &asset_fields,
            &record_name,
            true,
        );
        let asset_metadata = Arc::new(metadata::extract(&master_fields, &asset_fields));
        let asset_record_name: Arc<str> = asset_record["recordName"]
            .as_str()
            .unwrap_or(record_name.as_ref())
            .into();
        Self {
            record_name,
            asset_record_name,
            filename,
            asset_metadata,
            item_type_val,
            asset_date_ms,
            versions,
        }
    }

    /// Construct from typed `Record` structs (used by album pagination).
    pub fn from_records(master: super::cloudkit::Record, asset: &super::cloudkit::Record) -> Self {
        Self::build(master, asset, true)
    }

    /// Rebuild an asset from catalog records stored without download URLs.
    /// Its versions carry empty URLs and must not be used for transfer.
    pub(crate) fn from_stored_records(
        master: super::cloudkit::Record,
        asset: &super::cloudkit::Record,
    ) -> Self {
        Self::build(master, asset, false)
    }

    fn build(
        master: super::cloudkit::Record,
        asset: &super::cloudkit::Record,
        require_url: bool,
    ) -> Self {
        let filename = decode_filename(&master.fields).map(String::into_boxed_str);
        let item_type_val = resolve_item_type(&master.fields, &asset.fields, filename.as_deref());
        let asset_date_ms = asset
            .fields
            .get("assetDate")
            .and_then(|f| f.get("value"))
            .and_then(Value::as_f64);
        let versions = extract_versions_with(
            item_type_val,
            &master.fields,
            &asset.fields,
            &master.record_name,
            require_url,
        );
        let asset_metadata = Arc::new(metadata::extract(&master.fields, &asset.fields));
        Self {
            record_name: Arc::from(master.record_name),
            asset_record_name: Arc::from(asset.record_name.as_str()),
            filename,
            asset_metadata,
            item_type_val,
            asset_date_ms,
            versions,
        }
    }

    /// Metadata extracted at construction time.
    pub fn metadata(&self) -> &AssetMetadata {
        &self.asset_metadata
    }

    pub fn id(&self) -> &str {
        &self.record_name
    }

    /// Return the CPLAsset record name. Album membership records point at this
    /// value via `CPLContainerRelation.itemId`.
    pub(crate) fn asset_record_name(&self) -> &str {
        &self.asset_record_name
    }

    pub fn filename(&self) -> Option<&str> {
        self.filename.as_deref()
    }

    /// The capture date iCloud sent, or `None` when it sent none or an
    /// unusable one. kei never substitutes a date: an undated photo goes to
    /// an `unknown-date` folder and gets no capture date written.
    pub fn created(&self) -> Option<Timestamp> {
        self.asset_date_ms.and_then(f64_to_millis_datetime)
    }

    /// Capture-local time reconstructed from Apple's instant and offset, or
    /// `None` for an undated photo.
    ///
    /// Missing or invalid offsets retain host-local rendering.
    pub(crate) fn created_local(&self) -> Option<LocalTime> {
        self.created()
            .map(|created| self.metadata().capture_local(created))
    }

    /// `None` when kei cannot tell whether this is a photo or a video.
    pub fn item_type(&self) -> Option<AssetItemType> {
        self.item_type_val
    }

    /// Available download versions, as a list of (size, version) pairs.
    /// Pre-parsed at construction so no JSON traversal happens at download time.
    pub fn versions(&self) -> &VersionsMap {
        &self.versions
    }

    /// Get a specific version by size key. Test-only convenience.
    #[cfg(test)]
    pub fn get_version(&self, key: AssetVersionSize) -> Option<&AssetVersion> {
        self.versions
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }

    /// Check if a specific version exists.
    pub(crate) fn contains_version(&self, key: AssetVersionSize) -> bool {
        self.versions.iter().any(|(k, _)| *k == key)
    }

    /// Whether this asset is a live photo (image with a companion video).
    pub fn is_live_photo(&self) -> bool {
        self.item_type() == Some(AssetItemType::Image)
            && (self.contains_version(AssetVersionSize::LiveOriginal)
                || self.contains_version(AssetVersionSize::LiveMedium)
                || self.contains_version(AssetVersionSize::LiveThumb)
                || self.contains_version(AssetVersionSize::LiveAdjusted))
    }
}

impl std::fmt::Display for PhotoAsset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<PhotoAsset: id={}>", self.id())
    }
}

/// Classify a `CloudKit` record from `changes/zone` into a `ChangeReason`.
///
/// Hard deletion takes precedence over trash, then hidden status. Otherwise
/// return `Created`: distinguishing new, restored, and unhidden records requires
/// the caller's prior state.
pub(crate) fn classify_change_reason(record: &Record) -> ChangeReason {
    // Hard delete: record.deleted == true
    if record.deleted == Some(true) {
        return ChangeReason::HardDeleted;
    }

    if metadata::change_flag_is_set(&record.fields, "isDeleted") {
        return ChangeReason::SoftDeleted;
    }

    if metadata::change_flag_is_set(&record.fields, "isHidden") {
        return ChangeReason::Hidden;
    }

    // Default: Created (new or modified record)
    ChangeReason::Created
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A stand-in's link counts whatever types iCloud names for its fields
    /// (#933), and also without the owner of the Shared Library.
    #[test]
    fn a_sparse_share_link_needs_its_marker_and_both_names() {
        let mut fields = crate::test_helpers::sparse_shared_asset_record()["fields"].clone();
        let expected = SparseShareEvidence::from_fields(&fields);
        assert!(matches!(expected, Some(SparseShareEvidence::Linked(_))));
        fields["isSparsePrivateRecord"]["type"] = json!("UNKNOWN");
        fields["linkedShareZoneName"]
            .as_object_mut()
            .unwrap()
            .remove("type");
        fields
            .as_object_mut()
            .unwrap()
            .remove("linkedShareZoneOwner");
        assert_eq!(SparseShareEvidence::from_fields(&fields), expected);

        for key in ["linkedShareRecordName", "isSparsePrivateRecord"] {
            let mut partial = fields.clone();
            partial.as_object_mut().unwrap().remove(key);
            assert_eq!(
                SparseShareEvidence::from_fields(&partial),
                Some(SparseShareEvidence::Malformed),
                "without {key}"
            );
        }
        for (marker, evidence) in [(1, Some(SparseShareEvidence::Malformed)), (0, None)] {
            let alone = json!({"isSparsePrivateRecord": {"value": marker}});
            assert_eq!(SparseShareEvidence::from_fields(&alone), evidence);
        }
    }

    fn make_asset(master: Value, asset: Value) -> PhotoAsset {
        PhotoAsset::new(master, asset)
    }

    #[test]
    fn test_item_type_fallback_from_extension() {
        let (image, movie) = (Some(AssetItemType::Image), Some(AssetItemType::Movie));
        for (name, expected) in [
            ("photo.heic", image),
            ("photo.png", image),
            ("photo.jpg", image),
            ("photo.jpeg", image),
            ("photo.webp", image),
            ("IMG_0001.JPG", image),
            ("photo.GIF", image),
            ("scan.tif", image),
            ("raw.NEF", image),
            ("clip.MOV", movie),
            ("clip.mp4", movie),
            ("photo.xyz", None),
            ("photo", None),
        ] {
            let asset = make_asset(
                json!({"fields": {
                    "itemType": {"value": "unknown.type"},
                    "filenameEnc": {"value": name, "type": "STRING"}
                }}),
                json!({}),
            );
            assert_eq!(asset.item_type(), expected, "{name}");
        }
    }

    /// A Live Photo and an edited video of types kei does not know keep their
    /// video and their edit.
    #[test]
    fn an_unknown_type_is_told_by_the_versions_icloud_made() {
        let resource = json!({"value": {
            "size": 1000,
            "downloadURL": "https://p01.icloud-content.com/file",
            "fileChecksum": "abc123"
        }});
        let mov = json!({"value": "com.apple.quicktime-movie"});
        let unknown = |version: &str| {
            json!({"fields": {
                "itemType": {"value": "unknown.type"},
                "filenameEnc": {"value": "ITEM.xyz", "type": "STRING"},
                (format!("{version}Res")): resource,
                (format!("{version}FileType")): mov
            }})
        };

        let live = make_asset(unknown("resOriginalVidCompl"), json!({}));
        assert!(live.is_live_photo());

        let video = make_asset(
            unknown("resVidMed"),
            json!({"fields": {"resVidFullRes": resource, "resVidFullFileType": mov}}),
        );
        assert_eq!(video.item_type(), Some(AssetItemType::Movie));
        assert!(video.contains_version(AssetVersionSize::Adjusted));

        let photo = make_asset(unknown("resJPEGThumb"), json!({}));
        assert_eq!(photo.item_type(), None);
    }

    #[test]
    fn test_versions_builds_map() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 1000,
                    "downloadURL": "https://p01.icloud-content.com/orig",
                    "fileChecksum": "abc123"
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        assert!(asset.contains_version(AssetVersionSize::Original));
        let orig = asset.get_version(AssetVersionSize::Original).unwrap();
        assert_eq!(&*orig.url, "https://p01.icloud-content.com/orig");
        assert_eq!(&*orig.checksum, "abc123");
    }

    #[test]
    fn test_versions_missing_download_url() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 1000,
                    "fileChecksum": "abc123"
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        // Missing downloadURL now results in empty versions map (logged at construction)
        assert!(asset.versions().is_empty());
    }

    #[test]
    fn test_versions_missing_checksum() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 1000,
                    "downloadURL": "https://p01.icloud-content.com/orig"
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        // Missing checksum now results in empty versions map (logged at construction)
        assert!(asset.versions().is_empty());
    }

    #[test]
    fn test_versions_empty_checksum() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 1000,
                    "downloadURL": "https://p01.icloud-content.com/orig",
                    "fileChecksum": ""
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        assert!(
            asset.versions().is_empty(),
            "empty checksum must not create a downloadable version"
        );
    }

    #[test]
    fn test_from_records_extracts_fields() {
        use super::super::cloudkit::Record;

        let master = Record {
            record_name: "MASTER_1".to_string(),
            record_type: "CPLMaster".to_string(),
            fields: json!({
                "filenameEnc": {"value": "vacation.jpg", "type": "STRING"},
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {"size": 5000, "downloadURL": "https://p01.icloud-content.com/dl", "fileChecksum": "ck1"}},
                "resOriginalFileType": {"value": "public.jpeg"}
            }),
            deleted: None,
        };
        let asset_rec = Record {
            record_name: "ASSET_1".to_string(),
            record_type: "CPLAsset".to_string(),
            fields: json!({
                "assetDate": {"value": 1736899200000.0},
                "addedDate": {"value": 1736899200000.0}
            }),
            deleted: None,
        };

        let asset = PhotoAsset::from_records(master, &asset_rec);
        assert_eq!(asset.id(), "MASTER_1");
        assert_eq!(asset.filename(), Some("vacation.jpg"));
        assert_eq!(asset.item_type(), Some(AssetItemType::Image));
        assert_eq!(
            jiff::tz::Offset::UTC
                .to_datetime(asset.created().unwrap())
                .date(),
            jiff::civil::date(2025, 1, 15)
        );
        assert!(asset.contains_version(AssetVersionSize::Original));
    }

    #[test]
    fn test_versions_prefers_asset_record_over_master() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 1000,
                    "downloadURL": "https://p01.icloud-content.com/master-orig",
                    "fileChecksum": "master_ck"
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {
                "resOriginalRes": {"value": {
                    "size": 2000,
                    "downloadURL": "https://p01.icloud-content.com/asset-adjusted",
                    "fileChecksum": "asset_ck"
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
        );
        let orig = asset.get_version(AssetVersionSize::Original).unwrap();
        assert_eq!(&*orig.url, "https://p01.icloud-content.com/asset-adjusted");
        assert_eq!(orig.size, 2000);
    }

    #[test]
    fn test_versions_video_uses_video_lookup() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "com.apple.quicktime-movie"},
                "resOriginalRes": {"value": {
                    "size": 50000,
                    "downloadURL": "https://p01.icloud-content.com/video",
                    "fileChecksum": "vid_ck"
                }},
                "resOriginalFileType": {"value": "com.apple.quicktime-movie"},
                "resVidMedRes": {"value": {
                    "size": 10000,
                    "downloadURL": "https://p01.icloud-content.com/vid_med",
                    "fileChecksum": "vid_med_ck"
                }},
                "resVidMedFileType": {"value": "com.apple.quicktime-movie"}
            }}),
            json!({"fields": {}}),
        );
        assert!(asset.contains_version(AssetVersionSize::Original));
        assert!(asset.contains_version(AssetVersionSize::Medium));
        // PHOTO_VERSION_LOOKUP maps Medium to resJPEGMed, but for videos
        // VIDEO_VERSION_LOOKUP maps Medium to resVidMed — verify the right one was used
        let medium = asset.get_version(AssetVersionSize::Medium).unwrap();
        assert_eq!(&*medium.url, "https://p01.icloud-content.com/vid_med");
    }

    #[test]
    fn test_versions_multiple_photo_sizes() {
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 5000,
                    "downloadURL": "https://p01.icloud-content.com/orig",
                    "fileChecksum": "ck_orig"
                }},
                "resOriginalFileType": {"value": "public.jpeg"},
                "resJPEGThumbRes": {"value": {
                    "size": 100,
                    "downloadURL": "https://p01.icloud-content.com/thumb",
                    "fileChecksum": "ck_thumb"
                }},
                "resJPEGThumbFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        assert_eq!(asset.versions().len(), 2);
        assert_eq!(
            asset.get_version(AssetVersionSize::Original).unwrap().size,
            5000
        );
        assert_eq!(
            asset.get_version(AssetVersionSize::Thumb).unwrap().size,
            100
        );
    }

    #[test]
    fn test_from_records_missing_optional_fields() {
        use super::super::cloudkit::Record;

        let master = Record {
            record_name: "M2".to_string(),
            record_type: "CPLMaster".to_string(),
            fields: json!({}),
            deleted: None,
        };
        let asset_rec = Record {
            record_name: "A2".to_string(),
            record_type: "CPLAsset".to_string(),
            fields: json!({}),
            deleted: None,
        };

        let asset = PhotoAsset::from_records(master, &asset_rec);
        assert_eq!(asset.id(), "M2");
        assert_eq!(asset.filename(), None);
    }

    // --- classify_change_reason tests ---

    fn make_record(record_type: &str, fields: Value, deleted: Option<bool>) -> Record {
        Record {
            record_name: "test-record".to_string(),
            record_type: record_type.to_string(),
            fields,
            deleted,
        }
    }

    #[test]
    fn classify_change_flags_agree_with_asset_metadata() {
        for (value, asserted) in [
            (json!(true), true),
            (json!(1), true),
            (json!(false), false),
            (json!(0), false),
            (json!(2), false),
            (json!("true"), false),
        ] {
            for (field, reason) in [
                ("isDeleted", ChangeReason::SoftDeleted),
                ("isHidden", ChangeReason::Hidden),
            ] {
                let record = make_record("CPLAsset", json!({(field): {"value": value}}), None);
                let meta = metadata::extract(&json!({}), &record.fields);
                assert_eq!(meta.is_deleted, asserted && field == "isDeleted");
                let expected = if asserted {
                    reason
                } else {
                    ChangeReason::Created
                };
                assert_eq!(
                    classify_change_reason(&record),
                    expected,
                    "{field}: {value}"
                );
            }
        }
    }

    #[test]
    fn test_classify_soft_deleted_takes_priority_over_hidden() {
        // Both isDeleted and isHidden set -- soft delete should win
        let record = make_record(
            "CPLAsset",
            json!({"isDeleted": {"value": 1}, "isHidden": {"value": 1}}),
            Some(false),
        );
        assert_eq!(classify_change_reason(&record), ChangeReason::SoftDeleted);
    }

    #[test]
    fn test_is_live_photo_true() {
        let asset = make_asset(
            json!({
                "recordName": "LIVE_1",
                "fields": {
                    "filenameEnc": {"value": "IMG_0001.HEIC", "type": "STRING"},
                    "itemType": {"value": "public.heic"},
                    "resOriginalRes": {"value": {
                        "size": 2000, "downloadURL": "https://p01.icloud-content.com/heic",
                        "fileChecksum": "heic_ck"
                    }},
                    "resOriginalFileType": {"value": "public.heic"},
                    "resOriginalVidComplRes": {"value": {
                        "size": 3000, "downloadURL": "https://p01.icloud-content.com/mov",
                        "fileChecksum": "mov_ck"
                    }},
                    "resOriginalVidComplFileType": {"value": "com.apple.quicktime-movie"}
                }
            }),
            json!({"fields": {"assetDate": {"value": 1736899200000.0}}}),
        );
        assert!(asset.is_live_photo());
    }

    #[test]
    fn test_versions_skips_empty_asset_type() {
        for file_type in [None, Some(json!({"value": ""}))] {
            let mut master = json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 5000,
                    "downloadURL": "https://p01.icloud-content.com/orig",
                    "fileChecksum": "ck_orig"
                }}
            }});
            if let Some(file_type) = &file_type {
                master["fields"]["resOriginalFileType"] = file_type.clone();
            }
            let asset = make_asset(master, json!({"fields": {}}));
            assert!(
                asset.versions().is_empty(),
                "Version with file type {file_type:?} should be skipped"
            );
        }
    }

    #[test]
    fn extract_versions_empty_fields_produces_empty_map() {
        let asset = make_asset(
            json!({"recordName": "EMPTY_FIELDS", "fields": {}}),
            json!({"fields": {}}),
        );
        assert!(
            asset.versions().is_empty(),
            "asset with no version fields should have empty versions"
        );
    }

    /// A rejected download URL is logged by its host, and the photo by an
    /// alias; neither the URL's path and query nor the record name appear.
    #[test]
    fn rejected_download_urls_are_logged_without_the_url_or_record_name() {
        const CANARY: &str = "CANARY-41c0";
        let (capture, _guard) = crate::test_helpers::TracingCapture::install();
        let asset = make_asset(
            json!({"recordName": format!("M-{CANARY}"), "fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 100,
                    "downloadURL": format!("http://attacker.example.com/B/{CANARY}/x.jpg?o={CANARY}"),
                    "fileChecksum": "ck_bad"
                }},
                "resOriginalFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        assert!(asset.versions().is_empty());
        let events = capture.events();
        assert!(!format!("{events:?}").contains(CANARY), "{events:?}");
        let rejected = events
            .iter()
            .find(|event| event.message()
                    == Some(
                        "iCloud gave an unexpected download link for one version of a photo or video; skipping that version",
                    ))
            .expect("rejection logged");
        assert_eq!(rejected.field("host"), Some("http://attacker.example.com"));
        assert_eq!(
            rejected.field("asset"),
            Some(crate::redact::alias(&format!("M-{CANARY}")).as_str())
        );
    }

    #[test]
    fn only_https_download_urls_are_used() {
        for u in [
            "https://p01.icloud-content.com/path",
            "https://cvws.icloud-content.com.cn/B/foo",
            "https://cvws.apzones.com/B/foo",
        ] {
            assert!(super::validate_download_url(u).is_ok(), "expected ok: {u}");
        }
        for u in [
            "",
            "ftp://p01.icloud-content.com/path",
            "http://p01.icloud-content.com/path",
            "not-a-url",
            "https://",
        ] {
            assert!(
                super::validate_download_url(u).is_err(),
                "expected err: {u}"
            );
        }
    }

    // ── Gap: multiple versions with partial failures ─────────────────

    #[test]
    fn extract_versions_partial_valid_versions() {
        // Original is valid, Thumb has missing checksum -- only Original
        // should appear in versions.
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {
                    "size": 5000,
                    "downloadURL": "https://p01.icloud-content.com/orig",
                    "fileChecksum": "ck_orig"
                }},
                "resOriginalFileType": {"value": "public.jpeg"},
                "resJPEGThumbRes": {"value": {
                    "size": 100,
                    "downloadURL": "https://p01.icloud-content.com/thumb"
                }},
                "resJPEGThumbFileType": {"value": "public.jpeg"}
            }}),
            json!({"fields": {}}),
        );
        assert_eq!(
            asset.versions().len(),
            1,
            "only the valid Original version should be extracted"
        );
        assert!(asset.contains_version(AssetVersionSize::Original));
        assert!(
            !asset.contains_version(AssetVersionSize::Thumb),
            "Thumb with missing checksum should be skipped"
        );
    }

    // ── Gap: is_live_photo false for video with LiveOriginal ─────────

    #[test]
    fn is_live_photo_false_for_video_with_live_version() {
        // A Movie-type asset with LiveOriginal should NOT be considered a
        // live photo (live photo = Image + companion video).
        let asset = make_asset(
            json!({"fields": {
                "itemType": {"value": "com.apple.quicktime-movie"},
                "resOriginalRes": {"value": {
                    "size": 50000,
                    "downloadURL": "https://p01.icloud-content.com/vid",
                    "fileChecksum": "vid_ck"
                }},
                "resOriginalFileType": {"value": "com.apple.quicktime-movie"},
                "resOriginalVidComplRes": {"value": {
                    "size": 3000,
                    "downloadURL": "https://p01.icloud-content.com/live",
                    "fileChecksum": "live_ck"
                }},
                "resOriginalVidComplFileType": {"value": "com.apple.quicktime-movie"}
            }}),
            json!({"fields": {}}),
        );
        assert!(
            !asset.is_live_photo(),
            "Movie with LiveOriginal should NOT be is_live_photo"
        );
    }

    // ── A missing or unusable capture date stays unknown ─────────────

    #[test]
    fn missing_or_invalid_asset_date_is_none() {
        for fields in [
            json!({}),
            json!({"assetDate": {"value": "not a number"}}),
            json!({"assetDate": {"value": 1.0e30}}),
        ] {
            let asset = make_asset(json!({"recordName": "NO_DATE"}), json!({"fields": fields}));
            assert_eq!(asset.created(), None, "fields: {fields}");
            assert_eq!(asset.created_local(), None, "fields: {fields}");
        }
    }
}
