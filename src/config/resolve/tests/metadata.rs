#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Metadata fields written into files and sidecars.

use super::*;

#[cfg(feature = "xmp")]
#[test]
fn test_build_embed_xmp_and_sidecar_from_toml() {
    let toml_str = r#"
        [metadata]
        embed = ["title", "keywords"]
        sidecar = ["rating"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(cfg.metadata.switches().embed_xmp);
    assert!(cfg.metadata.switches().xmp_sidecar);
}
#[cfg(feature = "xmp")]
#[test]
fn test_embed_xmp_default_false_when_unset() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert!(!cfg.metadata.switches().embed_xmp);
    assert!(!cfg.metadata.switches().xmp_sidecar);
}

#[test]
fn test_build_carries_capture_timestamp_repair_request() {
    let mut sync = default_sync();
    sync.refresh_metadata = true;
    sync.repair_capture_timestamps = true;
    let cfg = Config::build(&default_globals(), &default_password(), sync, None).unwrap();

    assert!(cfg.runtime.refresh_metadata);
    assert!(cfg.runtime.repair_capture_timestamps);
}

#[cfg(feature = "xmp")]
#[test]
fn version_2_lists_choose_each_output() {
    use crate::config::MetadataFields as F;
    let config = build_from_toml(
        "config_version = 2\n[metadata]\nembed = [\"rating\"]\nsidecar = [\"capture-date\", \"rating\", \"location\", \"albums\"]\n",
    )
    .unwrap();
    assert_eq!(config.metadata.embed, F::RATING);
    assert_eq!(
        config.metadata.sidecar,
        F::CAPTURE_DATE | F::RATING | F::LOCATION | F::ALBUMS
    );
    let none = build_from_toml("config_version = 2\n").unwrap();
    assert!(!none.metadata.writes_anything());
    let empty =
        build_from_toml("config_version = 2\n[metadata]\nembed = []\nsidecar = []\n").unwrap();
    assert!(!empty.metadata.writes_anything());
}

#[cfg(feature = "xmp")]
#[test]
fn switches_are_refused_with_the_lines_that_replace_them() {
    let error = build_from_toml(
        "config_version = 2\n[metadata]\nset_exif_rating = true\nxmp_sidecar = true\n",
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("[metadata] switches are no longer supported"),
        "{error}"
    );
    assert!(error.contains("embed = [\"rating\"]"), "{error}");
    assert!(
        error.contains(
            "sidecar = [\"capture-date\", \"rating\", \"location\", \"description\", \"title\", \"keywords\"]"
        ),
        "{error}"
    );
    assert!(error.contains("Configuration was not changed."), "{error}");
    // The suggested lines resolve to what the switches wrote.
    let switches = crate::config::MetadataConfig::from_switches(crate::config::MetadataSwitches {
        set_exif_rating: true,
        xmp_sidecar: true,
        ..crate::config::MetadataSwitches::default()
    });
    let lines = build_from_toml(&format!(
        "config_version = 2\n[metadata]\n{}\n",
        switches.as_toml_lines()
    ))
    .unwrap()
    .metadata;
    assert_eq!(lines, switches);
}

#[test]
fn invalid_lists_are_refused() {
    let error = build_from_toml("config_version = 2\n[metadata]\nsidecar = [\"orientation\"]\n")
        .unwrap_err()
        .to_string();
    assert!(error.contains("orientation"), "{error}");
    assert!(
        toml::from_str::<TomlConfig>("[metadata]\nembed = [\"gps\"]\n").is_err(),
        "field names are checked when the file is read"
    );
}

#[cfg(not(feature = "xmp"))]
#[test]
fn native_builds_refuse_xmp_fields() {
    for text in [
        "config_version = 2\n[metadata]\nsidecar = [\"rating\"]\n",
        "config_version = 2\n[metadata]\nembed = [\"title\"]\n",
    ] {
        let error = build_from_toml(text).unwrap_err().to_string();
        assert!(error.contains("XMP support"), "{error}");
    }
    let native = build_from_toml(
        "config_version = 2\n[metadata]\nembed = [\"capture-date\", \"orientation\", \"rating\", \"location\", \"description\"]\n",
    )
    .unwrap();
    assert!(native.metadata.writes_anything());
}

#[test]
fn config_show_writes_version_2_with_both_lists() {
    let config =
        build_from_toml("config_version = 2\n[metadata]\nembed = [\"rating\", \"location\"]\n")
            .unwrap();
    let saved = toml::to_string(&config.to_toml()).unwrap();
    let parsed: TomlConfig = toml::from_str(&saved).unwrap();
    assert_eq!(parsed.config_version, Some(2));
    let metadata = parsed.metadata.as_ref().unwrap();
    assert!(!metadata.has_switches(), "{saved}");
    assert!(
        metadata.embed.is_some() && metadata.sidecar.is_some(),
        "{saved}"
    );
    let reopened = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&parsed),
    )
    .unwrap();
    assert_eq!(reopened.metadata, config.metadata, "{saved}");
}

#[test]
fn orientation_is_an_independent_explicit_opt_in() {
    for (text, expected) in [
        ("", false),
        ("[metadata]\nembed=[\"capture-date\", \"location\"]", false),
        ("[metadata]\nembed=[]", false),
        ("[metadata]\nembed=[\"orientation\"]", true),
    ] {
        let input: TomlConfig = toml::from_str(text).unwrap();
        let config = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&input),
        )
        .unwrap();
        assert_eq!(config.metadata.switches().set_exif_orientation, expected);
    }
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert!(!config.metadata.switches().set_exif_orientation);
}
