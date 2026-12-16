#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Which libraries a sync reads.

use super::*;

#[test]
fn test_library_all_case_insensitive() {
    let cfg = build_from_toml("[filters]\nlibraries = [\"ALL\"]\n").unwrap();
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["all".to_string()]
    );
}
#[test]
fn test_library_all_from_toml() {
    let toml_str = r#"
        [filters]
        libraries = ["all"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["all".to_string()]
    );
}

#[test]
fn config_build_library_repeatable_primary_plus_shared() {
    let cfg = build_from_toml("[filters]\nlibraries = [\"primary\", \"shared\"]\n").unwrap();
    assert!(
        cfg.filters.selection.libraries.primary,
        "`primary` must set primary = true"
    );
    assert!(
        cfg.filters.selection.libraries.shared_all,
        "`shared` must set shared_all = true"
    );
    // Both sentinels collapse to "all" in `to_raw()`.
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["all".to_string()],
        "primary + shared must round-trip through `all`"
    );
}
#[test]
fn config_build_library_repeatable_named_zone_with_primary() {
    let cfg =
        build_from_toml("[filters]\nlibraries = [\"primary\", \"SharedSync-A1B2C3D4\"]\n").unwrap();
    let lib = &cfg.filters.selection.libraries;
    assert!(lib.primary, "primary must remain set");
    assert!(!lib.shared_all, "no `shared` sentinel was passed");
    assert!(
        lib.named.contains("SharedSync-A1B2C3D4"),
        "named zone must land in selector.named, got {:?}",
        lib.named
    );
}

#[test]
fn build_bails_when_library_token_misplaced() {
    let err = build_from_toml("[download]\nfolder_structure_albums = \"{album}/{library}\"\n")
        .expect_err("`{library}` not as first segment must bail");
    assert!(
        err.to_string().contains("`{library}` must be the first"),
        "{err}"
    );
}
#[test]
fn build_accepts_library_album_pair_in_albums_template() {
    let cfg = build_from_toml("[download]\nfolder_structure_albums = \"{library}/{album}/%Y\"\n")
        .expect("`{library}/{album}/...` is a valid albums template");
    assert_eq!(cfg.download.folder_structure_albums, "{library}/{album}/%Y");
}

#[test]
fn test_build_album_none_sentinel_maps_to_library_only() {
    let cfg = build_from_toml("[filters]\nalbums = [\"none\"]\n").unwrap();
    assert_eq!(
        cfg.filters.selection.albums,
        crate::selection::AlbumSelector::None
    );
}

#[test]
fn resolve_library_defaults_to_primary_only() {
    let sel = resolve_library_selector(vec![], None).unwrap();
    assert_eq!(sel, crate::selection::LibrarySelector::default());
    assert_eq!(sel.to_raw(), vec!["primary".to_string()]);
}
#[test]
fn resolve_library_primary_sentinel_round_trips() {
    let sel = resolve_library_selector(vec!["primary".to_string()], None).unwrap();
    assert!(sel.primary && !sel.shared_all && sel.named.is_empty());
}
#[test]
fn resolve_library_cli_overrides_toml() {
    let toml_filters = TomlFilters {
        libraries: Some(vec!["SharedSync-FROM-TOML".to_string()]),
        ..Default::default()
    };
    let sel =
        resolve_library_selector(vec!["SharedSync-FROM-CLI".to_string()], Some(&toml_filters))
            .unwrap();
    assert_eq!(sel.to_raw(), vec!["SharedSync-FROM-CLI".to_string()]);
}
#[test]
fn resolve_library_falls_back_to_toml_array() {
    let toml_filters = TomlFilters {
        libraries: Some(vec!["SharedSync-ABCD".to_string()]),
        ..Default::default()
    };
    let sel = resolve_library_selector(vec![], Some(&toml_filters)).unwrap();
    assert_eq!(sel.to_raw(), vec!["SharedSync-ABCD".to_string()]);
}
#[test]
fn resolve_library_errors_name_the_source_that_won() {
    let toml_filters = TomlFilters {
        libraries: Some(vec!["none".to_string()]),
        ..Default::default()
    };
    let msg = resolve_library_selector(vec![], Some(&toml_filters))
        .unwrap_err()
        .to_string();
    assert!(msg.starts_with("`none` in [filters].libraries "), "{msg}");

    // A valid config list does not stop a bad command-line value from
    // being reported under the flag that supplied it.
    let toml_filters = TomlFilters {
        libraries: Some(vec!["primary".to_string()]),
        ..Default::default()
    };
    let msg = resolve_library_selector(vec!["none".to_string()], Some(&toml_filters))
        .unwrap_err()
        .to_string();
    assert!(msg.starts_with("`none` in --library "), "{msg}");
}
#[test]
fn resolve_library_all_case_insensitive() {
    for sentinel in ["ALL", "All", "all"] {
        let sel = resolve_library_selector(vec![sentinel.to_string()], None).unwrap();
        assert_eq!(
            sel.to_raw(),
            vec!["all".to_string()],
            "sentinel: {sentinel}"
        );
    }
}
#[test]
fn resolve_library_shared_alone_keeps_shared_only() {
    let sel = resolve_library_selector(vec!["shared".to_string()], None).unwrap();
    assert!(!sel.primary, "primary must stay off for `shared` alone");
    assert!(sel.shared_all);
    assert!(sel.named.is_empty());
}
#[test]
fn resolve_library_multiple_named_keeps_both() {
    let sel = resolve_library_selector(
        vec!["SharedSync-AAAA".to_string(), "SharedSync-BBBB".to_string()],
        None,
    )
    .unwrap();
    assert_eq!(sel.named.len(), 2);
    assert!(!sel.primary);
}
#[test]
fn resolve_library_exclusion_keeps_exclusion() {
    let sel = resolve_library_selector(vec!["!SharedSync-AAAA".to_string()], None).unwrap();
    assert!(sel.primary, "bare exclusion must lift category default");
    assert_eq!(sel.excluded.len(), 1);
}
#[test]
fn resolve_library_named_zone_passes_through() {
    let sel = resolve_library_selector(vec!["SharedSync-ABCD1234".to_string()], None).unwrap();
    assert_eq!(sel.to_raw(), vec!["SharedSync-ABCD1234".to_string()]);
}
