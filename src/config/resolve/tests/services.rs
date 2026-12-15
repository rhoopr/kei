#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Watch mode, the HTTP server, notifications, reports and progress output.

use super::*;

#[test]
fn test_build_watch_interval_above_upper_bound_from_toml_rejected() {
    let toml_str = r#"
        [watch]
        interval = 100000
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let result = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    );
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("[watch].interval must be between"),
        "Error should mention watch interval"
    );
}

#[test]
fn test_build_watch_from_toml() {
    let toml_str = r#"
        [watch]
        interval = 1800
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.watch.interval, Some(1800));
}
#[test]
fn test_build_watch_interval_below_minimum_from_toml_rejected() {
    for interval in [0, 1, 59] {
        let toml_str = format!(
            r#"
            [watch]
            interval = {interval}
        "#
        );
        let toml: TomlConfig = toml::from_str(&toml_str).unwrap();
        let result = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        );
        assert!(result.is_err(), "interval {interval} should be rejected");
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("[watch].interval must be between"),
            "Error should mention watch interval"
        );
    }
}

#[test]
fn test_toml_server_port_resolves_in_config() {
    let toml_str = r#"
        [auth]
        username = "user@example.com"
        [download]
        directory = "/photos"
        [server]
        port = 9090
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(config.server.port, 9090);
}
#[test]
fn test_toml_server_port_zero_requests_ephemeral_bind() {
    let toml_str = r#"
        [auth]
        username = "user@example.com"
        [download]
        directory = "/photos"
        [server]
        port = 0
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(config.server.port, 0);
}
#[test]
fn test_default_http_port() {
    // Without any explicit config, http_port should be 9090.
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(config.server.port, 9090);
}
#[test]
fn test_default_http_bind_is_all_interfaces() {
    // The historical default. Kept so Docker's `-p 9090:9090` works out
    // of the box without an extra flag.
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(
        config.server.bind,
        std::net::IpAddr::V4(std::net::Ipv4Addr::new(0, 0, 0, 0)),
    );
}
#[test]
fn test_http_bind_from_toml() {
    let toml_str = r#"
        [server]
        bind = "127.0.0.1"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(
        config.server.bind,
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
    );
}
#[test]
fn test_http_bind_accepts_ipv6() {
    let toml_str = r#"
        [server]
        bind = "::1"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(
        config.server.bind,
        std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    );
}
#[test]
fn test_http_bind_invalid_string_errors() {
    let toml_str = r#"
        [server]
        bind = "not-an-ip"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let err = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .expect_err("invalid IP in [server] bind must error at build time");
    let msg = format!("{err}");
    assert!(msg.contains("bind"), "{msg}");
    assert!(msg.contains("not-an-ip"), "{msg}");
}

#[test]
fn test_build_notification_script_from_toml() {
    let cfg = build_from_toml("[notifications]\nscript = \"/toml/notify.sh\"\n").unwrap();
    assert_eq!(
        cfg.notifications.script,
        Some(PathBuf::from("/toml/notify.sh"))
    );
}
#[test]
fn test_build_notification_script_none_by_default() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert!(cfg.notifications.script.is_none());
}
#[test]
fn test_build_report_json_from_toml() {
    let toml_str = r#"
        [report]
        json = "/toml/run.json"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.report.json, Some(PathBuf::from("/toml/run.json")));
}
#[test]
fn test_build_report_json_none_by_default() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert!(cfg.report.json.is_none());
}

#[test]
fn test_config_build_captures_toml_friendly_true() {
    let toml_input = TomlConfig {
        config_version: Some(2),
        data_dir: None,
        log_level: None,
        auth: None,
        download: None,
        filters: None,
        photos: None,
        metadata: None,
        watch: None,
        notifications: None,
        server: None,
        report: None,
        ui: Some(TomlUi {
            friendly: Some(true),
            progress_bar: None,
        }),
    };
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml_input),
    )
    .unwrap();
    assert_eq!(cfg.ui.friendly_request, Some(true));
    let round_tripped = cfg.to_toml();
    assert_eq!(
        round_tripped.ui.and_then(|u| u.friendly),
        Some(true),
        "to_toml must preserve the user's friendly = true preference"
    );
}
#[test]
fn test_config_build_captures_toml_friendly_false() {
    let toml_input = TomlConfig {
        config_version: Some(2),
        data_dir: None,
        log_level: None,
        auth: None,
        download: None,
        filters: None,
        photos: None,
        metadata: None,
        watch: None,
        notifications: None,
        server: None,
        report: None,
        ui: Some(TomlUi {
            friendly: Some(false),
            progress_bar: None,
        }),
    };
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml_input),
    )
    .unwrap();
    assert_eq!(cfg.ui.friendly_request, Some(false));
    assert_eq!(
        cfg.to_toml().ui.and_then(|u| u.friendly),
        Some(false),
        "to_toml must preserve the user's friendly = false opt-out"
    );
}
#[test]
fn test_config_build_defaults_progress_bar_enabled() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert!(
        !cfg.download.no_progress_bar,
        "progress bar should be enabled by default"
    );
    assert!(
        cfg.to_toml().ui.is_none(),
        "default progress-bar behavior should not create [ui]"
    );
}
#[test]
fn test_config_build_captures_toml_progress_bar_false() {
    let parsed: TomlConfig = toml::from_str("[ui]\nprogress_bar = false\n").unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&parsed),
    )
    .unwrap();
    assert!(
        cfg.download.no_progress_bar,
        "[ui].progress_bar = false should durably disable progress"
    );
    assert_eq!(
        cfg.to_toml().ui.and_then(|u| u.progress_bar),
        Some(false),
        "to_toml should round-trip the durable progress-bar opt-out"
    );
}
#[test]
fn test_no_progress_bar_cli_overrides_toml_progress_bar_true() {
    let parsed: TomlConfig = toml::from_str("[ui]\nprogress_bar = true\n").unwrap();
    let mut sync = default_sync();
    sync.no_progress_bar = true;
    let cfg = Config::build(&default_globals(), &default_password(), sync, Some(&parsed)).unwrap();
    assert!(
        cfg.download.no_progress_bar,
        "--no-progress-bar should disable progress for this run even when TOML enables it"
    );
}

//
// Pure policy via `resolve_notify_systemd` so the truth table is
// testable without mutating the process environment (which would race
// under parallel test execution).

#[test]
fn resolve_notify_systemd_explicit_toml_wins() {
    // An explicit setting beats socket detection in both directions;
    // `false` is the escape hatch for a unit that sets NOTIFY_SOCKET but
    // wants kei to stay silent.
    assert!(resolve_notify_systemd(Some(true), false));
    assert!(resolve_notify_systemd(Some(true), true));
    assert!(!resolve_notify_systemd(Some(false), true));
    assert!(!resolve_notify_systemd(Some(false), false));
}
#[test]
fn resolve_notify_systemd_auto_detect_when_nothing_set() {
    // No explicit setting: follow the NOTIFY_SOCKET signal.
    assert!(resolve_notify_systemd(None, true));
    assert!(!resolve_notify_systemd(None, false));
}
