#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Media kinds, live photos and file naming.

use super::*;

#[test]
fn new_config_uses_suffix_and_rejects_retired_naming() {
    let config = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(
        config.photos.edited_naming,
        crate::types::EditedNaming::Suffix
    );
    assert!(
        !toml::to_string(&config.to_toml())
            .unwrap()
            .contains("edited_naming")
    );
    for naming in ["primary", "suffix", "anything"] {
        assert!(
            toml::from_str::<TomlConfig>(&format!("[photos]\nedited_naming='{naming}'")).is_err()
        );
    }
}

#[test]
fn edited_as_primary_controls_effective_edited_naming() {
    use crate::types::EditedNaming;
    for (input, expected) in [
        ("", EditedNaming::Suffix),
        ("[photos]\nedited_as_primary = false", EditedNaming::Suffix),
        ("[photos]\nedited_as_primary = true", EditedNaming::Primary),
    ] {
        let toml: TomlConfig = toml::from_str(input).unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert_eq!(cfg.photos.edited_naming, expected, "input: {input}");
        let fields = resolve_path_derivation_fields(Some(&toml)).unwrap();
        assert_eq!(fields.edited_naming, expected, "input: {input}");
    }
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        None,
    )
    .unwrap();
    assert_eq!(cfg.photos.edited_naming, EditedNaming::Suffix);
}

#[test]
fn test_build_mov_filename_policy_from_toml() {
    let toml_str = r#"
        [photos]
        live_photo_mov_filename_policy = "original"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(matches!(
        cfg.photos.live_photo_mov_filename_policy,
        LivePhotoMovFilenamePolicy::Original
    ));
}
#[test]
fn test_build_file_match_policy_from_toml() {
    let toml_str = r#"
        [photos]
        file_match_policy = "name-id7"
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert!(matches!(
        cfg.photos.file_match_policy,
        FileMatchPolicy::NameId7
    ));
}

#[test]
fn test_live_photo_video_exclusion_keeps_stills() {
    let sync = default_sync();
    let toml_str = "[filters]\nexclude = ['live-photo-videos']\n";
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(&default_globals(), &default_password(), sync, Some(&toml)).unwrap();
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::ImageOnly);
}
#[test]
fn test_live_photo_mode_from_toml() {
    let toml_str = "[filters]\nexclude = ['live-photo-stills']\n";
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let cfg = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap();
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::VideoOnly);
}
#[test]
fn test_filename_exclude_from_toml() {
    let toml_str = "[filters]\nfilename_exclude = [\"*.AAE\", \"*.TMP\"]\n";
    assert!(toml::from_str::<TomlConfig>(toml_str).is_err());
}
#[test]
fn test_filename_exclude_invalid_glob_rejected() {
    assert!(toml::from_str::<TomlConfig>("[filters]\nfilename_exclude = ['[invalid']").is_err());
}

#[test]
fn test_build_excluding_all_components_rejected() {
    let toml_str = r#"
        [filters]
        exclude = ["photos", "videos", "live-photo-stills", "live-photo-videos"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let err = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("excludes every media type"),
        "error should explain the outcome; got: {err}"
    );
    assert!(
        err.contains("exclude"),
        "error should name the conflicting field; got: {err}"
    );
}
#[test]
fn test_build_duplicate_media_rejected() {
    let toml_str = r#"
        [filters]
        exclude = ["photos", "photos"]
    "#;
    let toml: TomlConfig = toml::from_str(toml_str).unwrap();
    let err = Config::build(
        &default_globals(),
        &default_password(),
        default_sync(),
        Some(&toml),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("duplicate `photos`"), "{err}");
}
#[test]
fn test_build_legacy_skip_media_toml_keys_rejected() {
    for key in ["skip_videos", "skip_photos"] {
        let toml_str = format!("[filters]\n{key} = true\n");
        let err = toml::from_str::<TomlConfig>(&toml_str).unwrap_err();
        assert!(err.to_string().contains(&format!("unknown field `{key}`")));
    }
}
#[test]
fn test_build_skip_videos_and_photos_with_image_only_allowed() {
    let cfg = build_from_toml("[filters]\nexclude = ['photos', 'videos', 'live-photo-videos']\n")
        .unwrap();
    assert_eq!(cfg.filters.media.to_kinds(), vec![MediaKind::LivePhotos]);
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::ImageOnly);
}
#[test]
fn test_build_skip_videos_and_photos_with_video_only_allowed() {
    // Obscure but legitimate: user wants only Live Photo MOV
    // companions. video-only mode keeps the MOV while excluding photos
    // and videos drops everything else. Must not error.
    let cfg = build_from_toml("[filters]\nexclude = ['photos', 'videos', 'live-photo-stills']\n")
        .unwrap();
    assert!(cfg.filters.media.skip_videos());
    assert!(cfg.filters.media.skip_photos());
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::VideoOnly);
}
#[test]
fn test_build_skip_videos_and_photos_with_both_allowed() {
    // Default live-photo-mode is Both. With photos and videos excluded,
    // Live Photo MOVs still download (`videos` targets pure videos, not
    // Live Photo video companions). Must not error.
    let cfg = build_from_toml("[filters]\nexclude = ['photos', 'videos']\n").unwrap();
    assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::Both);
}
#[test]
fn test_build_skip_videos_alone_ok() {
    let cfg = build_from_toml("[filters]\nexclude = ['videos']\n").unwrap();
    assert!(cfg.filters.media.skip_videos());
    assert!(!cfg.filters.media.skip_photos());
}
#[test]
fn test_build_media_from_toml() {
    let toml_str = r#"
        [filters]
        exclude = ["photos"]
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
        cfg.filters.media.to_kinds(),
        vec![MediaKind::Videos, MediaKind::LivePhotos]
    );
    assert!(cfg.filters.media.skip_photos());
    assert!(!cfg.filters.media.skip_videos());
}
