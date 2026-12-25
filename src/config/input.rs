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
        let parse_error = describe_parse_error(contents, &err);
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

/// The position, setting and reason of a TOML error, without the line it is on.
///
/// The library's own text quotes that line, which can hold a password even
/// when its key is wrong, such as `pass = "..."`.
fn describe_parse_error(contents: &str, err: &toml::de::Error) -> String {
    let refused = without_value(err.message());
    let reason = refused.as_deref().unwrap_or(err.message());
    // An error at the end of the file is on its last line.
    let end = contents.trim_end().len();
    let Some(before) = err
        .span()
        .and_then(|span| contents.get(..span.start.min(end)))
    else {
        return reason.to_owned();
    };
    let line = before.matches('\n').count() + 1;
    let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
    // A refused value comes right after its key. Other errors can stop inside
    // a value, so they name no key.
    let key = refused
        .is_some()
        .then(|| before.trim_end().strip_suffix('='))
        .flatten()
        .and_then(|text| {
            text.trim_end()
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .next()
        })
        .filter(|key| !key.is_empty());
    match key {
        Some(key) => format!("line {line}, column {column}: `{key}`: {reason}"),
        None => format!("line {line}, column {column}: {reason}"),
    }
}

/// The message about a refused value, without the value: `invalid type:
/// integer `123`, expected a string` keeps only the type, since `password =
/// 123` ends here. `None` for any other message.
fn without_value(message: &str) -> Option<String> {
    let (found, expected) = message.rsplit_once(", expected ")?;
    ["invalid type: ", "invalid value: ", "unknown variant "]
        .iter()
        .any(|kind| found.starts_with(kind))
        .then(|| {
            let kind = found.split(['`', '"']).next().unwrap_or_default();
            format!("{}, expected {expected}", kind.trim_end())
        })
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

    use std::collections::BTreeSet;
    use std::path::Path;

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
        let documented: BTreeSet<String> = example_config_option_markers(raw)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let expected = crate::config::persistence::annotated_keys();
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
    fn test_toml_reject_unknown_fields_in_each_section() {
        for section in [
            "",
            "[auth]",
            "[download]",
            "[filters]",
            "[photos]",
            "[metadata]",
            "[watch]",
            "[notifications]",
            "[server]",
            "[report]",
            "[ui]",
        ] {
            let error = toml::from_str::<TomlConfig>(&format!("{section}\nbogus = true"))
                .expect_err(section)
                .to_string();
            assert!(
                error.contains("unknown field `bogus`"),
                "{section}: {error}"
            );
        }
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
            (
                "config_version = 2\n[photos]\nedited_naming = \"primary\"\n",
                "edited_naming",
                "Set edited_as_primary = true",
            ),
            (
                "config_version = 2\n[filters]\nfilename_exclude = [\"*.AAE\"]\n",
                "filename_exclude",
                "Filename-based selection is no longer supported",
            ),
            (
                "config_version = 2\n[photos]\nresolution = \"original\"\n",
                "resolution",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[photos]\nlive_resolution = \"medium\"\n",
                "live_resolution",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[photos]\nraw_policy = \"prefer-raw\"\n",
                "raw_policy",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[photos]\nlive_photo_mode = \"skip\"\n",
                "live_photo_mode",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[photos]\nedited = false\n",
                "edited",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[photos]\nalternative = false\n",
                "alternative",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[photos]\nforce_resolution = true\n",
                "force_resolution",
                "Rendition restrictions are retired",
            ),
            (
                "config_version = 2\n[filters]\nmedia = [\"photos\"]\n",
                "media",
                "Rendition restrictions are retired",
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
        assert!(error.contains("unknown field `pid_file`"), "{error}");
        assert!(
            error.contains("The PID file is no longer supported"),
            "{error}"
        );
        assert!(error.contains("Configuration was not changed."), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
}
