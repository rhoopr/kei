//! One projection of a run's settings, shared by support history and export.
//!
//! Per-cycle records project the resolved `Config`, so they include
//! command-line overrides. Startup records and the export's current view
//! project the config file through the same resolvers without building a
//! `Config`: the export runs before startup configuration construction.
//! Album, folder and library names, paths and templates are counted or
//! reduced to flags, never copied: every field is a number, a flag or one of
//! a fixed set of words. Do not add a field that can hold a user's text.
use serde::Serialize;
use serde_json::{Map, Value};

use crate::config::{MediaKind, TomlConfig};
use crate::selection::{AlbumSelector, LibrarySelector, SmartFolderSelector};
use crate::types::{EditedNaming, FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};

#[derive(Debug, Default, Serialize)]
pub(super) struct Shape {
    threads: Option<u16>,
    watch_interval_secs: Option<u64>,
    date_filter_present: bool,
    report_configured: bool,
    notification_configured: bool,
    xmp_feature: bool,
    #[serde(flatten)]
    selection: Option<Selection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    media: Option<Vec<MediaKind>>,
    #[serde(flatten)]
    naming: Option<Naming>,
    #[serde(flatten)]
    metadata: Option<Metadata>,
    /// Only the file view knows where settings came from.
    #[serde(flatten)]
    source: Option<Source>,
}

#[derive(Debug, Serialize)]
struct Selection {
    album_mode: &'static str,
    album_selectors: usize,
    album_exclusions: usize,
    smart_folder_mode: &'static str,
    smart_folder_selectors: usize,
    smart_folder_exclusions: usize,
    sensitive_folders: bool,
    library_selectors: usize,
    library_exclusions: usize,
    primary_library: bool,
    shared_libraries: bool,
    unfiled: bool,
}

#[derive(Debug, Serialize)]
struct Naming {
    live_photo_mode: LivePhotoMode,
    live_photo_mov_filename_policy: LivePhotoMovFilenamePolicy,
    edited_naming: EditedNaming,
    file_match_policy: FileMatchPolicy,
    keep_unicode_in_filenames: bool,
}

#[derive(Debug, Serialize)]
struct Metadata {
    metadata_embed_fields: u16,
    metadata_sidecar_fields: u16,
}

#[derive(Debug, Serialize)]
struct Source {
    config_explicit: bool,
    config_version: Option<u32>,
    data_dir_from_environment: bool,
    username_from_environment: bool,
    data_dir_configured: bool,
    password_command_configured: bool,
    password_file_configured: bool,
    server_configured: bool,
    folder_template_custom: bool,
    album_template_custom: bool,
    smart_template_custom: bool,
}

impl Selection {
    fn new(
        albums: &AlbumSelector,
        smart_folders: &SmartFolderSelector,
        libraries: &LibrarySelector,
        unfiled: bool,
    ) -> Self {
        let (album_mode, album_selectors, album_exclusions) = match albums {
            AlbumSelector::None => ("none", 0, 0),
            AlbumSelector::All { excluded } => ("all", 0, excluded.len()),
            AlbumSelector::Named { included, excluded } => {
                ("named", included.len(), excluded.len())
            }
        };
        let (smart_folder_mode, smart_folder_selectors, smart_folder_exclusions, sensitive_folders) =
            match smart_folders {
                SmartFolderSelector::None => ("none", 0, 0, false),
                SmartFolderSelector::All {
                    excluded,
                    include_sensitive,
                } => ("all", 0, excluded.len(), *include_sensitive),
                SmartFolderSelector::Named { included, excluded } => {
                    ("named", included.len(), excluded.len(), false)
                }
            };
        Self {
            album_mode,
            album_selectors,
            album_exclusions,
            smart_folder_mode,
            smart_folder_selectors,
            smart_folder_exclusions,
            sensitive_folders,
            library_selectors: libraries.named.len(),
            library_exclusions: libraries.excluded.len(),
            primary_library: libraries.primary,
            shared_libraries: libraries.shared_all,
            unfiled,
        }
    }
}

impl Metadata {
    fn new(metadata: &crate::config::MetadataConfig) -> Self {
        Self {
            metadata_embed_fields: metadata.embed.bits(),
            metadata_sidecar_fields: metadata.sidecar.bits(),
        }
    }
}

impl Shape {
    /// The settings a cycle ran with, command-line overrides included.
    pub(super) fn from_config(config: &crate::config::Config) -> Self {
        let selection = &config.filters.selection;
        Self {
            threads: Some(config.download.threads_num),
            watch_interval_secs: config.watch.interval,
            date_filter_present: config.filters.skip_created_before.is_some()
                || config.filters.skip_created_after.is_some(),
            report_configured: config.report.json.is_some(),
            notification_configured: config.notifications.script.is_some(),
            xmp_feature: cfg!(feature = "xmp"),
            selection: Some(Selection::new(
                &selection.albums,
                &selection.smart_folders,
                &selection.libraries,
                selection.unfiled,
            )),
            media: Some(config.filters.media.to_kinds()),
            naming: Some(Naming {
                live_photo_mode: config.photos.live_photo_mode,
                live_photo_mov_filename_policy: config.photos.live_photo_mov_filename_policy,
                edited_naming: config.photos.edited_naming,
                file_match_policy: config.photos.file_match_policy,
                keep_unicode_in_filenames: config.photos.keep_unicode_in_filenames,
            }),
            metadata: Some(Metadata::new(&config.metadata)),
            source: None,
        }
    }

    /// The config file and bootstrap environment, resolved without command-line
    /// overrides. A section the resolvers refuse is left out.
    pub(super) fn from_file(toml: Option<&TomlConfig>, explicit: bool) -> Self {
        let filters = toml.and_then(|t| t.filters.as_ref());
        let download = toml.and_then(|t| t.download.as_ref());
        let auth = toml.and_then(|t| t.auth.as_ref());
        let selection = crate::config::resolve_selection(Vec::new(), filters)
            .ok()
            .map(|s| Selection::new(&s.albums, &s.smart_folders, &s.libraries, s.unfiled));
        let naming = crate::config::resolve_path_derivation_fields(toml)
            .ok()
            .map(|fields| Naming {
                live_photo_mode: fields.live_photo_mode,
                live_photo_mov_filename_policy: fields.live_photo_mov_filename_policy,
                edited_naming: fields.edited_naming,
                file_match_policy: fields.file_match_policy,
                keep_unicode_in_filenames: fields.keep_unicode_in_filenames,
            });
        Self {
            threads: Some(download.and_then(|d| d.threads).unwrap_or_else(|| {
                crate::config::default_threads(
                    download.is_some_and(|d| d.bandwidth_limit.is_some()),
                )
            })),
            watch_interval_secs: toml.and_then(|t| t.watch.as_ref()).and_then(|w| w.interval),
            date_filter_present: filters
                .is_some_and(|f| f.skip_created_before.is_some() || f.skip_created_after.is_some()),
            report_configured: toml
                .and_then(|t| t.report.as_ref())
                .is_some_and(|r| r.json.is_some()),
            notification_configured: toml
                .and_then(|t| t.notifications.as_ref())
                .is_some_and(|n| n.script.is_some()),
            xmp_feature: cfg!(feature = "xmp"),
            selection,
            media: crate::config::resolve_media_selection(filters)
                .ok()
                .map(crate::config::MediaSelection::to_kinds),
            naming,
            metadata: crate::config::resolve_metadata(toml.and_then(|t| t.metadata.as_ref()))
                .ok()
                .map(|metadata| Metadata::new(&metadata)),
            source: Some(Source {
                config_explicit: explicit,
                // The file's own version; without a file, the defaults are version 2.
                config_version: toml.map_or(Some(2), |t| t.config_version),
                data_dir_from_environment: std::env::var_os("KEI_DATA_DIR").is_some(),
                username_from_environment: std::env::var_os("ICLOUD_USERNAME").is_some(),
                data_dir_configured: toml.is_some_and(|t| t.data_dir.is_some()),
                password_command_configured: auth.is_some_and(|a| a.password_command.is_some()),
                password_file_configured: auth.is_some_and(|a| a.password_file.is_some()),
                server_configured: toml.is_some_and(|t| t.server.is_some()),
                folder_template_custom: download.is_some_and(|d| d.folder_structure.is_some()),
                album_template_custom: download
                    .is_some_and(|d| d.folder_structure_albums.is_some()),
                smart_template_custom: download
                    .is_some_and(|d| d.folder_structure_smart_folders.is_some()),
            }),
        }
    }

    pub(super) fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

/// The settings this release records. The file view has every one of them.
pub(super) fn recorded() -> Map<String, Value> {
    match Shape::from_file(None, false).to_value() {
        Value::Object(settings) => settings,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Shape, recorded};

    fn config(
        toml: &str,
    ) -> (
        crate::config::Config,
        crate::config::TomlConfig,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let globals = crate::config::GlobalArgs {
            config_source: Default::default(),
            username: Some("PRIVATE_USER".into()),
            domain: None,
            data_dir: Some(dir.path().to_string_lossy().into_owned()),
        };
        let input: crate::config::TomlConfig = toml::from_str(&format!(
            "config_version = 2\n{toml}\n[download]\ndirectory={:?}\nfolder_structure=\"PRIVATE/%Y\"",
            dir.path().to_string_lossy()
        ))
        .unwrap();
        let config = crate::config::Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            crate::cli::SyncArgs::default(),
            Some(&input),
        )
        .unwrap();
        (config, input, dir)
    }

    #[test]
    fn both_views_agree_on_every_setting_they_share() {
        // Builds without XMP reject any sidecar list, so only list one when
        // this build can write it.
        let sidecar = if cfg!(feature = "xmp") {
            "sidecar=[\"location\"]\n"
        } else {
            ""
        };
        for input in [
            String::new(),
            format!(
                "[filters]\nalbums=[\"PRIVATE_A\",\"PRIVATE_B\",\"!PRIVATE_C\"]\nsmart_folders=[\"all-with-sensitive\",\"!PRIVATE_D\"]\nlibraries=[\"primary\",\"shared\",\"!PRIVATE_E\"]\nunfiled=false\nexclude=[\"videos\",\"live-photo-videos\"]\nskip_created_before=\"2020-01-01\"\n[photos]\nfile_match_policy=\"name-id7\"\nlive_photo_mov_filename_policy=\"original\"\nedited_as_primary=true\nkeep_unicode_in_filenames=true\n[metadata]\nembed=[\"capture-date\",\"rating\"]\n{sidecar}[watch]\ninterval=3600"
            ),
        ] {
            let (config, toml, _dir) = config(&input);
            let run = Shape::from_config(&config).to_value();
            let file = Shape::from_file(Some(&toml), true).to_value();
            let (run, file) = (run.as_object().unwrap(), file.as_object().unwrap());
            for (key, value) in run {
                assert_eq!(file.get(key), Some(value), "{key} in {input:?}");
            }
            // Reading saved history keeps every setting either view records.
            assert_eq!(
                file.keys().collect::<Vec<_>>(),
                recorded().keys().collect::<Vec<_>>()
            );
            assert!(!format!("{run:?}{file:?}").contains("PRIVATE"));
        }
    }

    #[test]
    fn file_threads_follow_the_resolver_default() {
        let threads = |input: &str| {
            let toml: crate::config::TomlConfig = toml::from_str(input).unwrap();
            Shape::from_file(Some(&toml), true).to_value()["threads"].clone()
        };
        assert_eq!(threads(""), 10);
        assert_eq!(threads("[download]\nbandwidth_limit=\"1M\""), 1);
        assert_eq!(threads("[download]\nthreads=4\nbandwidth_limit=\"1M\""), 4);
        assert_eq!(Shape::from_file(None, false).to_value()["threads"], 10);
    }
}
