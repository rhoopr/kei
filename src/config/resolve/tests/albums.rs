#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Album, smart folder and unfiled selection, and the folder templates.

use super::*;

//
// The selection and per-category template keys (`[filters].smart_folders`,
// `[filters].libraries`, `[download].folder_structure_albums`,
// `[download].folder_structure_smart_folders`) must have a *runtime
// effect* through `Config::build`, not just parse. The tests below drive
// each key through `Config::build` so a regression in the resolution
// chain surfaces here before anything reaches CloudKit.

#[test]
fn config_build_folder_structure_albums_keeps_smart_folder_default() {
    let cfg =
        build_from_toml("[download]\nfolder_structure_albums = \"{album}/%Y/%m/%d\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure_albums, "{album}/%Y/%m/%d");
    // Default unfiled / smart-folder templates are untouched.
    assert_eq!(
        cfg.download.folder_structure_smart_folders,
        "{smart-folder}"
    );
}
#[test]
fn config_build_folder_structure_smart_folders_keeps_album_default() {
    let cfg =
        build_from_toml("[download]\nfolder_structure_smart_folders = \"{smart-folder}/%Y\"\n")
            .unwrap();
    assert_eq!(
        cfg.download.folder_structure_smart_folders,
        "{smart-folder}/%Y"
    );
    assert_eq!(cfg.download.folder_structure_albums, "{album}");
}
#[test]
fn config_build_filters_section_end_to_end_through_toml() {
    // Every new key in `[filters]` -- libraries, smart_folders, unfiled,
    // and the v0.13 `albums` array -- must flow through TomlConfig +
    // Config::build into Config.selection. Pinning all four together
    // catches drop-throughs where one key is read but another is
    // silently ignored.
    let toml_str = r#"
        [filters]
        albums = ["Vacation", "!Drafts"]
        smart_folders = ["Favorites"]
        unfiled = false
        libraries = ["primary", "shared"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();

    // Albums round-trip via the new selector grammar.
    let raw_albums = cfg.filters.selection.albums.to_raw();
    assert!(
        raw_albums.contains(&"Vacation".to_string()),
        "albums must include Vacation, got {raw_albums:?}"
    );
    assert!(
        raw_albums.contains(&"!Drafts".to_string()),
        "albums must include !Drafts, got {raw_albums:?}"
    );

    // Smart folders.
    assert_eq!(
        cfg.filters.selection.smart_folders.to_raw(),
        vec!["Favorites".to_string()]
    );

    // Unfiled disabled.
    assert!(
        !cfg.filters.selection.unfiled,
        "[filters].unfiled = false must reach Selection.unfiled"
    );

    // Libraries: primary + shared collapses to all.
    assert!(cfg.filters.selection.libraries.primary);
    assert!(cfg.filters.selection.libraries.shared_all);
}
#[test]
fn build_bails_when_album_token_appears_in_smart_folders_template() {
    let err = build_from_toml("[download]\nfolder_structure_smart_folders = \"{album}/%Y\"\n")
        .expect_err("`{album}` in folder_structure_smart_folders must bail");
    let msg = err.to_string();
    assert!(
        msg.contains("[download].folder_structure_smart_folders")
            && msg.contains("[download].folder_structure_albums"),
        "error should name both settings: {msg}"
    );
    assert!(!msg.contains("--"), "error should not name a flag: {msg}");
}

#[test]
fn resolve_path_derivation_rejects_resolution_none_without_extras() {
    let error = toml::from_str::<TomlConfig>(
        r#"
        [photos]
        resolution = "none"
        "#,
    )
    .unwrap_err();
    assert!(error.to_string().contains("unknown field `resolution`"));
}

#[test]
fn test_build_albums_empty_toml_empty_cli() {
    // Empty `albums = []` in TOML is equivalent to no `albums` key,
    // which the v0.13 default resolves to `All`.
    let toml_str = r#"
        [filters]
        albums = []
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_album_raw(&cfg, &["all"]);
    assert!(cfg.filters.selection.unfiled);
}
#[test]
fn test_build_album_all_mixed_with_names_errors() {
    let err = build_from_toml("[filters]\nalbums = [\"all\", \"Vacation\"]\n").unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("`all` in [filters].albums cannot be combined with album names"),
        "unexpected error: {msg}"
    );
}
#[test]
fn config_build_refuses_a_selector_the_parser_refuses() {
    for (filter, message) in [
        (
            r#"albums = ["Vacation", "!Vacation"]"#,
            "[filters].albums both includes and excludes `Vacation`",
        ),
        (
            r#"albums = ["all", "Vacation"]"#,
            "`all` in [filters].albums cannot be combined with album names",
        ),
        (
            r#"albums = ["none", "Vacation"]"#,
            "`none` in [filters].albums cannot be combined",
        ),
        (
            r#"smart_folders = ["all", "all-with-sensitive"]"#,
            "`all` and `all-with-sensitive` in [filters].smart_folders cannot be used together",
        ),
        (
            r#"libraries = ["none"]"#,
            "`none` in [filters].libraries is not allowed",
        ),
    ] {
        let error = build_from_toml(&format!("[filters]\n{filter}\n"))
            .expect_err(filter)
            .to_string();
        assert!(error.contains(message), "{filter}: {error}");
    }
}
#[test]
fn test_build_album_none_mixed_with_names_bails() {
    let err = build_from_toml("[filters]\nalbums = [\"none\", \"Vacation\"]\n").unwrap_err();
    assert!(
        err.to_string()
            .contains("`none` in [filters].albums cannot be combined"),
        "unexpected error: {err}"
    );
}
#[test]
fn test_build_album_token_rejected_mid_path() {
    let err =
        build_from_toml("[download]\nfolder_structure = \"Photos/{album}/%Y\"\n").unwrap_err();
    assert!(
        err.to_string().contains(
            "`{album}` cannot be used in [download].folder_structure. \
             Move it to [download].folder_structure_albums."
        ),
        "unexpected error: {err}"
    );
}
fn assert_sf_named(
    sel: &crate::selection::SmartFolderSelector,
    want_in: &[&str],
    want_ex: &[&str],
) {
    let crate::selection::SmartFolderSelector::Named { included, excluded } = sel else {
        panic!("expected Named, got {sel:?}");
    };
    for n in want_in {
        assert!(included.contains(*n), "missing include {n}");
    }
    for n in want_ex {
        assert!(excluded.contains(*n), "missing exclude {n}");
    }
}
#[test]
fn test_smart_folders_named_with_exclusion() {
    let cfg = build_from_toml("[filters]\nsmart_folders = [\"Favorites\", \"!Hidden\"]\n").unwrap();
    assert_sf_named(
        &cfg.filters.selection.smart_folders,
        &["Favorites"],
        &["Hidden"],
    );
}
#[test]
fn test_smart_folders_invalid_combination_bails() {
    let err = build_from_toml("[filters]\nsmart_folders = [\"all\", \"all-with-sensitive\"]\n")
        .unwrap_err();
    assert!(err.to_string().contains("cannot be used together"));
}
#[test]
fn test_unfiled_default_with_named_albums_is_true() {
    // v0.13: unfiled defaults to true regardless of `[filters].albums`.
    // Named albums get their own passes AND the unfiled pass runs
    // alongside. Pre-v0.13 behaviour was unfiled=false for named-album
    // syncs; this test pins the new contract.
    let cfg = build_from_toml("[filters]\nalbums = [\"Vacation\"]\n").unwrap();
    assert!(
        cfg.filters.selection.unfiled,
        "v0.13: albums = [\"Vacation\"] alone should still default unfiled = true",
    );
}
