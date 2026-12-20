use super::privacy;
use serde_json::json;

#[test]
fn malicious_reports_configurations_and_errors_are_allowlisted() {
    let malicious = json!({
        "username": "private-apple-id", "password": "private-password", "token": "private-token", "cookie": "private-cookie",
        "download_dir": "/private/path", "albums": ["private-album"], "library": "private-zone", "checksum": "private-checksum",
        "resolution": "private-provider-response", "inventory_drop_library": "private-library", "sync_token_blocked_zone": "private-zone",
        "sync_token_blocked_explanation": "private-URL", "sync_token_blocked_reason": "private-error",
        "full_enumeration_reason": "private-error", "album_mode": "private-album",
        "bytes_downloaded": 123, "disk_bytes_written": 456, "threads": 2,
        "primary_layout": {"bound_families": 4, "private": "private-id"},
    });
    let stats = privacy::stats(&malicious);
    let configuration = super::configuration::revalidate(&malicious);
    assert_eq!(stats, json!({"bytes_downloaded": 123}));
    assert_eq!(configuration, json!({"threads": 2}));
    let error = anyhow::anyhow!(
        "https://private-url /private-path password=private-token AppleID=private-apple-id"
    );
    let fields = super::classify_support_error("download", &error);
    assert_eq!(fields["class"], "other");
    assert!(!fields.to_string().contains("private"));
}

/// One observation shaped like each current producer's, with every field it writes.
fn producer_observations() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        (
            "support_discovery_v1",
            json!({"phase":"primary_discovery","database":"private","zone_class":"primary","listing_validated":true,
                "primary_eligibility":"owner_unqualified","owner":"other_string","owner_type":"string","qualification_published":false}),
        ),
        (
            "support_discovery_v1",
            json!({"phase":"selected_qualified_indexing","database":"shared","zone_class":"other","owner":"malformed",
                "owner_type":"number","selected_indexing":true,"qualification_published":true}),
        ),
        (
            "support_metadata_v1",
            json!({"operation":"prepare","backend":"native_exif","planned_fractional":true}),
        ),
        (
            "support_metadata_v1",
            json!({"operation":"probe","source_fractional":true,"written_fractional":null,"verified":false}),
        ),
        (
            "support_metadata_v1",
            json!({"operation":"sidecar","source_fractional":false,"planned_fractional":false,"timestamp_planned":true}),
        ),
        (
            "support_task_error_v1",
            json!({"operation":"download","class":"expired_url","http_status":410}),
        ),
        (
            "support_task_error_v1",
            json!({"operation":"metadata_capture","class":"state","errno":null,"http_status":null,"sqlite_code":5,
                "stage":"metadata_publish","publication_committed":null}),
        ),
        (
            "support_startup_v1",
            json!({"phase":"startup","outcome":"starting"}),
        ),
        (
            "support_startup_v1",
            json!({"phase":"shutdown","outcome":"partial_failure","class":"provider_not_ready","errno":null,"http_status":null}),
        ),
    ]
}

#[test]
fn every_current_producer_field_survives_the_contract() {
    for (kind, fields) in producer_observations() {
        let clean = privacy::diagnostic(kind, fields.as_object().unwrap()).unwrap();
        assert_eq!(serde_json::Value::Object(clean), fields, "{kind}");
    }
}

#[test]
fn label_fields_reject_values_outside_their_closed_sets() {
    for (kind, fields) in producer_observations() {
        for (key, value) in fields.as_object().unwrap() {
            for replacement in [
                json!("PRIVATE_PROVIDER_VALUE"),
                json!({"recordName": "PRIVATE"}),
                json!(["PRIVATE"]),
            ] {
                let mut poisoned = fields.as_object().unwrap().clone();
                poisoned.insert(key.clone(), replacement);
                let clean = privacy::diagnostic(kind, &poisoned).unwrap();
                assert!(!clean.contains_key(key), "{kind}.{key} = {value}");
            }
        }
        // A field outside the contract never passes, whatever its value.
        let mut extra = fields.as_object().unwrap().clone();
        extra.insert("path".into(), json!("/PRIVATE/path"));
        extra.insert("count".into(), json!(604));
        let clean = privacy::diagnostic(kind, &extra).unwrap();
        assert!(!clean.contains_key("path") && !clean.contains_key("count"));
    }
    // A numeric owner cannot escape through a numeric allowance.
    let fields = json!({"owner": 123_456_789, "owner_type": "PRIVATE_TYPE"});
    assert!(
        privacy::diagnostic("support_discovery_v1", fields.as_object().unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn retired_kinds_have_no_contract() {
    for kind in [
        "exact_lookup_rejection_v1",
        "support_missing_reference_v1",
        "legacy_inventory_failure_v2",
        "support_import_v1",
        "support_publication_v1",
        "support_checkpoint_v1",
        "support_token_equivalence_v1",
        "recovery_decision_v1",
        "sparse_identity_state_failed",
    ] {
        assert!(privacy::diagnostic(kind, &serde_json::Map::new()).is_none());
    }
}

#[test]
fn every_sync_stats_field_is_retained() {
    let stats = crate::sync_stats::SyncStats {
        assets_seen: 604,
        downloaded: 17,
        failed: 2,
        bytes_downloaded: 4096,
        exif_failures: 1,
        elapsed_secs: 0.5,
        interrupted: true,
        rate_limited: 3,
        full_enumeration_reason: Some(crate::sync_stats::FullEnumerationReason::PositionRejected),
        failed_this_cycle: 1,
        metadata_failed: 1,
    };
    let value = serde_json::to_value(&stats).unwrap();
    assert_eq!(privacy::stats(&value), value);
    // The metric-only counts stay out of the report and support history.
    assert!(value.get("failed_this_cycle").is_none());
    assert!(value.get("metadata_failed").is_none());
    let reason = crate::sync_stats::FullEnumerationReason::NoStoredToken;
    let value = json!({"full_enumeration_reason": reason.as_str()});
    assert_eq!(privacy::stats(&value), value);
}

#[test]
fn cycle_settings_carry_metadata_fields_and_config_spellings() {
    use crate::types::{FileMatchPolicy, LivePhotoMode};
    let dir = tempfile::tempdir().unwrap();
    let globals = crate::config::GlobalArgs {
        config_source: Default::default(),
        username: Some("PRIVATE_USER".into()),
        domain: None,
        data_dir: Some(dir.path().to_string_lossy().into_owned()),
    };
    let toml: crate::config::TomlConfig = toml::from_str(&format!(
        "[download]\ndirectory={:?}",
        dir.path().to_string_lossy()
    ))
    .unwrap();
    let mut config = crate::config::Config::build(
        &globals,
        &crate::cli::PasswordArgs::default(),
        crate::cli::SyncArgs::default(),
        Some(&toml),
    )
    .unwrap();
    config.metadata.embed = crate::config::MetadataFields::ORIENTATION;
    let value = super::runtime_configuration(&config);
    assert_eq!(
        value["metadata_embed_fields"],
        crate::config::MetadataFields::ORIENTATION.bits()
    );
    // Settings that no longer exist, and the nine switches the field sets
    // replace, are not part of the record.
    for retired in [
        "per_asset",
        "per_transfer",
        "strict",
        "recent_limit_present",
        "legacy_preservation_allow_hardlinks",
        "reconcile_every_n_cycles",
        "filename_exclusions",
        "resolution",
        "live_resolution",
        "edited",
        "alternative",
        "force_resolution",
        "raw_policy",
        "set_exif_orientation",
        "embed_xmp",
        "include_albums",
    ] {
        assert!(value.get(retired).is_none(), "{retired}");
    }
    for (variant, label) in [
        (
            FileMatchPolicy::NameSizeDedupWithSuffix,
            "name-size-dedup-with-suffix",
        ),
        (FileMatchPolicy::NameId7, "name-id7"),
    ] {
        config.photos.file_match_policy = variant;
        assert_eq!(
            super::runtime_configuration(&config)["file_match_policy"],
            label
        );
    }
    for (variant, label) in [
        (LivePhotoMode::Both, "both"),
        (LivePhotoMode::ImageOnly, "image-only"),
        (LivePhotoMode::VideoOnly, "video-only"),
        (LivePhotoMode::Skip, "skip"),
    ] {
        config.photos.live_photo_mode = variant;
        assert_eq!(
            super::runtime_configuration(&config)["live_photo_mode"],
            label
        );
        let exclusions = crate::config::MediaExclusion::from_selection(
            crate::config::MediaSelection::all(),
            variant,
        );
        let names: Vec<_> = exclusions
            .iter()
            .map(|kind| format!("{:?}", kind.as_str()))
            .collect();
        let input: crate::config::TomlConfig =
            toml::from_str(&format!("[filters]\nexclude=[{}]", names.join(","))).unwrap();
        assert_eq!(
            super::configuration(Some(&input), true)["live_photo_mode"],
            label
        );
    }
    assert!(
        !super::runtime_configuration(&config)
            .to_string()
            .contains("PRIVATE")
    );
}

#[test]
fn a_refused_download_url_is_classified_by_the_rule_the_sync_acts_on() {
    use crate::download::error::DownloadError;
    for status in [401u16, 403, 404, 410] {
        let refused = || DownloadError::HttpStatus {
            retry_after: None,
            status,
            path: "x".into(),
        };
        assert_eq!(
            super::download_error_fields("download", &refused())["class"],
            "expired_url",
            "{status}"
        );
        let error = anyhow::Error::new(refused()).context("Could not save a copy");
        let fields = super::classify_support_error("download", &error);
        assert_eq!(fields["class"], "expired_url", "{status}");
        assert_eq!(fields["http_status"], status, "{status}");
    }
    // An error while reading the body keeps its status but is a failed
    // request in both classifications, never an authentication failure.
    for status in [200u16, 0] {
        let read_failed = || DownloadError::Http {
            source: Box::new(std::io::Error::other("connection reset")),
            path: "x".into(),
            status,
            content_length: None,
            bytes_written: 0,
        };
        assert_eq!(
            super::download_error_fields("download", &read_failed())["class"],
            "request_failed"
        );
        let error = anyhow::Error::new(read_failed());
        assert_eq!(
            super::classify_support_error("download", &error)["class"],
            "request_failed"
        );
    }
    for status in [401u16, 403] {
        let error = anyhow::Error::new(DownloadError::Http {
            source: Box::new(std::io::Error::other("connection reset")),
            path: "x".into(),
            status,
            content_length: None,
            bytes_written: 0,
        });
        assert_eq!(
            super::classify_support_error("download", &error)["class"],
            "request_failed",
            "{status}"
        );
    }
    // A CloudKit 401 is still an authentication failure.
    let session =
        anyhow::Error::new(crate::icloud::error::ICloudError::SessionExpired { status: 401 });
    assert_eq!(
        super::classify_support_error("startup", &session)["class"],
        "authentication"
    );
}

#[test]
fn producer_observations_cross_the_production_tracing_bridge() {
    use tracing_subscriber::layer::SubscriberExt;
    let (layer, drain) = super::history::test_layer();
    tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
        for (kind, fields) in producer_observations() {
            let mut fields = fields;
            fields["path"] = json!("/PRIVATE/path");
            super::observe(kind, fields);
        }
        super::observe(
            "exact_lookup_rejection_v1",
            json!({"reason": "owner_unqualified"}),
        );
    });
    let evidence = drain();
    let expected: Vec<_> = producer_observations()
        .into_iter()
        .map(|(kind, fields)| json!({"kind": kind, "fields": fields}))
        .collect();
    assert_eq!(evidence, expected);
}
