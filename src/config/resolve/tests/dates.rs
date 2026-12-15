#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Capture date limits.

use super::*;

#[test]
fn test_build_skip_dates_from_toml() {
    let toml_str = r#"
        [filters]
        skip_created_before = "2024-01-01"
        skip_created_after = "2025-01-01"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(cfg.filters.skip_created_before.is_some());
    assert!(cfg.filters.skip_created_after.is_some());
}

#[test]
fn retired_count_inputs_fail_before_resolution() {
    for setting in [
        "recent = 500",
        "recent = \"100\"",
        "recent = \"14d\"",
        "recent_scope = \"global\"",
        "recent_scope = \"per-filter\"",
    ] {
        let body = format!("[filters]\n{setting}\nskip_created_before = \"2025-01-01\"\n");
        assert!(
            toml::from_str::<TomlConfig>(&body)
                .unwrap_err()
                .to_string()
                .contains("unknown field `recent")
        );
    }
}
#[test]
fn test_build_skip_dates_cli_overrides_toml() {
    let toml_str = r#"
        [filters]
        skip_created_before = "2024-01-01"
        skip_created_after = "2025-01-01"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let mut sync = default_sync();
    sync.skip_created_before = Some("2023-06-01".to_string());
    sync.skip_created_after = Some("2024-06-01".to_string());
    let cfg = Config::build(&default_globals(), &default_password(), sync, Some(&toml)).unwrap();
    let before = cfg.filters.skip_created_before.unwrap();
    assert_eq!(
        before,
        CreatedDateFilter::CaptureDate(jiff::civil::date(2023, 6, 1))
    );
    let after = cfg.filters.skip_created_after.unwrap();
    assert_eq!(
        after,
        CreatedDateFilter::CaptureDate(jiff::civil::date(2024, 6, 1))
    );
}
#[test]
fn test_toml_skip_dates_reject_relative_syntax_before_resolution() {
    for key in ["skip_created_before", "skip_created_after"] {
        let err = toml::from_str::<TomlConfig>(&format!("[filters]\n{key} = \"30d\"\n"))
            .unwrap_err()
            .to_string();
        assert!(err.contains(&format!("filters.{key}")), "{err}");
        assert!(
            err.contains("Relative dates such as 30d are no longer supported"),
            "{err}"
        );
        assert!(err.contains("remove this date limit"), "{err}");
        assert!(err.contains("YYYY-MM-DD"), "{err}");
    }
}
#[test]
fn test_build_invalid_date_from_toml_errors() {
    let toml_str = r#"
        [filters]
        skip_created_before = "not-a-date"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let result = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    );
    assert!(result.is_err());
}

#[test]
fn test_contradictory_date_filter_succeeds() {
    // A contradictory window is a warning, not an error.
    let mut sync = default_sync();
    sync.skip_created_before = Some("2025-06-01".to_string());
    sync.skip_created_after = Some("2025-01-01".to_string());
    let cfg = Config::build(&default_globals(), &default_password(), sync, None);
    assert!(
        cfg.is_ok(),
        "Contradictory date filters should warn, not error"
    );
    let cfg = cfg.unwrap();
    assert!(
        cfg.filters
            .skip_created_before
            .unwrap()
            .is_strictly_after(cfg.filters.skip_created_after.unwrap())
    );
}

#[test]
fn test_build_relative_skip_created_before_rejected() {
    let mut sync = default_sync();
    sync.skip_created_before = Some("30d".to_string());
    let err = Config::build(&default_globals(), &default_password(), sync, None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("[filters].skip_created_before or --skip-created-before"),
        "{err}"
    );
    assert!(
        err.contains("Relative dates such as 30d are no longer supported"),
        "{err}"
    );
    assert!(err.contains("YYYY-MM-DD"), "{err}");
}
#[test]
fn test_build_relative_skip_created_after_rejected_with_fixed_lower_bound() {
    let mut sync = default_sync();
    sync.skip_created_before = Some("2024-01-01".to_string());
    sync.skip_created_after = Some("30d".to_string());
    let err = Config::build(&default_globals(), &default_password(), sync, None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("[filters].skip_created_after or --skip-created-after"),
        "{err}"
    );
    assert!(
        err.contains("Relative dates such as 30d are no longer supported"),
        "{err}"
    );
    assert!(err.contains("YYYY-MM-DD"), "{err}");
}
#[test]
fn test_build_fixed_skip_created_before() {
    let mut sync = default_sync();
    sync.skip_created_before = Some("2024-01-01".to_string());
    let cfg = Config::build(&default_globals(), &default_password(), sync, None).unwrap();
    assert!(cfg.filters.skip_created_before.is_some());
}
#[test]
fn test_toml_relative_recent_rejected_even_with_fixed_date_bound() {
    let toml_str = r#"
        [filters]
        recent = "14d"
        skip_created_before = "2024-01-01"
    "#;
    let err = toml::from_str::<TomlConfig>(toml_str)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown field `recent`"), "{err}");
}
#[test]
fn test_retired_count_from_toml_integer() {
    let toml_str = r#"
        [filters]
        recent = 250
    "#;
    assert!(
        toml::from_str::<TomlConfig>(toml_str)
            .unwrap_err()
            .to_string()
            .contains("unknown field `recent`")
    );
}
#[test]
fn test_build_recent_scope_without_recent_rejected() {
    let toml_str = r#"
        [filters]
        recent_scope = "per-filter"
    "#;
    let err = toml::from_str::<TomlConfig>(toml_str)
        .unwrap_err()
        .to_string();
    assert!(err.contains("recent_scope"), "{err}");
    assert!(err.contains("recent"), "{err}");
}
#[test]
fn test_toml_relative_recent_rejected_before_scope_resolution() {
    let toml_str = r#"
        [filters]
        recent = "14d"
        recent_scope = "per-filter"
    "#;
    let err = toml::from_str::<TomlConfig>(toml_str)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown field `recent`"), "{err}");
}
#[test]
fn test_build_toml_fixed_skip_created_before() {
    let toml_str = r#"
        [filters]
        skip_created_before = "2024-01-01"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let sync = default_sync();
    let cfg = Config::build(&default_globals(), &default_password(), sync, Some(&toml)).unwrap();
    assert_eq!(
        cfg.filters.skip_created_before,
        Some(CreatedDateFilter::CaptureDate(jiff::civil::date(
            2024, 1, 1
        )))
    );
}
