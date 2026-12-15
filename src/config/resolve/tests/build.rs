#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Defaults, flags and settings that `Config::build` carries through.

use super::*;

#[test]
fn test_build_defaults_no_toml() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(cfg.auth.username, "u@example.com");
    assert_eq!(cfg.download.threads_num, 10);
    assert_eq!(cfg.download.folder_structure, "%Y/%m/%d");
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["primary".to_string()]
    );
    assert!(matches!(cfg.auth.domain, Domain::Com));
}
#[test]
fn test_build_toml_provides_defaults() {
    let toml_str = r#"
        [download]
        threads = 4
        folder_structure = "%Y-%m"

        [filters]
        libraries = ["SharedSync-ABC"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.download.threads_num, 4);
    assert_eq!(cfg.download.folder_structure, "%Y-%m");
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["SharedSync-ABC".to_string()]
    );
}

#[test]
fn test_build_hardcoded_default_when_both_absent() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(cfg.download.threads_num, 10);
}
#[test]
fn test_build_bandwidth_limit_resolution() {
    struct Case {
        name: &'static str,
        toml: Option<&'static str>,
        toml_threads: Option<u16>,
        want_limit: Option<u64>,
        want_threads: u16,
    }
    let cases = [
        Case {
            name: "plain bytes set limit, threads defaults to 1",
            toml: Some("5000000"),
            toml_threads: None,
            want_limit: Some(5_000_000),
            want_threads: 1,
        },
        Case {
            name: "toml string parses into u64",
            toml: Some("2M"),
            toml_threads: None,
            want_limit: Some(2_000_000),
            want_threads: 1,
        },
        Case {
            name: "toml threads overrides auto-1",
            toml: Some("1M"),
            toml_threads: Some(3),
            want_limit: Some(1_000_000),
            want_threads: 3,
        },
        Case {
            name: "no limit keeps default 10 threads",
            toml: None,
            toml_threads: None,
            want_limit: None,
            want_threads: 10,
        },
    ];

    for case in cases {
        let toml = match (case.toml, case.toml_threads) {
            (None, None) => None,
            (limit, threads) => {
                let mut body = "[download]\n".to_string();
                if let Some(l) = limit {
                    body.push_str(&format!("bandwidth_limit = \"{l}\"\n"));
                }
                if let Some(t) = threads {
                    body.push_str(&format!("threads = {t}\n"));
                }
                Some(toml::from_str::<TomlConfig>(&body).unwrap())
            }
        };
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            toml.as_ref(),
        )
        .unwrap_or_else(|e| panic!("{}: build failed: {e}", case.name));
        assert_eq!(
            cfg.download.bandwidth_limit, case.want_limit,
            "{}",
            case.name
        );
        assert_eq!(cfg.download.threads_num, case.want_threads, "{}", case.name);
    }
}

#[test]
fn test_build_bandwidth_limit_invalid_toml_rejected() {
    let toml_str = r#"
        [download]
        bandwidth_limit = "not_a_value"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let err = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .expect_err("invalid bandwidth_limit should fail build");
    assert!(
        err.to_string().contains("bandwidth_limit"),
        "error should mention bandwidth_limit: {err}"
    );
}
#[test]
fn test_build_boolean_flag_from_toml() {
    let toml_str = r#"
        [metadata]
        embed = ["capture-date"]

        [filters]
        exclude = ["videos"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(cfg.metadata.switches().set_exif_datetime);
    assert!(cfg.filters.media.skip_videos());
}

#[test]
fn test_build_toml_directory_unchanged() {
    // `[download].directory` sets the download folder.
    let toml_str = r#"
        [download]
        directory = "/photos/via-toml"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.download.directory, PathBuf::from("/photos/via-toml"));
}

#[test]
fn test_build_all_defaults_no_toml_exhaustive() {
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    // Auth
    assert_eq!(cfg.auth.username, "u@example.com");
    assert!(cfg.auth.password.is_none());
    assert!(matches!(cfg.auth.domain, Domain::Com));
    assert!(cfg.auth.cookie_directory.ends_with("kei/cookies"));
    // Download
    assert_eq!(cfg.download.folder_structure, "%Y/%m/%d");
    assert_eq!(cfg.download.threads_num, 10);
    assert!(!cfg.metadata.switches().set_exif_datetime);
    assert!(!cfg.download.no_progress_bar);
    // Filters
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["primary".to_string()]
    );
    assert_album_raw(&cfg, &["all"]);
    assert!(
        cfg.filters.selection.unfiled,
        "v0.13 default: unfiled = true"
    );
    assert!(!cfg.filters.media.skip_videos());
    assert!(!cfg.filters.media.skip_photos());
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::Both);
    assert!(cfg.filters.skip_created_before.is_none());
    assert!(cfg.filters.skip_created_after.is_none());
    // Photos
    assert!(matches!(
        cfg.photos.live_photo_mov_filename_policy,
        LivePhotoMovFilenamePolicy::Suffix
    ));
    assert!(matches!(
        cfg.photos.file_match_policy,
        FileMatchPolicy::NameSizeDedupWithSuffix
    ));
    assert!(!cfg.photos.keep_unicode_in_filenames);
    // Watch
    assert!(cfg.watch.interval.is_none());
    assert!(!cfg.watch.notify_systemd);
    // Misc
    assert!(!cfg.runtime.dry_run);
    assert!(!cfg.runtime.only_print_filenames);
    assert!(!cfg.runtime.refresh_metadata);
    assert!(!cfg.runtime.repair_capture_timestamps);
    // Notifications
    assert!(cfg.notifications.script.is_none());
}

#[test]
fn test_build_domain_cli_overrides_toml() {
    let toml_str = r#"
        [auth]
        domain = "cn"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let mut globals = default_globals();
    let pw = default_password();
    globals.domain = Some(Domain::Com);
    let cfg = Config::build(&globals, &pw, default_sync(), Some(&toml)).unwrap();
    assert!(matches!(cfg.auth.domain, Domain::Com));
}
#[test]
fn test_build_domain_from_toml() {
    let toml_str = r#"
        [auth]
        domain = "cn"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(matches!(cfg.auth.domain, Domain::Cn));
}
/// Escape backslashes for embedding a path in a TOML string literal.
#[test]
fn test_build_directory_tilde_expansion() {
    let toml_str = r#"
        [download]
        directory = "~/photos"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    if let Some(home) = dirs::home_dir() {
        assert_eq!(cfg.download.directory, home.join("photos"));
    }
}
#[test]
fn retired_lifetime_retry_config_refuses_before_resolution() {
    for value in ["0", "10", "25", "\"invalid\""] {
        let error =
            toml::from_str::<TomlConfig>(&format!("[download.retry]\nper_asset = {value}\n"))
                .unwrap_err();
        assert!(error.to_string().contains("unknown field `retry`"));
    }
}

#[test]
fn test_build_all_boolean_flags_from_toml() {
    // `media` replaces the old durable skip booleans. This keeps the
    // test anchored to the TOML-first filter surface while still checking
    // the derived runtime skip flags.
    let toml_str = r#"
        [metadata]
        embed = ["capture-date"]

        [ui]
        progress_bar = false

        [filters]
        exclude = ["videos", "live-photo-stills", "live-photo-videos"]

        [photos]
        keep_unicode_in_filenames = true

        [watch]
        notify_systemd = true
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(cfg.metadata.switches().set_exif_datetime);
    assert!(cfg.download.no_progress_bar);
    assert!(cfg.filters.media.skip_videos());
    assert!(!cfg.filters.media.skip_photos());
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::Skip);
    assert!(cfg.photos.keep_unicode_in_filenames);
    assert!(cfg.watch.notify_systemd);
}

#[test]
fn test_build_boolean_flags_false_in_toml_stays_false() {
    let toml_str = r#"
        [filters]
        exclude = []
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(!cfg.filters.media.skip_videos());
    assert!(!cfg.filters.media.skip_photos());
}

#[cfg(feature = "xmp")]
#[test]
fn test_build_full_toml_all_sections() {
    let toml_str = r#"
        log_level = "warn"

        [auth]
        username = "full@example.com"
        domain = "cn"

        [download]
        directory = "/full/photos"
        folder_structure = "%Y"
        threads = 2

        [metadata]
        embed = ["capture-date"]

        [ui]
        progress_bar = false

        [filters]
        libraries = ["SharedSync-FULL"]
        albums = ["Album1"]
        exclude = ["videos"]

        [photos]
        live_photo_mov_filename_policy = "original"
        file_match_policy = "name-id7"

        [watch]
        interval = 900
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    // default_auth username overrides toml
    assert_eq!(cfg.auth.username, "u@example.com");
    assert!(cfg.auth.password.is_none());
    assert!(matches!(cfg.auth.domain, Domain::Cn));
    assert!(cfg.auth.cookie_directory.ends_with("kei/cookies"));
    assert_eq!(cfg.download.directory, PathBuf::from("/full/photos"));
    assert_eq!(cfg.download.folder_structure, "%Y");
    assert_eq!(cfg.download.threads_num, 2);
    assert!(cfg.metadata.switches().set_exif_datetime);
    assert!(cfg.download.no_progress_bar);
    assert_eq!(
        cfg.filters.selection.libraries.to_raw(),
        vec!["SharedSync-FULL".to_string()]
    );
    assert_album_raw(&cfg, &["Album1"]);
    assert!(cfg.filters.media.skip_videos());
    assert!(matches!(
        cfg.photos.live_photo_mov_filename_policy,
        LivePhotoMovFilenamePolicy::Original
    ));
    assert!(matches!(
        cfg.photos.file_match_policy,
        FileMatchPolicy::NameId7
    ));
    assert_eq!(cfg.watch.interval, Some(900));
}

#[test]
fn test_build_passthrough_flags() {
    let mut sync = default_sync();
    sync.dry_run = true;
    let cfg = Config::build(&default_globals(), &default_password(), sync, None).unwrap();
    assert!(cfg.runtime.dry_run);
}

#[test]
fn test_build_toml_threads_canonical() {
    let toml_str = r#"
        [download]
        threads = 16
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.download.threads_num, 16);
}
