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
/// `startup::resolve_libraries`. Errors name `--library` when command-line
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

    /// Create kei's data folder. Building a config only checks it, so
    /// commands that just read the config, such as `config show` and
    /// `status`, change nothing on disk. Sync calls this before it writes
    /// anything. Blocking: call through the blocking pool from async code.
    pub(crate) fn create_data_folder(&self) -> anyhow::Result<()> {
        let cookie_directory = &self.auth.cookie_directory;
        std::fs::create_dir_all(cookie_directory).map_err(|e| {
            anyhow::anyhow!(
                "Could not create kei's data directory {} (data_dir or KEI_DATA_DIR): {e}",
                cookie_directory.display()
            )
        })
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
                // non-sync commands) defaults to Off/None; startup::run_sync
                // calls build_inner() directly with the resolved Mode from
                // logging.rs's gate (CLI > TOML > default-on-for-TTY, then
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
mod tests;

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
mod create_data_folder_tests {
    use crate::config::test_support::{default_globals, default_password, default_sync};

    /// Building a config, as `config show` does, creates no folder. Sync creates kei's data folder.
    #[test]
    fn building_a_config_creates_no_folder_until_sync_asks() {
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

        config.create_data_folder().unwrap();
        assert!(data.is_dir());
        assert!(!dir.path().join("photos").exists());
    }
}
