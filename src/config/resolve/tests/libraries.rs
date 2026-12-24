#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Which libraries a sync reads.

use super::*;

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
fn resolve_library_multiple_named_keeps_both() {
    let sel = resolve_library_selector(
        vec!["SharedSync-AAAA".to_string(), "SharedSync-BBBB".to_string()],
        None,
    )
    .unwrap();
    assert_eq!(sel.named.len(), 2);
    assert!(!sel.primary);
}
