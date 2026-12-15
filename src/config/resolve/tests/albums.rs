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
fn config_build_smart_folder_resolves_to_named_selector() {
    let cfg = build_from_toml("[filters]\nsmart_folders = [\"Favorites\"]\n").unwrap();
    assert_eq!(
        cfg.filters.selection.smart_folders.to_raw(),
        vec!["Favorites".to_string()]
    );
}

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
fn config_build_folder_structure_albums_default_is_documented_value() {
    // Per `feedback_default_value_change_test`: pin the *documented*
    // default, not the value Config::build happens to return. The
    // documentation claims the default is `{album}`;
    // a regression that ships any other default must fail this test.
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(
        cfg.download.folder_structure_albums, DEFAULT_FOLDER_STRUCTURE_ALBUMS,
        "documented default for folder_structure_albums is `{{album}}`"
    );
    assert_eq!(
        cfg.download.folder_structure_smart_folders, DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS,
        "documented default for folder_structure_smart_folders is `{{smart-folder}}`"
    );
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
fn config_build_toml_folder_structure_keys_resolved() {
    // [download].folder_structure_albums and
    // [download].folder_structure_smart_folders are new TOML keys with
    // no prior runtime test. Pin the read so a serde rename / typo lands
    // red here.
    let toml_str = r#"
        [download]
        folder_structure_albums = "{album}/%Y"
        folder_structure_smart_folders = "{smart-folder}/by-year/%Y"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.download.folder_structure_albums, "{album}/%Y");
    assert_eq!(
        cfg.download.folder_structure_smart_folders,
        "{smart-folder}/by-year/%Y"
    );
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
fn test_build_toml_albums() {
    let toml_str = r#"
        [filters]
        albums = ["Favorites", "Vacation"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_album_raw(&cfg, &["Favorites", "Vacation"]);
}

/// Defaults are wired so a caller passing no TOML lands on the
/// documented defaults — this is the path both `sync` and
/// `import-existing` follow without a config file.
#[test]
fn resolve_path_derivation_all_defaults() {
    let pd = resolve_path_derivation_fields(None).unwrap();
    assert_eq!(pd.folder_structure, "%Y/%m/%d");
    assert_eq!(pd.live_photo_mode, LivePhotoMode::Both);
    assert_eq!(
        pd.live_photo_mov_filename_policy,
        LivePhotoMovFilenamePolicy::Suffix
    );
    assert_eq!(
        pd.file_match_policy,
        FileMatchPolicy::NameSizeDedupWithSuffix
    );
    assert!(!pd.keep_unicode_in_filenames);
}
/// TOML values reach the path-derivation fields. Pin this so anyone
/// refactoring the resolver doesn't accidentally swallow TOML settings.
#[test]
fn resolve_path_derivation_reads_toml() {
    let toml: TomlConfig = toml::from_str(
        r#"
        [download]
        folder_structure = "%Y/%m"

        [filters]
        exclude = ["live-photo-stills", "live-photo-videos"]
        [photos]
        file_match_policy = "name-id7"
        "#,
    )
    .unwrap();
    let pd = resolve_path_derivation_fields(Some(&toml)).unwrap();
    assert_eq!(pd.folder_structure, "%Y/%m");
    assert_eq!(pd.live_photo_mode, LivePhotoMode::Skip);
    assert_eq!(pd.file_match_policy, FileMatchPolicy::NameId7);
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
fn test_build_albums_no_toml_no_cli() {
    // v0.13 no-flag default: every user album plus an unfiled pass.
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_album_raw(&cfg, &["all"]);
    assert!(cfg.filters.selection.unfiled);
}
#[test]
fn test_build_album_all_is_case_insensitive() {
    for raw in ["all", "ALL", "All", "aLL"] {
        let cfg = build_from_toml(&format!("[filters]\nalbums = [\"{raw}\"]\n")).unwrap();
        assert_eq!(
            cfg.filters.selection.albums.to_raw(),
            strings(&["all"]),
            "'{raw}' should resolve to AlbumSelector::All"
        );
    }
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
fn test_build_album_all_from_toml() {
    let toml_str = r#"
        [filters]
        albums = ["all"]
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
}
#[test]
fn test_build_default_is_all_with_album_template() {
    let cfg = build_from_toml("[download]\nfolder_structure_albums = \"{album}/%Y/%m\"\n").unwrap();
    assert_album_raw(&cfg, &["all"]);
}
#[test]
fn test_build_album_named_preserved() {
    let cfg = build_from_toml("[filters]\nalbums = [\"Vacation\", \"Trip\"]\n").unwrap();
    // Names are normalised through the v0.13 selector grammar, which uses
    // a BTreeSet for deterministic ordering — alphabetical, regardless of
    // input order.
    assert_album_raw(&cfg, &["Trip", "Vacation"]);
}
#[test]
fn test_build_album_inline_exclude_only_implies_all() {
    // `albums = ["!Family"]` with no positive value resolves to "all minus
    // Family" via the selector grammar; no explicit `all` needed.
    let cfg = build_from_toml("[filters]\nalbums = [\"!Family\"]\n").unwrap();
    assert_album_raw(&cfg, &["all", "!Family"]);
}
#[test]
fn test_build_album_all_with_inline_exclude() {
    let cfg = build_from_toml("[filters]\nalbums = [\"all\", \"!Family\"]\n").unwrap();
    assert_album_raw(&cfg, &["all", "!Family"]);
}
#[test]
fn test_build_album_named_with_inline_exclude() {
    let cfg = build_from_toml("[filters]\nalbums = [\"Vacation\", \"!Family\"]\n").unwrap();
    assert_album_raw(&cfg, &["Vacation", "!Family"]);
}

#[test]
fn test_build_album_contradiction_bails() {
    let err = build_from_toml("[filters]\nalbums = [\"Vacation\", \"!Vacation\"]\n").unwrap_err();
    assert!(
        err.to_string().contains("includes and excludes"),
        "unexpected error: {err}"
    );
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
#[test]
fn test_build_album_token_rejected_after_date() {
    let err = build_from_toml("[download]\nfolder_structure = \"%Y/{album}/%m\"\n").unwrap_err();
    assert!(
        err.to_string().contains(
            "`{album}` cannot be used in [download].folder_structure. \
             Move it to [download].folder_structure_albums."
        ),
        "unexpected error: {err}"
    );
}
#[test]
fn test_build_album_token_rejected_as_trailing() {
    let err = build_from_toml("[download]\nfolder_structure = \"%Y/%m/{album}\"\n").unwrap_err();
    assert!(
        err.to_string().contains(
            "`{album}` cannot be used in [download].folder_structure. \
             Move it to [download].folder_structure_albums."
        ),
        "unexpected error: {err}"
    );
}
#[test]
fn test_build_album_token_rejected_duplicate() {
    let err =
        build_from_toml("[download]\nfolder_structure = \"{album}/%Y/{album}\"\n").unwrap_err();
    assert!(
        err.to_string().contains(
            "`{album}` cannot be used in [download].folder_structure. \
             Move it to [download].folder_structure_albums."
        ),
        "unexpected error: {err}"
    );
}
#[test]
fn test_build_no_album_token_no_migration() {
    // Without `{album}` in the template there is nothing to migrate;
    // both fields keep their resolved values.
    let cfg = build_from_toml("[download]\nfolder_structure = \"%Y/%m\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure, "%Y/%m");
    assert_eq!(cfg.download.folder_structure_albums, "{album}");
}

#[test]
fn test_folder_structure_valid_tokens_accepted() {
    let cfg = build_from_toml("[download]\nfolder_structure = \"%Y/%m/%d\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure, "%Y/%m/%d");
}
#[test]
fn test_folder_structure_all_tokens_accepted() {
    let cfg = build_from_toml("[download]\nfolder_structure = \"%Y/%m/%d/%H/%M/%S\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure, "%Y/%m/%d/%H/%M/%S");
}
#[test]
fn test_folder_structure_none_bypasses_validation() {
    let cfg = build_from_toml("[download]\nfolder_structure = \"none\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure, "none");
}
#[test]
fn test_folder_structure_strftime_tokens_accepted() {
    // Full strftime support: %B (month name), %X (locale time), etc. are valid
    let cfg = build_from_toml("[download]\nfolder_structure = \"%Y/%B/%d\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure, "%Y/%B/%d");
}
#[test]
fn test_folder_structure_wrapped_format_accepted() {
    let cfg = build_from_toml("[download]\nfolder_structure = \"{:%Y/%m/%d}\"\n").unwrap();
    assert_eq!(cfg.download.folder_structure, "{:%Y/%m/%d}");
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
fn assert_sf_all(sel: &crate::selection::SmartFolderSelector, sensitive: bool, want_ex: &[&str]) {
    let crate::selection::SmartFolderSelector::All {
        include_sensitive,
        excluded,
    } = sel
    else {
        panic!("expected All, got {sel:?}");
    };
    assert_eq!(*include_sensitive, sensitive, "include_sensitive mismatch");
    for n in want_ex {
        assert!(excluded.contains(*n), "missing exclude {n}");
    }
}
#[test]
fn test_smart_folders_default_is_none() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(
        cfg.filters.selection.smart_folders,
        crate::selection::SmartFolderSelector::None
    );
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
fn test_smart_folders_all_sentinel() {
    let cfg = build_from_toml("[filters]\nsmart_folders = [\"all\"]\n").unwrap();
    assert_sf_all(&cfg.filters.selection.smart_folders, false, &[]);
}
#[test]
fn test_smart_folders_from_toml() {
    let cfg = build_from_toml(
        "[filters]\nsmart_folders = [\"all-with-sensitive\", \"!Recently Deleted\"]\n",
    )
    .unwrap();
    assert_sf_all(
        &cfg.filters.selection.smart_folders,
        true,
        &["Recently Deleted"],
    );
}
#[test]
fn test_smart_folders_invalid_combination_bails() {
    let err = build_from_toml("[filters]\nsmart_folders = [\"all\", \"all-with-sensitive\"]\n")
        .unwrap_err();
    assert!(err.to_string().contains("cannot be used together"));
}
#[test]
fn test_unfiled_default_no_flags_is_true() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert!(
        cfg.filters.selection.unfiled,
        "v0.13 default: unfiled = true"
    );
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
#[test]
fn test_unfiled_true_from_toml() {
    let cfg = build_from_toml("[filters]\nunfiled = true\n").unwrap();
    assert!(cfg.filters.selection.unfiled);
}
#[test]
fn test_unfiled_false_disables_named_album_unfiled_pass() {
    // The user explicitly opts out of the unfiled pass when running a
    // named-album sync. Without this opt-out, v0.13's default would
    // run the Vacation pass AND the unfiled pass.
    let cfg = build_from_toml("[filters]\nalbums = [\"Vacation\"]\nunfiled = false\n").unwrap();
    assert!(!cfg.filters.selection.unfiled);
}
#[test]
fn test_unfiled_from_toml() {
    let cfg = build_from_toml("[filters]\nunfiled = false\n").unwrap();
    assert!(!cfg.filters.selection.unfiled);
}
#[test]
fn test_folder_structure_albums_default_is_album_token() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(
        cfg.download.folder_structure_albums,
        DEFAULT_FOLDER_STRUCTURE_ALBUMS
    );
}
#[test]
fn test_folder_structure_smart_folders_default_is_smart_folder_token() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(
        cfg.download.folder_structure_smart_folders,
        DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS
    );
}
#[test]
fn test_folder_structure_albums_from_toml() {
    let toml_str = "[download]\nfolder_structure_albums = \"{album}/%Y\"\n";
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.download.folder_structure_albums, "{album}/%Y");
}
#[test]
fn test_folder_structure_smart_folders_from_toml() {
    let toml_str = "[download]\nfolder_structure_smart_folders = \"{smart-folder}/%Y\"\n";
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(
        cfg.download.folder_structure_smart_folders,
        "{smart-folder}/%Y"
    );
}
