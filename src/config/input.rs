//! TOML input schema and file loading.

use super::runtime::MediaExclusion;
use crate::types::{Domain, FileMatchPolicy, LivePhotoMovFilenamePolicy, LogLevel};
use serde::{Deserialize, Serialize};
use std::path::Path;

// ── TOML config structs ─────────────────────────────────────────────

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlConfig {
    pub config_version: Option<u32>,
    pub data_dir: Option<String>,
    pub log_level: Option<LogLevel>,
    pub auth: Option<TomlAuth>,
    pub download: Option<TomlDownload>,
    pub filters: Option<TomlFilters>,
    pub photos: Option<TomlPhotos>,
    pub metadata: Option<TomlMetadata>,
    pub watch: Option<TomlWatch>,
    pub notifications: Option<TomlNotifications>,
    pub server: Option<TomlServer>,
    pub report: Option<TomlReport>,
    pub ui: Option<TomlUi>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlUi {
    /// Friendly terminal progress and summaries. Defaults to `true` on a plain
    /// TTY; auto-disabled in non-TTY, service, container, systemd,
    /// machine-output, or explicit `--log-level` / `RUST_LOG` contexts. The
    /// CLI flags `--friendly` and `--no-friendly` override this value for one
    /// invocation.
    pub friendly: Option<bool>,
    /// Durable progress-bar default. Defaults to true. The CLI
    /// `--no-progress-bar` flag remains a one-run disable override.
    pub progress_bar: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlNotifications {
    pub script: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlReport {
    pub json: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlAuth {
    pub username: Option<String>,
    pub password: Option<String>,
    pub password_file: Option<String>,
    pub password_command: Option<String>,
    pub domain: Option<Domain>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlDownload {
    pub directory: Option<String>,
    pub folder_structure: Option<String>,
    /// v0.13+ per-category template for album passes. Default `{album}`.
    pub folder_structure_albums: Option<String>,
    /// v0.13+ per-category template for smart-folder passes. Default
    /// `{smart-folder}`.
    pub folder_structure_smart_folders: Option<String>,
    pub threads: Option<u16>,
    pub bandwidth_limit: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlMetadata {
    /// Fields written into media files.
    pub embed: Option<Vec<super::MetadataField>>,
    /// Fields written into `.xmp` sidecars.
    pub sidecar: Option<Vec<super::MetadataField>>,
    // The switches older files used. They are parsed only so a refusal can
    // print the `embed` and `sidecar` lines that write the same output.
    pub set_exif_datetime: Option<bool>,
    pub set_exif_orientation: Option<bool>,
    pub set_exif_rating: Option<bool>,
    pub set_exif_gps: Option<bool>,
    pub set_exif_description: Option<bool>,
    #[cfg(feature = "xmp")]
    pub embed_xmp: Option<bool>,
    #[cfg(feature = "xmp")]
    pub xmp_sidecar: Option<bool>,
    #[cfg(feature = "xmp")]
    pub include_albums: Option<bool>,
    #[cfg(feature = "xmp")]
    pub include_people: Option<bool>,
}

impl TomlMetadata {
    /// Whether any of the older metadata switches is written.
    pub(crate) fn has_switches(&self) -> bool {
        let switches = [
            self.set_exif_datetime,
            self.set_exif_orientation,
            self.set_exif_rating,
            self.set_exif_gps,
            self.set_exif_description,
            #[cfg(feature = "xmp")]
            self.embed_xmp,
            #[cfg(feature = "xmp")]
            self.xmp_sidecar,
            #[cfg(feature = "xmp")]
            self.include_albums,
            #[cfg(feature = "xmp")]
            self.include_people,
        ];
        switches.iter().any(Option::is_some)
    }

    /// The written switches, `false` when omitted.
    pub(crate) fn switches(&self) -> super::MetadataSwitches {
        #[cfg_attr(
            not(feature = "xmp"),
            expect(unused_mut, reason = "xmp switches only exist with the feature")
        )]
        let mut switches = super::MetadataSwitches {
            set_exif_datetime: self.set_exif_datetime.unwrap_or(false),
            set_exif_orientation: self.set_exif_orientation.unwrap_or(false),
            set_exif_rating: self.set_exif_rating.unwrap_or(false),
            set_exif_gps: self.set_exif_gps.unwrap_or(false),
            set_exif_description: self.set_exif_description.unwrap_or(false),
            ..super::MetadataSwitches::default()
        };
        #[cfg(feature = "xmp")]
        {
            switches.embed_xmp = self.embed_xmp.unwrap_or(false);
            switches.xmp_sidecar = self.xmp_sidecar.unwrap_or(false);
            switches.include_albums = self.include_albums.unwrap_or(false);
            switches.include_people = self.include_people.unwrap_or(false);
        }
        switches
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlFilters {
    /// Repeatable library selector. Accepts `primary`, `shared`, `all`,
    /// `none`, raw zone names, and `!name` exclusions.
    pub libraries: Option<Vec<String>>,
    pub albums: Option<Vec<String>>,
    /// Smart-folder selector. Same value grammar as `albums`.
    pub smart_folders: Option<Vec<String>>,
    /// Unfiled-pass toggle. Default: `true`.
    pub unfiled: Option<bool>,
    pub exclude: Option<Vec<MediaExclusion>>,
    #[serde(default, deserialize_with = "deserialize_created_before")]
    pub skip_created_before: Option<String>,
    #[serde(default, deserialize_with = "deserialize_created_after")]
    pub skip_created_after: Option<String>,
}

fn deserialize_created_before<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    deserialize_fixed_date(deserializer, "filters.skip_created_before")
}

fn deserialize_created_after<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    deserialize_fixed_date(deserializer, "filters.skip_created_after")
}

// Validate at input, before a CLI override can hide an unsupported saved limit.
fn deserialize_fixed_date<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
    key: &str,
) -> Result<Option<String>, D::Error> {
    let value = Option::<String>::deserialize(deserializer)?;
    if let Some(value) = &value
        && value.ends_with('d')
    {
        super::runtime::parse_created_date_filter(value)
            .map_err(|error| <D::Error as serde::de::Error>::custom(format!("{key}: {error}")))?;
    }
    Ok(value)
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlPhotos {
    pub live_photo_mov_filename_policy: Option<LivePhotoMovFilenamePolicy>,
    /// Keep selected edited renditions at the asset's ordinary filename while
    /// originals, previous edits and sidecars are preserved independently.
    /// Defaults to `false` (edited files use an `_edited` suffix).
    pub edited_as_primary: Option<bool>,
    pub file_match_policy: Option<FileMatchPolicy>,
    pub keep_unicode_in_filenames: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlWatch {
    pub interval: Option<u64>,
    pub notify_systemd: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TomlServer {
    pub port: Option<u16>,
    pub bind: Option<String>,
}

/// Load a TOML config file. Returns `Ok(None)` if the file doesn't exist
/// and `required` is false. Errors if the file doesn't exist and `required` is true.
#[cfg(test)]
pub(crate) fn load_toml_config(path: &Path, required: bool) -> anyhow::Result<Option<TomlConfig>> {
    load_toml_config_with_source(path, required).map(|(config, _source)| config)
}

pub(crate) fn load_toml_config_with_source(
    path: &Path,
    required: bool,
) -> anyhow::Result<(Option<TomlConfig>, super::ConfigSource)> {
    use anyhow::Context;

    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let config = parse_config_text(&contents, path)?;
            // Warn if config contains a password and file permissions are too open
            #[cfg(unix)]
            if config.auth.as_ref().is_some_and(|a| a.password.is_some()) {
                use std::os::unix::fs::MetadataExt;
                if let Ok(meta) = std::fs::metadata(path) {
                    let mode = meta.mode();
                    if mode & 0o077 != 0 {
                        tracing::warn!(
                            target: "kei::config",
                            path = %path.display(),
                            mode = format_args!("{mode:o}"),
                            "The config file contains your password ([auth].password), and \
                             other users on this computer may be able to read it. Run \
                             `chmod 600 {}` to fix this.",
                            path.display()
                        );
                    }
                }
            }
            Ok((
                Some(config),
                super::ConfigSource::File {
                    path: std::path::absolute(path)?,
                },
            ))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => Ok((
            None,
            super::ConfigSource::Absent {
                path: std::path::absolute(path)?,
                explicitly_selected: false,
            },
        )),
        Err(e) => Err(e).context(format!("Could not read config file {}", path.display()))?,
    }
}

/// Parse a config file's text and check its `config_version`, with the
/// messages kei gives for retired settings. `path` names the file in them.
pub(crate) fn parse_config_text(contents: &str, path: &Path) -> anyhow::Result<TomlConfig> {
    let config: TomlConfig = toml::from_str(contents).map_err(|err| {
        let parse_error = err.to_string();
        let mut message = format!(
            "Failed to parse config file {}: {parse_error}",
            path.display()
        );
        if parse_error.contains("unknown field") {
            message.push_str("\n\n");
            if parse_error.contains("`retry`") {
                message.push_str("Retry limits are no longer configurable. Remove the [download.retry] section. kei retries a failed download 3 times in a row, then again on later syncs. Configuration was not changed.");
            } else if parse_error.contains("`temp_suffix`") {
                message.push_str("The partial-download suffix is no longer configurable. Remove temp_suffix from [download]. Partial downloads always end in .kei-tmp; exclude *.kei-tmp in tools that watch the download folder. Partial files left with another suffix are not used again and are safe to delete while kei is not running. Configuration was not changed.");
            } else if parse_error.contains("`edited_naming`") {
                message.push_str("The edited_naming option is retired. Remove edited_naming from [photos]. Set edited_as_primary = true to keep edits at the ordinary filename; false (the default) uses an edited suffix. Recorded managed layouts and interrupted publications retain their existing layout. Configuration was not changed.");
            } else if parse_error.contains("`filename_exclude`") {
                message.push_str("Filename-based selection is no longer supported. Remove filename_exclude from [filters] after reviewing the expanded selection. Use album/library selection or fixed capture-date bounds where appropriate. Configuration was not changed.");
            } else if ["resolution", "live_resolution", "live_photo_mode", "edited", "alternative", "raw_policy", "force_resolution", "media"].iter().any(|key| parse_error.contains(&format!("`{key}`"))) {
                message.push_str("Rendition restrictions are retired. Remove resolution, live_resolution, live_photo_mode, edited, alternative, raw_policy and force_resolution from [photos], and media from [filters]. Selected components now include all available full-resolution originals, current edits and RAW/JPEG renditions. Review [filters].exclude (photos, videos, live-photo-stills, live-photo-videos), then set config_version = 2 at the top of the file to accept this migration. Configuration was not changed.");
            } else if parse_error.contains("`reconcile_every_n_cycles`") {
                message.push_str("Periodic watch reconciliation is no longer supported. Remove reconcile_every_n_cycles from [watch]. Run kei reconcile on your own schedule if you want that check. Configuration was not changed.");
            } else if parse_error.contains("`pid_file`") {
                message.push_str("The PID file is no longer supported. Remove pid_file from [watch]. It never stopped a second kei from running; kei's lock on each account's session does that. To find kei's process, ask the program that runs it, such as systemd, launchd, Task Scheduler or Docker. Configuration was not changed.");
            } else if parse_error.contains("`legacy_preservation_allow_hardlinks`") {
                message.push_str("Legacy preservation checks are no longer part of sync. Remove legacy_preservation_allow_hardlinks from [download]. Configuration was not changed.");
            } else if parse_error.contains("`import`") {
                message.push_str("Strict import is no longer supported. Remove the [import] section. import-existing adopts files only at their planned paths with the expected size. Configuration was not changed.");
            } else if parse_error.contains("`recent`") || parse_error.contains("`recent_scope`") {
                message.push_str("Sync count selection is no longer supported. Remove recent and recent_scope from [filters]. To bound sync, set a fixed YYYY-MM-DD in [filters].skip_created_before or skip_created_after. Configuration was not changed.");
            } else {
                message.push_str(&crate::upgrade_hints::toml_unknown_field_hint());
                return anyhow::anyhow!(message);
            }
            // Parsing stops at the first unknown key, so a config with
            // several removed settings reports them one per run.
            message.push_str(" If kei then reports another removed setting, remove that one too.");
        }
        anyhow::anyhow!(message)
    })?;
    check_config_version(&config, path)?;
    Ok(config)
}

/// Refuse a file that is not `config_version = 2`, the only version this kei
/// reads. A file from before v0.30 has no version and is refused with what
/// to change, including, when it has the older `[metadata]` switches, the
/// `embed` and `sidecar` lines that write the same output.
fn check_config_version(config: &TomlConfig, path: &Path) -> anyhow::Result<()> {
    match config.config_version {
        Some(2) => Ok(()),
        Some(version) => anyhow::bail!(
            "config_version = {version} in {} is not supported by this kei; use 2. Configuration was not changed.",
            path.display()
        ),
        None => {
            let mut message = format!(
                "Configuration migration required: selected components now include all available full-resolution originals, current edits and RAW/JPEG renditions. Review [filters].exclude (photos, videos, live-photo-stills, live-photo-videos), remove retired rendition restrictions, then set config_version = 2 at the top of {}.",
                path.display()
            );
            if let Some(metadata) = config.metadata.as_ref().filter(|m| m.has_switches()) {
                message.push_str(&switch_replacement(metadata));
            }
            message.push_str(" Configuration was not changed.");
            anyhow::bail!(message)
        }
    }
}

/// What to put in place of the older `[metadata]` switches.
pub(crate) fn switch_replacement(metadata: &TomlMetadata) -> String {
    format!(
        " Replace the [metadata] switches set_exif_*, embed_xmp, xmp_sidecar, include_albums and include_people with these lines, which write the same output:\n\n{}\n\nRemove \"location\" from sidecar if sidecars should not carry GPS.",
        super::MetadataConfig::from_switches(metadata.switches()).as_toml_lines()
    )
}

#[cfg(test)]
mod tests {
    use super::{TomlConfig, load_toml_config};
    use crate::config::runtime::MediaExclusion;
    use crate::types::{Domain, FileMatchPolicy, LivePhotoMovFilenamePolicy, LogLevel};
    use std::collections::BTreeSet;
    use std::path::Path;

    fn documented_config_options() -> BTreeSet<&'static str> {
        [
            "config_version",
            "data_dir",
            "log_level",
            "auth.username",
            "auth.password_file",
            "auth.password_command",
            "auth.domain",
            "download.directory",
            "download.folder_structure",
            "download.folder_structure_albums",
            "download.folder_structure_smart_folders",
            "download.threads",
            "download.bandwidth_limit",
            "filters.libraries",
            "filters.albums",
            "filters.smart_folders",
            "filters.unfiled",
            "filters.exclude",
            "filters.skip_created_before",
            "filters.skip_created_after",
            "photos.live_photo_mov_filename_policy",
            "photos.file_match_policy",
            "photos.keep_unicode_in_filenames",
            "metadata.embed",
            "metadata.sidecar",
            "watch.interval",
            "watch.notify_systemd",
            "notifications.script",
            "report.json",
            "server.bind",
            "server.port",
            "ui.friendly",
            "ui.progress_bar",
        ]
        .into_iter()
        .collect()
    }
    fn example_config_option_markers(raw: &str) -> BTreeSet<&str> {
        raw.lines()
            .filter_map(|line| line.trim().strip_prefix("# Option: "))
            .map(str::trim)
            .collect()
    }
    #[test]
    fn example_config_toml_parses() {
        let raw = include_str!("../../example.config.toml");
        let config: TomlConfig = toml::from_str(raw).unwrap();

        for (section, present) in [
            ("auth", config.auth.is_some()),
            ("download", config.download.is_some()),
            ("filters", config.filters.is_some()),
            ("photos", config.photos.is_some()),
            ("metadata", config.metadata.is_some()),
            ("watch", config.watch.is_some()),
            ("notifications", config.notifications.is_some()),
            ("report", config.report.is_some()),
            ("server", config.server.is_some()),
            ("ui", config.ui.is_some()),
        ] {
            assert!(present, "example config should include [{section}]");
        }
    }
    #[test]
    fn example_config_documents_supported_options() {
        let raw = include_str!("../../example.config.toml");
        let documented = example_config_option_markers(raw);
        let expected = documented_config_options();
        assert_eq!(
            documented, expected,
            "example.config.toml # Option markers must stay in sync with supported TOML options"
        );
        assert!(
            !documented.contains("auth.password"),
            "plaintext [auth].password must not be listed as a supported option"
        );
        assert!(
            raw.contains("Plaintext [auth].password is not a supported config option"),
            "example config must keep the plaintext password migration note"
        );
    }
    #[test]
    fn test_toml_parse_empty() {
        let config: TomlConfig = toml::from_str("").unwrap();
        assert!(config.auth.is_none());
        assert!(config.download.is_none());
        assert!(config.filters.is_none());
        assert!(config.photos.is_none());
        assert!(config.watch.is_none());
        assert!(config.log_level.is_none());
    }
    #[test]
    fn test_toml_parse_minimal() {
        let toml_str = r#"
            [auth]
            username = "test@example.com"
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(
            config.auth.as_ref().unwrap().username.as_deref(),
            Some("test@example.com")
        );
    }
    #[test]
    fn test_toml_parse_full() {
        let toml_str = r#"
            log_level = "debug"

            [auth]
            username = "user@example.com"
            domain = "com"

            [download]
            directory = "/photos"
            folder_structure = "%Y/%m/%d"
            threads = 10

            [filters]
            libraries = ["PrimarySync"]
            albums = ["Favorites"]
            exclude = []
            skip_created_before = "2024-01-01"
            skip_created_after = "2025-01-01"

            [photos]
            live_photo_mov_filename_policy = "suffix"
            file_match_policy = "name-size-dedup-with-suffix"
            keep_unicode_in_filenames = false

            [watch]
            interval = 3600
            notify_systemd = false
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.log_level, Some(LogLevel::Debug));
        let auth = config.auth.unwrap();
        assert_eq!(auth.username.as_deref(), Some("user@example.com"));
        assert_eq!(auth.domain, Some(Domain::Com));
        let dl = config.download.unwrap();
        assert_eq!(dl.threads, Some(10));

        let filters = config.filters.unwrap();
        assert_eq!(filters.albums, Some(vec!["Favorites".to_string()]));
        let photos = config.photos.unwrap();
        assert_eq!(
            photos.file_match_policy,
            Some(FileMatchPolicy::NameSizeDedupWithSuffix)
        );
        let watch = config.watch.unwrap();
        assert_eq!(watch.interval, Some(3600));
    }
    #[test]
    fn test_toml_reject_unknown_fields() {
        let toml_str = r#"
            [auth]
            username = "test@example.com"
            bogus_field = true
        "#;
        assert!(toml::from_str::<TomlConfig>(toml_str).is_err());
    }
    #[test]
    fn test_toml_parse_enum_values() {
        let toml_str = r#"
            [photos]
            file_match_policy = "name-id7"
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        let photos = config.photos.unwrap();
        assert_eq!(photos.file_match_policy, Some(FileMatchPolicy::NameId7));
    }
    #[test]
    fn test_load_toml_config_missing_file_not_required() {
        let result = load_toml_config(Path::new("/nonexistent/path/config.toml"), false).unwrap();
        assert!(result.is_none());
    }
    #[test]
    fn test_load_toml_config_missing_file_required() {
        let result = load_toml_config(Path::new("/nonexistent/path/config.toml"), true);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("Could not read config file"),
            "Error should mention config file: {err}"
        );
    }
    #[test]
    fn test_toml_reject_all_retired_resolution_variants() {
        for input in ["original", "medium", "thumb", "none"] {
            let toml_str = format!("[photos]\nresolution = \"{input}\"\nedited = true");
            assert!(toml::from_str::<TomlConfig>(&toml_str).is_err());
        }
    }
    #[test]
    fn test_toml_reject_all_retired_live_resolution_variants() {
        for input in ["original", "medium", "thumb"] {
            let toml_str = format!("[photos]\nlive_resolution = \"{input}\"");
            assert!(toml::from_str::<TomlConfig>(&toml_str).is_err());
        }
    }
    #[test]
    fn test_toml_parse_all_domain_variants() {
        for (input, expected) in [("com", Domain::Com), ("cn", Domain::Cn)] {
            let toml_str = format!("[auth]\ndomain = \"{input}\"");
            let config: TomlConfig = toml::from_str(&toml_str).unwrap();
            assert_eq!(
                config.auth.unwrap().domain,
                Some(expected),
                "domain variant: {input}"
            );
        }
    }
    #[test]
    fn test_toml_parse_all_log_level_variants() {
        for (input, expected) in [
            ("debug", LogLevel::Debug),
            ("info", LogLevel::Info),
            ("warn", LogLevel::Warn),
            ("error", LogLevel::Error),
        ] {
            let toml_str = format!("log_level = \"{input}\"");
            let config: TomlConfig = toml::from_str(&toml_str).unwrap();
            assert_eq!(
                config.log_level,
                Some(expected),
                "log_level variant: {input}"
            );
        }
    }
    #[test]
    fn test_toml_parse_all_mov_filename_policy_variants() {
        for (input, expected) in [
            ("suffix", LivePhotoMovFilenamePolicy::Suffix),
            ("original", LivePhotoMovFilenamePolicy::Original),
        ] {
            let toml_str = format!("[photos]\nlive_photo_mov_filename_policy = \"{input}\"");
            let config: TomlConfig = toml::from_str(&toml_str).unwrap();
            assert_eq!(
                config.photos.unwrap().live_photo_mov_filename_policy,
                Some(expected),
                "mov policy variant: {input}"
            );
        }
    }
    #[test]
    fn test_toml_reject_all_retired_raw_policy_variants() {
        for input in ["as-is", "prefer-raw", "prefer-jpeg"] {
            let toml_str = format!("[photos]\nraw_policy = \"{input}\"");
            assert!(toml::from_str::<TomlConfig>(&toml_str).is_err());
        }
    }
    #[test]
    fn test_toml_parse_all_file_match_policy_variants() {
        for (input, expected) in [
            (
                "name-size-dedup-with-suffix",
                FileMatchPolicy::NameSizeDedupWithSuffix,
            ),
            ("name-id7", FileMatchPolicy::NameId7),
        ] {
            let toml_str = format!("[photos]\nfile_match_policy = \"{input}\"");
            let config: TomlConfig = toml::from_str(&toml_str).unwrap();
            assert_eq!(
                config.photos.unwrap().file_match_policy,
                Some(expected),
                "file_match_policy variant: {input}"
            );
        }
    }
    #[test]
    fn test_toml_reject_invalid_enum_value() {
        let toml_str = r#"
            [photos]
            resolution = "huge"
        "#;
        assert!(toml::from_str::<TomlConfig>(toml_str).is_err());
    }
    #[test]
    fn test_toml_reject_wrong_type() {
        let toml_str = r#"
            [download]
            threads = "not_a_number"
        "#;
        assert!(toml::from_str::<TomlConfig>(toml_str).is_err());
    }
    #[test]
    fn test_toml_reject_negative_number() {
        let toml_str = r#"
            [download]
            threads = -1
        "#;
        assert!(toml::from_str::<TomlConfig>(toml_str).is_err());
    }
    #[test]
    fn test_toml_reject_unknown_fields_in_each_section() {
        for (section, field) in [
            ("[download]\nbogus = 1", "download"),
            ("[filters]\nbogus = true", "filters"),
            ("[photos]\nbogus = true", "photos"),
            ("[watch]\nbogus = 1", "watch"),
            ("[notifications]\nbogus = true", "notifications"),
            ("bogus = true", "top-level"),
        ] {
            assert!(
                toml::from_str::<TomlConfig>(section).is_err(),
                "should reject unknown field in {field}"
            );
        }
    }
    #[test]
    fn test_toml_empty_sections_accepted() {
        let toml_str = r#"
            [auth]
            [download]
            [filters]
            [photos]
            [watch]
            [notifications]
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        assert!(config.auth.unwrap().username.is_none());
        assert!(config.download.unwrap().threads.is_none());
        assert!(config.filters.unwrap().libraries.is_none());
        assert!(config.photos.unwrap().file_match_policy.is_none());
        assert!(config.watch.unwrap().interval.is_none());
        assert!(config.notifications.unwrap().script.is_none());
    }
    #[test]
    fn test_toml_download_all_fields() {
        let toml_str = r#"
            [download]
            directory = "/photos"
            folder_structure = "%Y-%m"
            threads = 4

            [metadata]
            embed = ["capture-date"]

            [ui]
            progress_bar = false
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        let dl = config.download.unwrap();
        assert_eq!(dl.directory.as_deref(), Some("/photos"));
        assert_eq!(dl.folder_structure.as_deref(), Some("%Y-%m"));
        assert_eq!(dl.threads, Some(4));
        assert_eq!(
            config.metadata.unwrap().embed,
            Some(vec![crate::config::MetadataField::CaptureDate])
        );
        assert_eq!(config.ui.unwrap().progress_bar, Some(false));
    }
    #[test]
    fn test_toml_filters_all_fields() {
        let toml_str = r#"
            [filters]
            libraries = ["SharedSync-ABC"]
            albums = ["A", "B"]
            exclude = ["videos", "live-photo-videos"]
            skip_created_before = "2024-01-01"
            skip_created_after = "2025-12-31"
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        let f = config.filters.unwrap();
        assert_eq!(
            f.libraries.as_deref(),
            Some(&["SharedSync-ABC".to_string()][..])
        );
        assert_eq!(f.albums, Some(vec!["A".to_string(), "B".to_string()]));
        assert_eq!(
            f.exclude.as_deref(),
            Some(&[MediaExclusion::Videos, MediaExclusion::LivePhotoVideos][..])
        );

        assert_eq!(f.skip_created_before.as_deref(), Some("2024-01-01"));
        assert_eq!(f.skip_created_after.as_deref(), Some("2025-12-31"));
    }
    #[test]
    fn test_toml_photos_all_fields() {
        let toml_str = r#"
            [photos]
            live_photo_mov_filename_policy = "original"
            file_match_policy = "name-id7"
            keep_unicode_in_filenames = true
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        let p = config.photos.unwrap();
        assert_eq!(
            p.live_photo_mov_filename_policy,
            Some(LivePhotoMovFilenamePolicy::Original)
        );
        assert_eq!(p.file_match_policy, Some(FileMatchPolicy::NameId7));
        assert_eq!(p.keep_unicode_in_filenames, Some(true));
    }
    #[test]
    fn test_toml_watch_all_fields() {
        let toml_str = r#"
            [watch]
            interval = 1800
            notify_systemd = true
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        let w = config.watch.unwrap();
        assert_eq!(w.interval, Some(1800));
        assert_eq!(w.notify_systemd, Some(true));
    }
    #[test]
    fn test_toml_server_port_parsed() {
        let toml_str = r#"
            [server]
            port = 9090
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.server.unwrap().port, Some(9090));
    }
    #[test]
    fn test_toml_server_unknown_field_rejected() {
        let toml_str = r#"
            [server]
            port = 9090
            unknown_field = true
        "#;
        let result: Result<TomlConfig, _> = toml::from_str(toml_str);
        assert!(
            result.is_err(),
            "unknown fields in [server] should be rejected"
        );
    }
    #[test]
    fn test_toml_metrics_section_is_removed() {
        let toml_str = r#"
            [metrics]
            port = 9090
            unknown_field = true
        "#;
        let result: Result<TomlConfig, _> = toml::from_str(toml_str);
        assert!(result.is_err(), "[metrics] should be rejected");
    }
    #[test]
    fn test_load_toml_config_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.toml");
        std::fs::write(
            &path,
            r#"
            config_version = 2
            [auth]
            username = "disk@example.com"
            "#,
        )
        .unwrap();
        let result = load_toml_config(&path, false).unwrap();
        assert!(result.is_some());
        assert_eq!(
            result.unwrap().auth.unwrap().username.as_deref(),
            Some("disk@example.com")
        );
    }
    #[test]
    fn test_load_toml_config_valid_file_required() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test-required.toml");
        std::fs::write(&path, "config_version = 2\nlog_level = \"warn\"").unwrap();
        let result = load_toml_config(&path, true).unwrap();
        assert!(result.is_some());
        assert_eq!(result.unwrap().log_level, Some(LogLevel::Warn));
    }
    #[test]
    fn test_load_toml_config_invalid_toml_syntax() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad-syntax.toml");
        std::fs::write(&path, "this is not valid toml [[[").unwrap();
        let result = load_toml_config(&path, false);
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(err.contains("Failed to parse config file"), "got: {err}");
    }
    #[test]
    fn existing_configs_require_explicit_rendition_migration_without_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.toml");
        for text in [
            "",
            "[photos]",
            "[download]\ndirectory='/photos'",
            "[photos]\nedited=false\nalternative=false",
        ] {
            std::fs::write(&path, text).unwrap();
            let error = load_toml_config(&path, false).unwrap_err().to_string();
            assert!(error.contains("config_version = 2"), "{error}");
            assert!(error.contains("full-resolution"), "{error}");
            assert!(!error.contains("[metadata] switches"), "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        // Any other version, including the 1 that v0.30 betas used, is
        // named as unsupported, not treated as a migration.
        for version in [0, 1, 3] {
            let text = format!("config_version={version}");
            std::fs::write(&path, &text).unwrap();
            let error = load_toml_config(&path, false).unwrap_err().to_string();
            assert!(
                error.contains(&format!("config_version = {version}")) && error.contains("use 2"),
                "{error}"
            );
            assert!(!error.contains("full-resolution"), "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::write(
            &path,
            "config_version=2\n[filters]\nexclude=['live-photo-videos']",
        )
        .unwrap();
        let config = load_toml_config(&path, true).unwrap().unwrap();
        assert_eq!(
            config.filters.unwrap().exclude,
            Some(vec![MediaExclusion::LivePhotoVideos])
        );
    }
    #[test]
    fn unversioned_config_with_metadata_switches_names_the_replacement_lists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text = "[metadata]\nset_exif_datetime = true\nset_exif_rating = true\n";
        std::fs::write(&path, text).unwrap();
        let error = load_toml_config(&path, false).unwrap_err().to_string();
        assert!(error.contains("config_version = 2"), "{error}");
        assert!(
            error.contains("embed = [\"capture-date\", \"rating\"]\nsidecar = []"),
            "{error}"
        );
        assert!(error.ends_with("Configuration was not changed."), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
    #[test]
    fn removed_settings_fail_with_guidance_without_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("removed.toml");
        for (text, key, guidance) in [
            (
                "config_version = 2\n[watch]\nreconcile_every_n_cycles = 24\n",
                "reconcile_every_n_cycles",
                "Run kei reconcile on your own schedule",
            ),
            (
                "config_version = 2\n[watch]\nreconcile_every_n_cycles = 0\n",
                "reconcile_every_n_cycles",
                "Remove reconcile_every_n_cycles from [watch]",
            ),
            (
                "config_version = 2\n[watch]\npid_file = \"/run/kei.pid\"\n",
                "pid_file",
                "Remove pid_file from [watch]",
            ),
            (
                "config_version = 2\n[watch]\ninterval = 3600\npid_file = \"\"\n",
                "pid_file",
                "Remove pid_file from [watch]",
            ),
            (
                "config_version = 2\n[download]\nlegacy_preservation_allow_hardlinks = false\n",
                "legacy_preservation_allow_hardlinks",
                "Remove legacy_preservation_allow_hardlinks from [download]",
            ),
            (
                "config_version = 2\n[import]\nstrict = false\n",
                "import",
                "Remove the [import] section",
            ),
            (
                "config_version = 2\n[import]\n",
                "import",
                "Remove the [import] section",
            ),
            (
                "config_version = 2\n[download.retry]\nper_transfer = 3\n",
                "retry",
                "Remove the [download.retry] section",
            ),
            (
                "config_version = 2\n[download.retry]\nper_asset = 5\n",
                "retry",
                "Remove the [download.retry] section",
            ),
            (
                "config_version = 2\n[download]\ntemp_suffix = \".kei-tmp\"\n",
                "temp_suffix",
                "exclude *.kei-tmp",
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            let error = load_toml_config(&path, false).unwrap_err().to_string();
            assert!(error.contains(&format!("unknown field `{key}`")), "{error}");
            assert!(error.contains(guidance), "{error}");
            assert!(error.contains("Configuration was not changed."), "{error}");
            assert!(
                error.contains("If kei then reports another removed setting"),
                "{error}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }
    #[test]
    fn pid_file_setting_refuses_naming_the_line_without_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text =
            "config_version = 2\n[watch]\nnotify_systemd = true\npid_file = \"/run/kei.pid\"\n";
        std::fs::write(&path, text).unwrap();
        let error = load_toml_config(&path, false).unwrap_err().to_string();
        assert!(error.contains("line 4"), "{error}");
        assert!(error.contains("pid_file = \"/run/kei.pid\""), "{error}");
        assert!(
            error.contains("The PID file is no longer supported"),
            "{error}"
        );
        assert!(error.contains("Configuration was not changed."), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
    #[test]
    fn old_photo_toml_names_are_rejected() {
        for (key, value) in [
            ("size", "\"original\""),
            ("live_photo_size", "\"original\""),
            ("align_raw", "\"as-is\""),
            ("force_size", "true"),
        ] {
            let toml = format!("[photos]\n{key} = {value}\n");
            let err = toml::from_str::<TomlConfig>(&toml)
                .expect_err(&format!("old photos.{key} key should hard-error"));
            assert!(
                err.message().contains(&format!("unknown field `{key}`")),
                "unexpected error for {key}: {err}"
            );
        }
    }
    #[test]
    fn retry_and_temp_suffix_settings_are_rejected() {
        for toml in [
            "[download.retry]\nper_transfer = 3\n",
            "[download.retry]\nmax_retries = 3\n",
            "[download.retry]\n",
        ] {
            let err = toml::from_str::<TomlConfig>(toml).expect_err(toml);
            assert!(
                err.message().contains("unknown field `retry`"),
                "unexpected error for {toml}: {err}"
            );
        }
        let err = toml::from_str::<TomlConfig>("[download]\ntemp_suffix = \".part\"\n")
            .expect_err("temp_suffix is removed");
        assert!(
            err.message().contains("unknown field `temp_suffix`"),
            "{err}"
        );
    }
    #[test]
    fn old_download_metadata_and_progress_names_are_rejected() {
        for key in [
            "set_exif_datetime",
            "set_exif_rating",
            "set_exif_gps",
            "set_exif_description",
            "embed_xmp",
            "xmp_sidecar",
            "no_progress_bar",
        ] {
            let toml = format!("[download]\n{key} = true\n");
            let err = toml::from_str::<TomlConfig>(&toml)
                .expect_err(&format!("old download.{key} key should hard-error"));
            assert!(
                err.message().contains(&format!("unknown field `{key}`")),
                "unexpected error for {key}: {err}"
            );
        }
    }
    #[test]
    fn test_toml_notifications_section() {
        let toml_str = r#"
            [notifications]
            script = "/path/to/hook.sh"
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(
            config.notifications.unwrap().script.as_deref(),
            Some("/path/to/hook.sh")
        );
    }
    #[test]
    fn test_toml_ui_parses_friendly_key() {
        let parsed: TomlConfig = toml::from_str("[ui]\nfriendly = false\n").unwrap();
        assert_eq!(parsed.ui.unwrap().friendly, Some(false));

        let parsed: TomlConfig = toml::from_str("[ui]\nfriendly = true\n").unwrap();
        assert_eq!(parsed.ui.unwrap().friendly, Some(true));

        let parsed: TomlConfig = toml::from_str("[ui]\nprogress_bar = false\n").unwrap();
        assert_eq!(parsed.ui.unwrap().progress_bar, Some(false));

        let empty: TomlConfig = toml::from_str("").unwrap();
        assert!(empty.ui.is_none());
    }
    #[test]
    fn test_toml_ui_rejects_unknown_keys() {
        // `deny_unknown_fields` is the standard guard against typos like
        // `friendlly`. Lock the behaviour in so a future refactor can't
        // silently drop it.
        let err = toml::from_str::<TomlConfig>("[ui]\nfriend = true\n")
            .expect_err("unknown key in [ui] must error");
        assert!(
            err.to_string().contains("unknown field"),
            "error must mention unknown field, got: {err}"
        );
    }
    #[test]
    fn removed_filter_aliases_are_rejected() {
        for (field, toml_str) in [
            ("album", "[filters]\nalbum = \"Vacation\"\n"),
            (
                "exclude_albums",
                "[filters]\nexclude_albums = [\"Hidden\", \"Trash\"]\n",
            ),
            ("library", "[filters]\nlibrary = \"SharedSync-ABC\"\n"),
        ] {
            let err = toml::from_str::<TomlConfig>(toml_str).unwrap_err();
            assert!(
                err.to_string()
                    .contains(&format!("unknown field `{field}`")),
                "unexpected error for {field}: {err}"
            );
        }
    }
}
