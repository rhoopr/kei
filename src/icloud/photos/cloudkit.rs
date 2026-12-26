use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Deserializes a JSON string, treating `null` as an empty string.
/// Used for fields like `recordType` that Apple sends as `null` for hard-deleted records.
fn string_or_null<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(std::option::Option::unwrap_or_default)
}

/// Response from `/zones/list`.
#[derive(Debug, Deserialize)]
pub(crate) struct ZoneListResponse {
    #[serde(default)]
    pub zones: Vec<Zone>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Zone {
    #[serde(rename = "zoneID")]
    pub zone_id: ZoneId,
    #[serde(default)]
    pub deleted: Option<bool>,
    /// Set when iCloud could not list this one zone.
    #[serde(default, rename = "serverErrorCode")]
    pub server_error_code: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ZoneId {
    pub zone_name: String,
    #[serde(flatten)]
    pub extra: Value,
}

impl ZoneId {
    /// A zone of the account's private database, which needs only its name.
    pub(crate) fn named(zone_name: &str) -> Self {
        Self {
            zone_name: zone_name.to_owned(),
            extra: Value::Object(serde_json::Map::new()),
        }
    }
}

/// Response from `/records/query`.
#[derive(Debug, Deserialize)]
pub(crate) struct QueryResponse {
    #[serde(default)]
    pub records: Vec<Record>,
}

/// A `CloudKit` record. Fields are kept as dynamic JSON because Apple's schema
/// varies by record type and changes without notice.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Record {
    #[serde(default)]
    pub record_name: String,
    #[serde(default, deserialize_with = "string_or_null")]
    pub record_type: String,
    #[serde(default)]
    pub fields: Value,
    #[serde(default)]
    pub deleted: Option<bool>,
}

/// Response from `/changes/zone`.
#[derive(Debug, Deserialize)]
pub(crate) struct ChangesZoneResponse {
    pub zones: Vec<ChangesZoneResult>,
}

/// Result for a single zone in a `/changes/zone` response.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ChangesZoneResult {
    /// Absent, like `moreComing`, when the zone carries a `serverErrorCode`
    /// such as `BAD_REQUEST` for a refused position; the error is checked
    /// first and an empty position is never stored.
    #[serde(default)]
    pub sync_token: String,
    #[serde(default)]
    pub more_coming: bool,
    /// Records as sent. Each is read as a [`Record`] on its own, so one kei
    /// cannot read does not hold up the page.
    #[serde(default)]
    pub records: Vec<Value>,
    #[serde(default)]
    pub server_error_code: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hard_deleted_record_null_record_type() {
        let json = r#"{
            "recordName": "ABC",
            "recordType": null,
            "deleted": true,
            "recordChangeTag": "tag"
        }"#;
        let rec: Record = serde_json::from_str(json).unwrap();
        assert_eq!(rec.record_name, "ABC");
        // null recordType deserializes as empty string via string_or_null
        assert_eq!(rec.record_type, "");
        assert_eq!(rec.deleted, Some(true));
    }

    #[test]
    fn test_changes_zone_response_with_records() {
        let json = r#"{
            "zones": [
                {
                    "zoneID": {"zoneName": "PrimarySync"},
                    "syncToken": "zt-new",
                    "moreComing": false,
                    "records": [
                        {"recordName": "R1", "recordType": "CPLAsset", "fields": {}, "recordChangeTag": "ct1"},
                        {"recordName": "R2", "recordType": "CPLMaster", "fields": {}, "recordChangeTag": "ct2"}
                    ]
                }
            ]
        }"#;
        let resp: ChangesZoneResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.zones.len(), 1);
        let zone = &resp.zones[0];
        assert_eq!(zone.sync_token, "zt-new");
        assert!(!zone.more_coming);
        assert_eq!(zone.records.len(), 2);
        assert_eq!(zone.records[0]["recordName"], "R1");
        assert!(zone.server_error_code.is_none());
        assert!(zone.reason.is_none());
    }

    #[test]
    fn a_refused_position_parses_without_sync_token_or_more_coming() {
        // The shape iCloud returned for a corrupt saved position.
        let json = r#"{
            "zoneID": {"zoneName": "PrimarySync"},
            "serverErrorCode": "BAD_REQUEST",
            "reason": "Unknown sync continuation type"
        }"#;
        let result: ChangesZoneResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.server_error_code.as_deref(), Some("BAD_REQUEST"));
        assert!(result.sync_token.is_empty() && !result.more_coming);
    }
}
