//! Configuration precedence and runtime policy assembly.

use super::defaults::{
    DEFAULT_FOLDER_STRUCTURE, DEFAULT_FOLDER_STRUCTURE_ALBUMS,
    DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS, DEFAULT_HTTP_BIND, DEFAULT_HTTP_PORT,
};
pub(crate) use super::defaults::{default_threads, unfiled_default};
use super::input::{TomlConfig, TomlFilters};
use super::metadata::{MetadataField, MetadataFields};
use super::paths::{
    GlobalArgs, PasswordSources, expand_tilde, resolve_data_dir, resolve_password_sources,
    validate_download_dir,
};
use super::runtime::{
    AuthConfig, Config, DownloadSettings, FilterConfig, MediaExclusion, MediaSelection,
    MetadataConfig, NotificationConfig, PhotoConfig, ReportConfig, RuntimeConfig, ServerConfig,
    UiConfig, WatchConfig, parse_created_date_filter,
};
use super::templates::{TemplateKind, validate_template_tokens};
use crate::password::SecretString;
use crate::types::{Domain, FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};
use std::collections::BTreeSet;
use std::path::PathBuf;

// ── Application Config ──────────────────────────────────────────────

/// Resolve library selection from the command line, TOML, or the default
/// (`primary`). `import --library` and TOML `[filters].libraries` share the
/// selector grammar
/// (`primary` / `shared` / `all` / `none` / `!name` / raw zone names);
///
/// Returns the parsed [`crate::selection::LibrarySelector`]; the matching
/// against live CloudKit zones happens in
/// `sync_loop::resolve_libraries`. Errors name `--library` when command-line
/// values were given and `[filters].libraries` otherwise.
pub(crate) fn resolve_library_selector(
    cli_libraries: Vec<String>,
    toml_filters: Option<&TomlFilters>,
) -> anyhow::Result<crate::selection::LibrarySelector> {
    let source = crate::selection::SelectorSource::for_libraries(&cli_libraries);
    let toml_libraries = toml_filters.and_then(|f| f.libraries.clone());
    let raw = resolve_vec(cli_libraries, toml_libraries);
    crate::selection::parse_library_selector(&raw, source)
}

/// Resolve which libraries, albums and smart folders to sync, and whether
/// to sync photos in no album, from `[filters]`. Sync, `import-existing` and
/// the support report all use this, so they read the config file the same
/// way. `cli_libraries` is `import-existing --library`; empty means none.
pub(crate) fn resolve_selection(
    cli_libraries: Vec<String>,
    toml_filters: Option<&TomlFilters>,
) -> anyhow::Result<crate::selection::Selection> {
    let libraries = resolve_library_selector(cli_libraries, toml_filters)?;
    let albums = toml_filters
        .and_then(|f| f.albums.as_deref())
        .unwrap_or_default();
    let smart_folders = toml_filters
        .and_then(|f| f.smart_folders.as_deref())
        .unwrap_or_default();
    Ok(crate::selection::Selection {
        albums: crate::selection::parse_album_selector(albums, true)?,
        smart_folders: crate::selection::parse_smart_folder_selector(smart_folders)?,
        libraries,
        unfiled: toml_filters
            .and_then(|f| f.unfiled)
            .unwrap_or_else(unfiled_default),
    })
}

pub(crate) fn resolve_media_selection(
    toml_filters: Option<&TomlFilters>,
) -> anyhow::Result<MediaSelection> {
    let selection = if let Some(kinds) = toml_filters.and_then(|f| f.exclude.as_ref()) {
        let mut seen = BTreeSet::new();
        let mut selection = MediaSelection::all();
        for kind in kinds {
            anyhow::ensure!(
                seen.insert(*kind),
                "[filters].exclude contains duplicate `{}`.",
                kind.as_str()
            );
            match kind {
                MediaExclusion::Photos => selection.photos = false,
                MediaExclusion::Videos => selection.videos = false,
                MediaExclusion::LivePhotoStills | MediaExclusion::LivePhotoVideos => {}
            }
        }
        selection.live_photos = MediaExclusion::live_mode(kinds) != LivePhotoMode::Skip;
        selection
    } else {
        MediaSelection::all()
    };

    anyhow::ensure!(
        selection.photos || selection.videos || selection.live_photos,
        "[filters].exclude excludes every media type. Remove at least one entry so kei has something to download."
    );

    Ok(selection)
}

/// Pick CLI value, then TOML value, then hardcoded default.
fn resolve<T>(cli: Option<T>, toml: Option<T>, default: T) -> T {
    cli.or(toml).unwrap_or(default)
}

/// Same as `resolve`, but takes references so callers don't clone both
/// sources before choosing the winner. Only the chosen value is cloned.
/// Prefer this for owned types (`String`, `Vec<_>`) where the `resolve`
/// version would double-allocate; for `Copy` types the two are equivalent.
fn resolve_ref<T: Clone>(cli: Option<&T>, toml: Option<&T>, default: T) -> T {
    cli.or(toml).cloned().unwrap_or(default)
}

/// For repeatable Vec flags where empty CLI input means "no override":
/// CLI value wins iff non-empty, else TOML, else empty. Mirrors how
/// `clap` represents an absent repeatable flag (`Vec::new()`).
fn resolve_vec(cli: Vec<String>, toml: Option<Vec<String>>) -> Vec<String> {
    if cli.is_empty() {
        toml.unwrap_or_default()
    } else {
        cli
    }
}

/// Resolved path-derivation fields used by both `Config::build` (sync) and
/// `build_import_path_config` (import-existing) so the two code paths
/// derive identical expected file paths for the same inputs.
#[derive(Debug)]
pub(crate) struct PathDerivationFields {
    pub folder_structure: String,
    pub folder_structure_albums: String,
    pub folder_structure_smart_folders: String,
    pub live_photo_mode: LivePhotoMode,
    pub live_photo_mov_filename_policy: LivePhotoMovFilenamePolicy,
    pub edited_naming: crate::types::EditedNaming,
    pub file_match_policy: FileMatchPolicy,
    pub keep_unicode_in_filenames: bool,
}

/// Resolve the TOML > default chain for every field that affects path
/// derivation, shared by sync and import, and check the folder templates.
pub(crate) fn resolve_path_derivation_fields(
    toml: Option<&TomlConfig>,
) -> anyhow::Result<PathDerivationFields> {
    let toml_dl = toml.and_then(|t| t.download.as_ref());
    let toml_photos = toml.and_then(|t| t.photos.as_ref());

    let folder_structure = toml_dl
        .and_then(|d| d.folder_structure.clone())
        .unwrap_or_else(|| DEFAULT_FOLDER_STRUCTURE.to_string());
    let folder_structure_albums = toml_dl
        .and_then(|d| d.folder_structure_albums.clone())
        .unwrap_or_else(|| DEFAULT_FOLDER_STRUCTURE_ALBUMS.to_string());
    let folder_structure_smart_folders = toml_dl
        .and_then(|d| d.folder_structure_smart_folders.clone())
        .unwrap_or_else(|| DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS.to_string());
    // The base template is for unfiled/library-only paths. Album-specific
    // paths must use `folder_structure_albums`.
    validate_template_tokens(&folder_structure, TemplateKind::Unfiled)?;
    validate_template_tokens(&folder_structure_albums, TemplateKind::Albums)?;
    validate_template_tokens(&folder_structure_smart_folders, TemplateKind::SmartFolders)?;
    let exclusions = toml
        .and_then(|t| t.filters.as_ref())
        .and_then(|f| f.exclude.as_deref())
        .unwrap_or_default();
    let live_photo_mode = MediaExclusion::live_mode(exclusions);
    let live_photo_mov_filename_policy = toml_photos
        .and_then(|p| p.live_photo_mov_filename_policy)
        .unwrap_or(LivePhotoMovFilenamePolicy::Suffix);
    let edited_naming = if toml_photos
        .and_then(|p| p.edited_as_primary)
        .unwrap_or(false)
    {
        crate::types::EditedNaming::Primary
    } else {
        crate::types::EditedNaming::Suffix
    };
    let file_match_policy = toml_photos
        .and_then(|p| p.file_match_policy)
        .unwrap_or(FileMatchPolicy::NameSizeDedupWithSuffix);
    let keep_unicode_in_filenames = toml_photos
        .and_then(|p| p.keep_unicode_in_filenames)
        .unwrap_or(false);

    Ok(PathDerivationFields {
        folder_structure,
        folder_structure_albums,
        folder_structure_smart_folders,
        live_photo_mode,
        live_photo_mov_filename_policy,
        edited_naming,
        file_match_policy,
        keep_unicode_in_filenames,
    })
}

/// The `[download].threads` values kei accepts.
pub(crate) const THREADS_RANGE: std::ops::RangeInclusive<u16> = 1..=64;

/// The `[watch].interval` values kei accepts, in seconds.
pub(crate) const WATCH_INTERVAL_RANGE: std::ops::RangeInclusive<u64> = 60..=86_400;

/// Resolve `[watch].notify_systemd` given the explicit TOML value and
/// whether `NOTIFY_SOCKET` is present in the environment.
///
/// An explicit setting takes precedence. When it is not set, auto-detect:
/// `NOTIFY_SOCKET` is the env var systemd's `Type=notify` units publish, so
/// its presence is a reliable signal that the sd_notify messages will have a
/// listener. No other launcher sets it, so false positives are effectively
/// zero.
///
/// Pure policy function so the truth table is testable without touching
/// process environment state.
pub(crate) fn resolve_notify_systemd(toml: Option<bool>, notify_socket_present: bool) -> bool {
    toml.unwrap_or(notify_socket_present)
}

/// The metadata outputs a config asks for, from `[metadata].embed` and
/// `[metadata].sidecar`. The older switches are refused with the lists that
/// replace them.
pub(crate) fn resolve_metadata(
    toml_metadata: Option<&super::input::TomlMetadata>,
) -> anyhow::Result<MetadataConfig> {
    if let Some(metadata) = toml_metadata.filter(|m| m.has_switches()) {
        anyhow::bail!(
            "The [metadata] switches are no longer supported.{} Configuration was not changed.",
            super::input::switch_replacement(metadata)
        );
    }
    let list = |list: Option<&Vec<MetadataField>>| {
        list.map_or_else(MetadataFields::empty, |fields| {
            MetadataFields::from_list(fields)
        })
    };
    let metadata = MetadataConfig {
        embed: list(toml_metadata.and_then(|m| m.embed.as_ref())),
        sidecar: list(toml_metadata.and_then(|m| m.sidecar.as_ref())),
    };
    metadata.validate()?;
    Ok(metadata)
}

/// The error for a command that needs an Apple ID when none is set.
pub(crate) const MISSING_APPLE_ID: &str = "No Apple ID is set. Set [auth].username in your config file or ICLOUD_USERNAME, then run kei again.";

/// Fail with [`MISSING_APPLE_ID`] when `username` is empty.
pub(crate) fn require_apple_id(username: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!username.is_empty(), MISSING_APPLE_ID);
    Ok(())
}

pub(crate) fn resolve_account(globals: &GlobalArgs, toml: Option<&TomlConfig>) -> (String, Domain) {
    let toml_auth = toml.and_then(|t| t.auth.as_ref());

    let username = resolve_ref(
        globals.username.as_ref(),
        toml_auth.and_then(|a| a.username.as_ref()),
        String::new(),
    );

    let domain = resolve(
        globals.domain,
        toml_auth.and_then(|a| a.domain),
        Domain::Com,
    );
    (username, domain)
}

/// Returns (username, password, domain, cookie directory).
pub(crate) fn resolve_auth(
    globals: &GlobalArgs,
    password_args: &crate::cli::PasswordArgs,
    toml: Option<&TomlConfig>,
) -> anyhow::Result<(String, Option<String>, Domain, PathBuf)> {
    let (username, domain) = resolve_account(globals, toml);
    let password = password_args.password.clone();
    let cookie_directory = resolve_data_dir(
        globals.data_dir.as_deref(),
        toml.and_then(|t| t.data_dir.as_deref()),
    )?;
    Ok((username, password, domain, cookie_directory))
}

impl Config {
    /// Build a Config from the command line and optional TOML config, with
    /// friendly output off. Runtime CLI flags override TOML where they remain
    /// public. Durable sync settings come from TOML and then hardcoded
    /// defaults.
    pub fn build(
        globals: &GlobalArgs,
        pw: &crate::cli::PasswordArgs,
        sync: crate::cli::SyncArgs,
        toml: Option<&TomlConfig>,
    ) -> anyhow::Result<Self> {
        let friendly_request = toml.and_then(|t| t.ui.as_ref()).and_then(|u| u.friendly);
        Self::build_inner(
            globals,
            pw,
            sync,
            toml,
            crate::personality::Mode::Off,
            friendly_request,
        )
    }

    /// Check a config file the way a sync would read it, with nothing from
    /// the command line or environment.
    pub(crate) fn check_file(toml: &TomlConfig) -> anyhow::Result<()> {
        let globals = GlobalArgs {
            config_source: super::ConfigSource::Unavailable,
            username: None,
            domain: None,
            data_dir: None,
        };
        Self::build_inner(
            &globals,
            &crate::cli::PasswordArgs::default(),
            crate::cli::SyncArgs::default(),
            Some(toml),
            crate::personality::Mode::Off,
            None,
        )
        .map(drop)
    }

    /// Create kei's data folder and register the download folder for
    /// confined writes. Building a config only checks them, so commands that
    /// just read the config, such as `config show` and `status`, change
    /// nothing on disk. Sync calls this before it writes anything.
    /// Blocking: call through the blocking pool from async code.
    pub(crate) fn prepare_folders(&self) -> anyhow::Result<()> {
        let cookie_directory = &self.auth.cookie_directory;
        std::fs::create_dir_all(cookie_directory).map_err(|e| {
            anyhow::anyhow!(
                "Could not create kei's data directory {} (data_dir or KEI_DATA_DIR): {e}",
                cookie_directory.display()
            )
        })?;
        if !self.download.directory.as_os_str().is_empty() {
            crate::fs_util::trust_download_folder(&self.download.directory);
        }
        Ok(())
    }

    /// Like [`Config::build`], with the personality mode resolved by the
    /// caller. Reads the filesystem but changes nothing.
    pub(crate) fn build_inner(
        globals: &GlobalArgs,
        pw: &crate::cli::PasswordArgs,
        sync: crate::cli::SyncArgs,
        toml: Option<&TomlConfig>,
        personality_mode: crate::personality::Mode,
        friendly_request: Option<bool>,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !sync.repair_truncated,
            "--repair-truncated is no longer supported because it cannot tell damage from your own edits. Run `{}`, confirm the file's fingerprint with --confirm-damage, then run `{}`.",
            crate::cli::command_for_config(
                "reconcile --inspect-path PATH",
                globals.config_source.recovery_path()
            ),
            crate::cli::command_for_config("sync", globals.config_source.recovery_path())
        );

        // The same password-source checks as every command that reads a
        // password.
        let PasswordSources {
            file: password_file,
            command: password_command,
        } = resolve_password_sources(globals, pw, toml)?;
        let (username, password_str, domain, cookie_directory) = resolve_auth(globals, pw, toml)?;
        let save_password = sync.save_password;

        // Reject explicitly provided empty username/password (CLI value_parser
        // catches the CLI case; this catches empty strings from TOML).
        if globals.username.is_some()
            || toml
                .and_then(|t| t.auth.as_ref()?.username.as_ref())
                .is_some()
        {
            anyhow::ensure!(
                !username.is_empty(),
                "The Apple ID cannot be empty. Set [auth].username in your config file or ICLOUD_USERNAME."
            );
        }
        if let Some(pw_str) = &password_str {
            anyhow::ensure!(!pw_str.is_empty(), "The iCloud password cannot be empty.");
        }

        // Convert plain password string to SecretString
        let password = password_str.map(SecretString::from);

        // Check the cookie directory early: a file where a folder is needed
        // fails here with a clear message rather than deep in auth setup.
        super::paths::check_data_dir(&cookie_directory)?;
        let toml_dl = toml.and_then(|t| t.download.as_ref());
        let toml_filters = toml.and_then(|t| t.filters.as_ref());
        let toml_metadata = toml.and_then(|t| t.metadata.as_ref());
        let toml_ui = toml.and_then(|t| t.ui.as_ref());
        let toml_watch = toml.and_then(|t| t.watch.as_ref());
        let toml_server = toml.and_then(|t| t.server.as_ref());

        // Download
        let directory = toml_dl
            .and_then(|d| d.directory.as_deref())
            .map(expand_tilde)
            .unwrap_or_default();
        if !directory.as_os_str().is_empty() {
            validate_download_dir(&directory)?;
        }
        // Resolve bandwidth limit (TOML human-readable string > None).
        let bandwidth_limit: Option<u64> = toml_dl
            .and_then(|d| d.bandwidth_limit.as_deref())
            .map(|s| {
                super::bandwidth::parse_bandwidth_limit(s).map_err(|e| {
                    anyhow::anyhow!("Invalid [download].bandwidth_limit in config: {e}")
                })
            })
            .transpose()?;

        let threads_num = toml_dl
            .and_then(|d| d.threads)
            .unwrap_or(default_threads(bandwidth_limit.is_some()));
        anyhow::ensure!(
            THREADS_RANGE.contains(&threads_num),
            "[download].threads must be between {} and {}, got {threads_num}.",
            THREADS_RANGE.start(),
            THREADS_RANGE.end()
        );
        let PathDerivationFields {
            folder_structure,
            folder_structure_albums,
            folder_structure_smart_folders,
            live_photo_mode,
            live_photo_mov_filename_policy,
            edited_naming,
            file_match_policy,
            keep_unicode_in_filenames,
        } = resolve_path_derivation_fields(toml)?;
        let metadata = resolve_metadata(toml_metadata)?;
        let no_progress_bar =
            sync.no_progress_bar || !toml_ui.and_then(|u| u.progress_bar).unwrap_or(true);

        // Filters
        let media = resolve_media_selection(toml_filters)?;
        let selection = resolve_selection(Vec::new(), toml_filters)?;
        let persistent_skip_created_before =
            toml_filters.and_then(|f| f.skip_created_before.clone());
        let persistent_skip_created_after = toml_filters.and_then(|f| f.skip_created_after.clone());
        let skip_created_before_str = sync
            .skip_created_before
            .or_else(|| persistent_skip_created_before.clone());

        let skip_created_after_str = sync
            .skip_created_after
            .or_else(|| persistent_skip_created_after.clone());

        let skip_created_before = skip_created_before_str
            .as_deref()
            .map(parse_created_date_filter)
            .transpose()
            .map_err(|e| {
                anyhow::anyhow!("[filters].skip_created_before or --skip-created-before: {e}")
            })?;
        let skip_created_after = skip_created_after_str
            .as_deref()
            .map(parse_created_date_filter)
            .transpose()
            .map_err(|e| {
                anyhow::anyhow!("[filters].skip_created_after or --skip-created-after: {e}")
            })?;

        if let (Some(before), Some(after)) = (&skip_created_before, &skip_created_after)
            && before.is_strictly_after(*after)
        {
            tracing::warn!(
                target: "kei::config",
                %before,
                %after,
                "The skip-created-before date is later than the skip-created-after date, so no photo or video matches and nothing is downloaded. Fix the dates on the command line or in [filters]",
            );
        }

        let watch_with_interval = toml_watch.and_then(|w| w.interval);
        if let Some(n) = watch_with_interval {
            anyhow::ensure!(
                WATCH_INTERVAL_RANGE.contains(&n),
                "[watch].interval must be between {} and {} seconds, got {n}.",
                WATCH_INTERVAL_RANGE.start(),
                WATCH_INTERVAL_RANGE.end()
            );
        }
        // Auto-detect systemd via `NOTIFY_SOCKET` when TOML does not set the
        // flag explicitly. See `resolve_notify_systemd`.
        let notify_systemd = resolve_notify_systemd(
            toml_watch.and_then(|w| w.notify_systemd),
            std::env::var_os("NOTIFY_SOCKET").is_some(),
        );

        // Notifications
        let toml_notif = toml.and_then(|t| t.notifications.as_ref());
        let notification_script = toml_notif
            .and_then(|n| n.script.as_deref())
            .map(expand_tilde);

        // JSON report: [report] json TOML > none.
        let toml_report = toml.and_then(|t| t.report.as_ref());
        let report_json = toml_report
            .and_then(|r| r.json.as_deref())
            .map(expand_tilde);

        let http_port = toml_server
            .and_then(|s| s.port)
            .unwrap_or(DEFAULT_HTTP_PORT);
        let http_bind = match toml_server.and_then(|s| s.bind.as_deref()) {
            Some(raw) => raw.parse::<std::net::IpAddr>().map_err(|e| {
                anyhow::anyhow!("[server].bind must be an IP address, but got {raw:?}: {e}")
            })?,
            None => DEFAULT_HTTP_BIND,
        };

        Ok(Self {
            auth: AuthConfig {
                username,
                password,
                password_file,
                password_command,
                cookie_directory,
                domain,
                save_password,
            },
            download: DownloadSettings {
                directory,
                folder_structure,
                folder_structure_albums,
                folder_structure_smart_folders,
                threads_num,
                bandwidth_limit,
                no_progress_bar,
            },
            filters: FilterConfig {
                selection,
                media,
                skip_created_before,
                skip_created_after,
                persistent_skip_created_before,
                persistent_skip_created_after,
            },
            photos: PhotoConfig {
                live_photo_mode,
                live_photo_mov_filename_policy,
                edited_naming,
                file_match_policy,
                keep_unicode_in_filenames,
            },
            watch: WatchConfig {
                interval: watch_with_interval,
                notify_systemd,
            },
            notifications: NotificationConfig {
                script: notification_script,
            },
            report: ReportConfig { json: report_json },
            server: ServerConfig {
                port: http_port,
                bind: http_bind,
            },
            ui: UiConfig {
                // Supplied by the caller. Config::build() (used by tests and
                // non-sync commands) defaults to Off/None; sync_loop::run_sync
                // calls build_inner() directly with the resolved Mode from
                // lib.rs's gate (CLI > TOML > default-on-for-TTY, then
                // environmental hard-off check).
                personality_mode,
                friendly_request,
            },
            metadata,
            runtime: RuntimeConfig {
                config_path: globals.config_source.recovery_path().map(PathBuf::from),
                dry_run: sync.dry_run,
                only_print_filenames: sync.only_print_filenames,
                refresh_metadata: sync.refresh_metadata,
                repair_capture_timestamps: sync.repair_capture_timestamps,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        resolve_auth, resolve_library_selector, resolve_notify_systemd,
        resolve_path_derivation_fields,
    };
    use crate::config::defaults::{
        DEFAULT_FOLDER_STRUCTURE_ALBUMS, DEFAULT_FOLDER_STRUCTURE_SMART_FOLDERS,
    };
    use crate::config::input::{TomlConfig, TomlFilters, TomlUi};
    use crate::config::paths::GlobalArgs;
    use crate::config::runtime::{Config, CreatedDateFilter, MediaKind};
    use crate::config::test_support::{
        assert_album_raw, build_from_toml, default_globals, default_password, default_sync, strings,
    };
    use crate::types::{Domain, FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};
    use chrono::NaiveDate;
    use std::path::PathBuf;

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
                toml::from_str::<TomlConfig>(&format!("[photos]\nedited_naming='{naming}'"))
                    .is_err()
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
    fn test_library_all_case_insensitive() {
        let cfg = build_from_toml("[filters]\nlibraries = [\"ALL\"]\n").unwrap();
        assert_eq!(
            cfg.filters.selection.libraries.to_raw(),
            vec!["all".to_string()]
        );
    }
    #[test]
    fn test_library_all_from_toml() {
        let toml_str = r#"
            [filters]
            libraries = ["all"]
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
            cfg.filters.selection.libraries.to_raw(),
            vec!["all".to_string()]
        );
    }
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
    fn config_build_library_repeatable_primary_plus_shared() {
        let cfg = build_from_toml("[filters]\nlibraries = [\"primary\", \"shared\"]\n").unwrap();
        assert!(
            cfg.filters.selection.libraries.primary,
            "`primary` must set primary = true"
        );
        assert!(
            cfg.filters.selection.libraries.shared_all,
            "`shared` must set shared_all = true"
        );
        // Both sentinels collapse to "all" in `to_raw()`.
        assert_eq!(
            cfg.filters.selection.libraries.to_raw(),
            vec!["all".to_string()],
            "primary + shared must round-trip through `all`"
        );
    }
    #[test]
    fn config_build_library_repeatable_named_zone_with_primary() {
        let cfg =
            build_from_toml("[filters]\nlibraries = [\"primary\", \"SharedSync-A1B2C3D4\"]\n")
                .unwrap();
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
    fn config_build_folder_structure_albums_keeps_smart_folder_default() {
        let cfg = build_from_toml("[download]\nfolder_structure_albums = \"{album}/%Y/%m/%d\"\n")
            .unwrap();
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
    fn build_bails_when_library_token_misplaced() {
        let err = build_from_toml("[download]\nfolder_structure_albums = \"{album}/{library}\"\n")
            .expect_err("`{library}` not as first segment must bail");
        assert!(
            err.to_string().contains("`{library}` must be the first"),
            "{err}"
        );
    }
    #[test]
    fn build_accepts_library_album_pair_in_albums_template() {
        let cfg =
            build_from_toml("[download]\nfolder_structure_albums = \"{library}/{album}/%Y\"\n")
                .expect("`{library}/{album}/...` is a valid albums template");
        assert_eq!(cfg.download.folder_structure_albums, "{library}/{album}/%Y");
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
    #[cfg(feature = "xmp")]
    #[test]
    fn test_build_embed_xmp_and_sidecar_from_toml() {
        let toml_str = r#"
            [metadata]
            embed = ["title", "keywords"]
            sidecar = ["rating"]
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(cfg.metadata.switches().embed_xmp);
        assert!(cfg.metadata.switches().xmp_sidecar);
    }
    #[cfg(feature = "xmp")]
    #[test]
    fn test_embed_xmp_default_false_when_unset() {
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        assert!(!cfg.metadata.switches().embed_xmp);
        assert!(!cfg.metadata.switches().xmp_sidecar);
    }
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
    fn test_build_toml_auth_username() {
        let toml_str = r#"
            [auth]
            username = "toml@example.com"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let mut globals = default_globals();
        let pw = default_password();
        globals.username = None; // Simulate no CLI username
        let cfg = Config::build(&globals, &pw, default_sync(), Some(&toml)).unwrap();
        assert_eq!(cfg.auth.username, "toml@example.com");
    }
    #[test]
    fn test_build_cli_auth_overrides_toml_username() {
        let toml_str = r#"
            [auth]
            username = "toml@example.com"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let cfg = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert_eq!(cfg.auth.username, "u@example.com");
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
    fn test_build_empty_username_from_toml_rejected() {
        let toml_str = r#"
            [auth]
            username = ""
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let mut globals = default_globals();
        let pw = default_password();
        globals.username = None;
        let result = Config::build(&globals, &pw, default_sync(), Some(&toml));
        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("username"),
            "Error should mention username"
        );
    }
    #[test]
    fn test_build_toml_password_rejected_nonempty() {
        let toml_str = r#"
            [auth]
            password = "secret"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let result = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        );
        assert!(result.is_err());
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("`[auth].password`"),
            "Error should name the rejected field; got: {err}"
        );
        assert!(
            err.contains("kei password set"),
            "Error should point at the credential store; got: {err}"
        );
    }
    #[test]
    fn test_build_toml_password_rejected_empty() {
        let toml_str = r#"
            [auth]
            password = ""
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
                .contains("`[auth].password`"),
            "Error should name the rejected field even for empty values"
        );
    }
    #[test]
    fn test_build_toml_password_rejected_even_with_cli_password() {
        // A CLI password does NOT rescue a TOML password; the TOML field is
        // rejected on its own.
        let toml_str = r#"
            [auth]
            password = "toml-pw"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let mut pw = default_password();
        pw.password = Some("cli-pw".to_string());
        let result = Config::build(&default_globals(), &pw, default_sync(), Some(&toml));
        assert!(result.is_err());
    }
    #[cfg(windows)]
    #[test]
    fn test_build_password_command_rejected_on_windows() {
        // `--password-command` requires `sh -c`, which isn't on a stock
        // Windows PATH. `Config::build` must reject at startup instead of
        // punting the failure to the first auth attempt.
        let mut pw = default_password();
        pw.password_command = Some("echo anything".to_string());
        let result = Config::build(&default_globals(), &pw, default_sync(), None);
        let err = result.unwrap_err().to_string();
        assert!(err.contains("not supported on Windows"), "{err}");
        assert!(err.contains("--password-file"), "{err}");
    }
    #[cfg(windows)]
    #[test]
    fn test_build_toml_password_command_rejected_on_windows() {
        let toml_str = r#"
            [auth]
            password_command = "echo anything"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let result = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&toml),
        );
        let err = result.unwrap_err().to_string();
        assert!(err.contains("not supported on Windows"), "{err}");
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
    fn test_toml_auth_password_still_parses() {
        // The field stays on `TomlAuth` so `Config::build()` can detect and
        // reject it with a targeted migration message rather than a generic
        // "unknown field" error from serde's `deny_unknown_fields`.
        let toml_str = r#"
            [auth]
            password = "secret"
        "#;
        let config: TomlConfig = toml::from_str(toml_str).unwrap();
        assert_eq!(config.auth.unwrap().password.as_deref(), Some("secret"));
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
    fn test_build_carries_capture_timestamp_repair_request() {
        let mut sync = default_sync();
        sync.refresh_metadata = true;
        sync.repair_capture_timestamps = true;
        let cfg = Config::build(&default_globals(), &default_password(), sync, None).unwrap();

        assert!(cfg.runtime.refresh_metadata);
        assert!(cfg.runtime.repair_capture_timestamps);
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

    #[cfg(feature = "xmp")]
    #[test]
    fn version_2_lists_choose_each_output() {
        use crate::config::MetadataFields as F;
        let config = build_from_toml(
            "config_version = 2\n[metadata]\nembed = [\"rating\"]\nsidecar = [\"capture-date\", \"rating\", \"location\", \"albums\"]\n",
        )
        .unwrap();
        assert_eq!(config.metadata.embed, F::RATING);
        assert_eq!(
            config.metadata.sidecar,
            F::CAPTURE_DATE | F::RATING | F::LOCATION | F::ALBUMS
        );
        let none = build_from_toml("config_version = 2\n").unwrap();
        assert!(!none.metadata.writes_anything());
        let empty =
            build_from_toml("config_version = 2\n[metadata]\nembed = []\nsidecar = []\n").unwrap();
        assert!(!empty.metadata.writes_anything());
    }

    #[cfg(feature = "xmp")]
    #[test]
    fn switches_are_refused_with_the_lines_that_replace_them() {
        let error = build_from_toml(
            "config_version = 2\n[metadata]\nset_exif_rating = true\nxmp_sidecar = true\n",
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("[metadata] switches are no longer supported"),
            "{error}"
        );
        assert!(error.contains("embed = [\"rating\"]"), "{error}");
        assert!(
            error.contains(
                "sidecar = [\"capture-date\", \"rating\", \"location\", \"description\", \"title\", \"keywords\"]"
            ),
            "{error}"
        );
        assert!(error.contains("Configuration was not changed."), "{error}");
        // The suggested lines resolve to what the switches wrote.
        let switches =
            crate::config::MetadataConfig::from_switches(crate::config::MetadataSwitches {
                set_exif_rating: true,
                xmp_sidecar: true,
                ..crate::config::MetadataSwitches::default()
            });
        let lines = build_from_toml(&format!(
            "config_version = 2\n[metadata]\n{}\n",
            switches.as_toml_lines()
        ))
        .unwrap()
        .metadata;
        assert_eq!(lines, switches);
    }

    #[test]
    fn invalid_lists_are_refused() {
        let error =
            build_from_toml("config_version = 2\n[metadata]\nsidecar = [\"orientation\"]\n")
                .unwrap_err()
                .to_string();
        assert!(error.contains("orientation"), "{error}");
        assert!(
            toml::from_str::<TomlConfig>("[metadata]\nembed = [\"gps\"]\n").is_err(),
            "field names are checked when the file is read"
        );
    }

    #[cfg(not(feature = "xmp"))]
    #[test]
    fn native_builds_refuse_xmp_fields() {
        for text in [
            "config_version = 2\n[metadata]\nsidecar = [\"rating\"]\n",
            "config_version = 2\n[metadata]\nembed = [\"title\"]\n",
        ] {
            let error = build_from_toml(text).unwrap_err().to_string();
            assert!(error.contains("XMP support"), "{error}");
        }
        let native = build_from_toml(
            "config_version = 2\n[metadata]\nembed = [\"capture-date\", \"orientation\", \"rating\", \"location\", \"description\"]\n",
        )
        .unwrap();
        assert!(native.metadata.writes_anything());
    }

    #[test]
    fn config_show_writes_version_2_with_both_lists() {
        let config =
            build_from_toml("config_version = 2\n[metadata]\nembed = [\"rating\", \"location\"]\n")
                .unwrap();
        let saved = toml::to_string(&config.to_toml()).unwrap();
        let parsed: TomlConfig = toml::from_str(&saved).unwrap();
        assert_eq!(parsed.config_version, Some(2));
        let metadata = parsed.metadata.as_ref().unwrap();
        assert!(!metadata.has_switches(), "{saved}");
        assert!(
            metadata.embed.is_some() && metadata.sidecar.is_some(),
            "{saved}"
        );
        let reopened = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            Some(&parsed),
        )
        .unwrap();
        assert_eq!(reopened.metadata, config.metadata, "{saved}");
    }

    #[test]
    fn orientation_is_an_independent_explicit_opt_in() {
        for (text, expected) in [
            ("", false),
            ("[metadata]\nembed=[\"capture-date\", \"location\"]", false),
            ("[metadata]\nembed=[]", false),
            ("[metadata]\nembed=[\"orientation\"]", true),
        ] {
            let input: TomlConfig = toml::from_str(text).unwrap();
            let config = Config::build(
                &default_globals(),
                &default_password(),
                default_sync(),
                Some(&input),
            )
            .unwrap();
            assert_eq!(config.metadata.switches().set_exif_orientation, expected);
        }
        let config = Config::build(
            &default_globals(),
            &default_password(),
            default_sync(),
            None,
        )
        .unwrap();
        assert!(!config.metadata.switches().set_exif_orientation);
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
        let cfg =
            Config::build(&default_globals(), &default_password(), sync, Some(&toml)).unwrap();
        let before = cfg.filters.skip_created_before.unwrap();
        assert_eq!(
            before,
            CreatedDateFilter::CaptureDate(NaiveDate::from_ymd_opt(2023, 6, 1).unwrap())
        );
        let after = cfg.filters.skip_created_after.unwrap();
        assert_eq!(
            after,
            CreatedDateFilter::CaptureDate(NaiveDate::from_ymd_opt(2024, 6, 1).unwrap())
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
    fn test_resolve_auth_all_from_toml() {
        // `[auth].password` is rejected in `Config::build()`, so resolve_auth
        // itself never reads it from TOML. Username and domain still flow through.
        let toml_str = r#"
            [auth]
            username = "toml@example.com"
            domain = "cn"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: None,
            domain: None,
            data_dir: None,
        };
        let pw = crate::cli::PasswordArgs::default();
        let (username, password, domain, cookie_dir) =
            resolve_auth(&globals, &pw, Some(&toml)).unwrap();
        assert_eq!(username, "toml@example.com");
        assert!(password.is_none());
        assert!(matches!(domain, Domain::Cn));
        assert!(cookie_dir.ends_with("kei/cookies"));
    }
    #[test]
    fn test_resolve_auth_cli_overrides_all() {
        let toml_str = r#"
            [auth]
            username = "toml@example.com"
            domain = "cn"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: Some("cli@example.com".to_string()),
            domain: Some(Domain::Com),
            data_dir: Some("/cli/data".to_string()),
        };
        let pw = crate::cli::PasswordArgs {
            password: Some("cli-pw".to_string()),
            ..crate::cli::PasswordArgs::default()
        };
        let (username, password, domain, cookie_dir) =
            resolve_auth(&globals, &pw, Some(&toml)).unwrap();
        assert_eq!(username, "cli@example.com");
        assert_eq!(password.as_deref(), Some("cli-pw"));
        assert!(matches!(domain, Domain::Com));
        assert_eq!(cookie_dir, PathBuf::from("/cli/data"));
    }
    #[test]
    fn test_resolve_auth_ignores_toml_password_field() {
        // Belt-and-braces: even if a TOML config somehow reaches resolve_auth
        // without passing through Config::build (e.g. a future caller),
        // resolve_auth itself must not surface the plaintext password.
        let toml_str = r#"
            [auth]
            password = "toml-pw"
        "#;
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: None,
            domain: None,
            data_dir: None,
        };
        let pw = crate::cli::PasswordArgs::default();
        let (_, password, _, _) = resolve_auth(&globals, &pw, Some(&toml)).unwrap();
        assert!(
            password.is_none(),
            "resolve_auth must not read plaintext password from TOML"
        );
    }
    #[test]
    fn test_resolve_auth_defaults_when_both_absent() {
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: None,
            domain: None,
            data_dir: None,
        };
        let pw = crate::cli::PasswordArgs::default();
        let (username, password, domain, cookie_dir) = resolve_auth(&globals, &pw, None).unwrap();
        assert!(username.is_empty());
        assert!(password.is_none());
        assert!(matches!(domain, Domain::Com));
        assert!(cookie_dir.ends_with("kei/cookies"));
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
        let cfg =
            build_from_toml("[download]\nfolder_structure_albums = \"{album}/%Y/%m\"\n").unwrap();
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
    fn test_build_album_none_sentinel_maps_to_library_only() {
        let cfg = build_from_toml("[filters]\nalbums = [\"none\"]\n").unwrap();
        assert_eq!(
            cfg.filters.selection.albums,
            crate::selection::AlbumSelector::None
        );
    }
    #[test]
    fn test_build_album_contradiction_bails() {
        let err =
            build_from_toml("[filters]\nalbums = [\"Vacation\", \"!Vacation\"]\n").unwrap_err();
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
        let err =
            build_from_toml("[download]\nfolder_structure = \"%Y/{album}/%m\"\n").unwrap_err();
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
        let err =
            build_from_toml("[download]\nfolder_structure = \"%Y/%m/{album}\"\n").unwrap_err();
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
    fn test_build_passthrough_flags() {
        let mut sync = default_sync();
        sync.dry_run = true;
        let cfg = Config::build(&default_globals(), &default_password(), sync, None).unwrap();
        assert!(cfg.runtime.dry_run);
    }
    #[test]
    fn test_folder_structure_valid_tokens_accepted() {
        let cfg = build_from_toml("[download]\nfolder_structure = \"%Y/%m/%d\"\n").unwrap();
        assert_eq!(cfg.download.folder_structure, "%Y/%m/%d");
    }
    #[test]
    fn test_folder_structure_all_tokens_accepted() {
        let cfg =
            build_from_toml("[download]\nfolder_structure = \"%Y/%m/%d/%H/%M/%S\"\n").unwrap();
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
        let cfg =
            Config::build(&default_globals(), &default_password(), sync, Some(&parsed)).unwrap();
        assert!(
            cfg.download.no_progress_bar,
            "--no-progress-bar should disable progress for this run even when TOML enables it"
        );
    }
    #[test]
    fn test_live_photo_video_exclusion_keeps_stills() {
        let sync = default_sync();
        let toml_str = "[filters]\nexclude = ['live-photo-videos']\n";
        let toml: TomlConfig = toml::from_str(toml_str).unwrap();
        let cfg =
            Config::build(&default_globals(), &default_password(), sync, Some(&toml)).unwrap();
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
        assert!(
            toml::from_str::<TomlConfig>("[filters]\nfilename_exclude = ['[invalid']").is_err()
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
    fn assert_sf_all(
        sel: &crate::selection::SmartFolderSelector,
        sensitive: bool,
        want_ex: &[&str],
    ) {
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
        let cfg =
            build_from_toml("[filters]\nsmart_folders = [\"Favorites\", \"!Hidden\"]\n").unwrap();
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
    fn resolve_library_defaults_to_primary_only() {
        let sel = resolve_library_selector(vec![], None).unwrap();
        assert_eq!(sel, crate::selection::LibrarySelector::default());
        assert_eq!(sel.to_raw(), vec!["primary".to_string()]);
    }
    #[test]
    fn resolve_library_primary_sentinel_round_trips() {
        let sel = resolve_library_selector(vec!["primary".to_string()], None).unwrap();
        assert!(sel.primary && !sel.shared_all && sel.named.is_empty());
    }
    #[test]
    fn resolve_library_cli_overrides_toml() {
        let toml_filters = TomlFilters {
            libraries: Some(vec!["SharedSync-FROM-TOML".to_string()]),
            ..Default::default()
        };
        let sel =
            resolve_library_selector(vec!["SharedSync-FROM-CLI".to_string()], Some(&toml_filters))
                .unwrap();
        assert_eq!(sel.to_raw(), vec!["SharedSync-FROM-CLI".to_string()]);
    }
    #[test]
    fn resolve_library_falls_back_to_toml_array() {
        let toml_filters = TomlFilters {
            libraries: Some(vec!["SharedSync-ABCD".to_string()]),
            ..Default::default()
        };
        let sel = resolve_library_selector(vec![], Some(&toml_filters)).unwrap();
        assert_eq!(sel.to_raw(), vec!["SharedSync-ABCD".to_string()]);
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
    fn resolve_library_shared_alone_keeps_shared_only() {
        let sel = resolve_library_selector(vec!["shared".to_string()], None).unwrap();
        assert!(!sel.primary, "primary must stay off for `shared` alone");
        assert!(sel.shared_all);
        assert!(sel.named.is_empty());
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
    #[test]
    fn resolve_library_exclusion_keeps_exclusion() {
        let sel = resolve_library_selector(vec!["!SharedSync-AAAA".to_string()], None).unwrap();
        assert!(sel.primary, "bare exclusion must lift category default");
        assert_eq!(sel.excluded.len(), 1);
    }
    #[test]
    fn resolve_library_named_zone_passes_through() {
        let sel = resolve_library_selector(vec!["SharedSync-ABCD1234".to_string()], None).unwrap();
        assert_eq!(sel.to_raw(), vec!["SharedSync-ABCD1234".to_string()]);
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
        let cfg =
            Config::build(&default_globals(), &default_password(), sync, Some(&toml)).unwrap();
        assert_eq!(
            cfg.filters.skip_created_before,
            Some(CreatedDateFilter::CaptureDate(
                NaiveDate::from_ymd_opt(2024, 1, 1).unwrap()
            ))
        );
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
        let cfg =
            build_from_toml("[filters]\nexclude = ['photos', 'videos', 'live-photo-videos']\n")
                .unwrap();
        assert_eq!(cfg.filters.media.to_kinds(), vec![MediaKind::LivePhotos]);
        assert_eq!(cfg.photos.live_photo_mode, LivePhotoMode::ImageOnly);
    }
    #[test]
    fn test_build_skip_videos_and_photos_with_video_only_allowed() {
        // Obscure but legitimate: user wants only Live Photo MOV
        // companions. video-only mode keeps the MOV while excluding photos
        // and videos drops everything else. Must not error.
        let cfg =
            build_from_toml("[filters]\nexclude = ['photos', 'videos', 'live-photo-stills']\n")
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
}

#[cfg(test)]
mod selection_tests {
    //! Sync, `import-existing` and the support report all read `[filters]`
    //! through `resolve_selection`.
    use super::resolve_selection;
    use crate::config::TomlFilters;
    use crate::selection::{AlbumSelector, LibrarySelector, Selection, SmartFolderSelector};
    use std::collections::BTreeSet;

    #[test]
    fn named_albums_with_an_exclusion() {
        let filters = TomlFilters {
            albums: Some(vec!["Vacation".to_string(), "!Family".to_string()]),
            ..TomlFilters::default()
        };
        let selection = resolve_selection(Vec::new(), Some(&filters)).expect("ok");
        match selection.albums {
            AlbumSelector::Named { included, excluded } => {
                assert_eq!(included, BTreeSet::from(["Vacation".to_string()]));
                assert_eq!(excluded, BTreeSet::from(["Family".to_string()]));
            }
            other => panic!("expected AlbumSelector::Named, got {other:?}"),
        }
    }

    /// No `[filters]` gives the documented defaults.
    #[test]
    fn no_filters_yields_default_selection() {
        assert_eq!(
            resolve_selection(Vec::new(), None).expect("ok"),
            Selection {
                albums: AlbumSelector::default(),
                smart_folders: SmartFolderSelector::None,
                libraries: LibrarySelector::default(),
                unfiled: true,
            }
        );
    }

    /// `import-existing --library` replaces `[filters].libraries` and leaves
    /// the rest of `[filters]` in effect.
    #[test]
    fn command_line_libraries_replace_only_the_library_list() {
        let filters = TomlFilters {
            libraries: Some(vec!["all".to_string()]),
            albums: Some(vec!["Vacation".to_string()]),
            unfiled: Some(false),
            ..TomlFilters::default()
        };
        let from_file = resolve_selection(Vec::new(), Some(&filters)).expect("ok");
        let overridden =
            resolve_selection(vec!["primary".to_string()], Some(&filters)).expect("ok");
        assert_eq!(overridden.libraries, LibrarySelector::default());
        assert_ne!(from_file.libraries, overridden.libraries);
        assert_eq!(overridden.albums, from_file.albums);
        assert!(!overridden.unfiled);
    }
}

#[cfg(test)]
mod prepare_folders_tests {
    use crate::config::test_support::{default_globals, default_password, default_sync};

    /// Building a config, as `config show` and `status` do, creates no
    /// folder. Sync creates kei's data folder when it prepares the config.
    #[test]
    fn building_a_config_creates_no_folder_until_sync_prepares_it() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let mut globals = default_globals();
        globals.data_dir = Some(data.to_string_lossy().into_owned());
        let toml = toml::from_str(&format!(
            "[download]\ndirectory = {:?}\n",
            dir.path().join("photos")
        ))
        .unwrap();

        let config = crate::config::Config::build(
            &globals,
            &default_password(),
            default_sync(),
            Some(&toml),
        )
        .unwrap();
        assert!(
            !data.exists(),
            "building the config created {}",
            data.display()
        );

        config.prepare_folders().unwrap();
        assert!(data.is_dir());
        assert!(!dir.path().join("photos").exists());
    }
}
