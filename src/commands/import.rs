//! `kei import-existing`: adopt local files already at the paths a sync
//! would plan, without downloading anything.

use crate::auth;
use crate::cli;
use crate::config;
use crate::download::filter::PathDerivationConfig;
use crate::output::println;
use crate::retry;
use crate::systemd::SystemdNotifier;

use crate::startup::{init_photos_service, resolve_libraries};

pub(crate) async fn run_import_existing(
    args: cli::ImportArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let sources = config::resolve_password_sources(globals, &args.password, toml)?;
    let shutdown_token = crate::shutdown::install_signal_handler(
        SystemdNotifier::new(false),
        crate::personality::Mode::Off,
    )?;
    let path_config = build_import_path_config(toml)?;
    let directory = path_config.directory.to_path_buf();
    match tokio::fs::metadata(&directory).await {
        Ok(m) if m.is_dir() => {}
        Ok(_) => anyhow::bail!(
            "[download].directory is set to {}, which is not a folder. Set it to the folder that holds your photos.",
            directory.display()
        ),
        Err(e) => anyhow::bail!(
            "Could not open the download folder {} set in [download].directory: {e}. Check the path, then run import-existing again.",
            directory.display()
        ),
    }

    let (username, password, domain, cookie_directory) =
        config::resolve_auth(globals, &args.password, toml)?;
    let location =
        crate::sync_core::access::Location::resolve(&cookie_directory, &username, domain.as_str())
            .await?;
    // Refuse another account's state before signing in.
    crate::sync_core::access::check_existing(
        &location,
        &crate::account::AccountOwner::configured(&username, domain.as_str()),
    )
    .await?;
    let password_provider = super::super::make_provider_from_auth(
        password,
        &sources,
        &username,
        &cookie_directory,
        domain.as_str(),
        input_mode,
    );
    let auth_result = auth::authenticate_in_input_mode(
        &cookie_directory,
        &username,
        &password_provider,
        domain.as_str(),
        None,
        None,
        None,
        input_mode,
    )
    .await?;
    let owner =
        crate::account::AccountOwner::authenticated(&username, domain.as_str(), &auth_result.data)?;
    let (shared_session, photos_service) = init_photos_service(
        auth_result,
        retry::RetryConfig::default(),
        crate::personality::Mode::Off,
    )
    .await?;
    let toml_filters = toml.and_then(|t| t.filters.as_ref());
    let library_source = crate::selection::SelectorSource::for_libraries(&args.libraries);
    let selection = config::resolve_selection(args.libraries.clone(), toml_filters)?;
    let libraries =
        resolve_libraries(&selection.libraries, library_source, &photos_service).await?;

    // A preview plans into a throwaway state file and transfers nothing.
    let scratch = args
        .dry_run
        .then(|| location.current.with_extension("preview.db"));
    if let Some(scratch) = &scratch {
        remove_scratch(scratch).await?;
    }
    let state = match &scratch {
        Some(scratch) => {
            // Preview against a copy of the current state, as sync's dry
            // run does, so only the changes since the last listing are read.
            // The real state is only read: what it records stays as it was.
            let copied =
                crate::sync_core::access::copy_unchanged(&location, &owner, scratch).await?;
            if !copied && location.legacy.exists() {
                crate::sync_core::upgrade::prepare(&location.legacy, scratch, &owner, &directory)
                    .await?;
            }
            crate::sync_core::State::open(scratch).await?
        }
        None => crate::sync_core::access::open_or_create(&location, &owner, &directory).await?,
    };
    let core = crate::sync_core::CoreConfig {
        directory: directory.clone(),
        paths: path_config,
        albums: selection.albums.clone(),
        smart_folders: selection.smart_folders.clone(),
        unfiled: selection.unfiled,
        temp_suffix: ".kei-part".to_owned(),
        concurrency: 4,
        retry: retry::RetryConfig::default(),
        transfer: if args.dry_run {
            crate::sync_core::Transfer::None
        } else {
            crate::sync_core::Transfer::AdoptOnly
        },
        bandwidth: None,
        metadata: None,
        refresh_metadata: false,
        min_free_bytes: crate::disk_space::MIN_FREE_BYTES,
        personality: crate::personality::Mode::Off,
    };
    let client = shared_session.read().await.download_client().clone();
    let library_names: Vec<&str> = libraries
        .iter()
        .map(|library| library.zone_name())
        .collect();
    let unshortened_folders = find_unshortened_library_folders(&core, &library_names).await;
    warn_unshortened_library_folders(&core.directory, &unshortened_folders);
    let (report, granted) = match import_cycle(&state, &libraries, &core, &client, &shutdown_token)
        .await
    {
        Ok(result) => result,
        Err(failure) => {
            // Close the state, and remove a preview's scratch copy, first.
            // The failure is what to report, whatever the cleanup does.
            if let Err(error) = state.close().await {
                tracing::warn!(error = %format!("{error:#}"), "Could not close the state database after import-existing failed; its error follows");
            }
            if let Some(scratch) = &scratch
                && let Err(error) = remove_scratch(scratch).await
            {
                tracing::warn!(error = %format!("{error:#}"), "Could not delete the temporary state database copy made for --dry-run; the next dry run removes it");
            }
            return Err(failure);
        }
    };

    let files = state.list_files(&[]).await?;
    let count = |state: &str| {
        files
            .iter()
            .filter(|file| file.wanted && file.state == state)
            .count()
    };
    if let Some(scratch) = &scratch {
        state.close().await?;
        remove_scratch(scratch).await?;
        println!("Dry run: the state database was not changed.");
        println!("  Local files that match a photo: {}", count("adopt"));
        println!("  Already recorded:               {}", count("done"));
        println!("  Copies with no local file yet:  {}", count("pending"));
    } else {
        let adopted: u64 = report.zones.iter().map(|zone| zone.drain.adopted).sum();
        println!("Adopted {adopted} existing local files.");
        if granted.copies > 0 {
            println!(
                "  Found by an earlier sync: {} (kei now updates these like its own downloads \
                 while they are unchanged; the next sync updates {} that were held back)",
                granted.copies, granted.released
            );
        }
        println!(
            "  Already recorded:              {}",
            count("done").saturating_sub(usize::try_from(adopted).unwrap_or(usize::MAX))
        );
        println!(
            "  Copies with no local file yet: {} (run `kei sync` to download them)",
            count("pending")
        );
        if report.completeness.failed > 0 {
            println!(
                "  Could not adopt:               {} (a different file is at the planned path)",
                report.completeness.failed
            );
        }
    }
    if !unshortened_folders.is_empty() {
        println!();
        for mismatch in &unshortened_folders {
            println!("{}", format_unshortened_library_note(mismatch));
        }
    }
    Ok(())
}

/// One import-existing cycle over `libraries`: adopt files at their planned
/// paths, refuse a stopped cycle, an incomplete listing or an empty library,
/// then, unless
/// `core` transfers nothing (a preview), hand kei the selected files an
/// earlier sync found in place on its own (#1048). Files adopted now are
/// kei's already.
pub(crate) async fn import_cycle(
    state: &crate::sync_core::State,
    libraries: &[crate::icloud::photos::PhotoLibrary],
    core: &crate::sync_core::CoreConfig,
    client: &reqwest::Client,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<(
    crate::sync_core::CycleReport,
    crate::sync_core::state::Granted,
)> {
    let report = crate::sync_core::run_cycle(state, libraries, core, client, cancel).await?;
    if let Some(problem) = &report.stopped {
        anyhow::bail!("{problem}");
    }
    if let Some(zone) = report.zones.iter().find(|zone| !zone.listed_to_end()) {
        anyhow::bail!(
            "Could not list the {} library completely{}; nothing was adopted from the part not listed. Run `kei import-existing` again.",
            zone.zone,
            zone.error
                .as_deref()
                .map(|error| format!(": {error}"))
                .unwrap_or_default()
        );
    }
    let listed = state.asset_count().await?;
    anyhow::ensure!(
        listed > 0,
        "iCloud returned no photos for the selected libraries. This is often temporary, so try again later. If the libraries really are empty, there is nothing to import; use `kei sync` instead."
    );
    let granted = if core.transfer == crate::sync_core::Transfer::AdoptOnly {
        let zones = report.zones.iter().map(|zone| zone.zone.clone()).collect();
        state.grant_replacement(zones).await?
    } else {
        crate::sync_core::state::Granted::default()
    };
    Ok((report, granted))
}

/// Remove a preview's scratch state file and its SQLite companions.
async fn remove_scratch(path: &std::path::Path) -> anyhow::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match tokio::fs::remove_file(std::path::PathBuf::from(name)).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

/// A selected Shared Library whose full-name folder is present in the download
/// folder while kei's shortened `{library}` folder is missing.
#[derive(Debug, PartialEq, Eq)]
struct UnshortenedLibraryFolder {
    found: String,
    expected: String,
}

fn template_uses_library(template: &str) -> bool {
    crate::download::paths::strip_python_wrapper(template)
        .contains(crate::download::paths::TOKEN_LIBRARY)
}

fn active_templates_use_library(core: &crate::sync_core::CoreConfig) -> bool {
    (core.unfiled && template_uses_library(&core.paths.folder_structure))
        || (!matches!(core.albums, crate::selection::AlbumSelector::None)
            && template_uses_library(&core.paths.folder_structure_albums))
        || (!matches!(
            core.smart_folders,
            crate::selection::SmartFolderSelector::None
        ) && template_uses_library(&core.paths.folder_structure_smart_folders))
}

/// Find selected Shared Libraries that have a full-UUID folder directly under
/// `core.directory` (as `icloudpd` writes) without kei's shortened `{library}`
/// folder. Returns nothing when no active template expands `{library}`.
async fn find_unshortened_library_folders(
    core: &crate::sync_core::CoreConfig,
    library_names: &[&str],
) -> Vec<UnshortenedLibraryFolder> {
    if !active_templates_use_library(core) {
        return Vec::new();
    }
    let mut mismatches = Vec::new();
    for &full_name in library_names {
        let short_name = crate::download::paths::truncate_library_zone(full_name);
        if short_name == full_name {
            continue;
        }
        let expected = crate::download::paths::sanitize_path_component(short_name);
        let found = crate::download::paths::sanitize_path_component(full_name);
        if expected == found {
            continue;
        }
        let expected_exists = tokio::fs::metadata(core.directory.join(&expected))
            .await
            .is_ok_and(|meta| meta.is_dir());
        if expected_exists {
            continue;
        }
        let found_exists = tokio::fs::metadata(core.directory.join(&found))
            .await
            .is_ok_and(|meta| meta.is_dir());
        if found_exists {
            mismatches.push(UnshortenedLibraryFolder { found, expected });
        }
    }
    mismatches
}

fn format_unshortened_library_note(mismatch: &UnshortenedLibraryFolder) -> String {
    format!(
        "Note: found `{}` in the download folder, but kei looks for `{}` when expanding `{{library}}`. Rename that folder or mount it at `{}` in Docker (do not use a symlink inside the download folder), then run `kei import-existing` again.",
        mismatch.found, mismatch.expected, mismatch.expected
    )
}

fn warn_unshortened_library_folders(
    directory: &std::path::Path,
    mismatches: &[UnshortenedLibraryFolder],
) {
    for mismatch in mismatches {
        tracing::warn!(
            directory = %directory.display(),
            found = %mismatch.found,
            expected = %mismatch.expected,
            "Found folder `{}` in the download folder, but kei looks for `{}` when expanding `{{library}}`. \
             Photos in that Shared Library will not match under the longer name. \
             kei continues this import anyway; press Ctrl-C to stop, then rename the folder to `{}` or mount it there in Docker (do not use a symlink inside the download folder).",
            mismatch.found,
            mismatch.expected,
            mismatch.expected
        );
    }
}

/// Resolve import-existing path/filter settings from TOML.
///
/// Persistent path/media/photo settings are shared with sync through the TOML
/// config. Pipeline-only download settings stay out of this type entirely.
fn build_import_path_config(
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<PathDerivationConfig> {
    let toml_dl = toml.and_then(|t| t.download.as_ref());

    let directory_str = toml_dl
        .and_then(|d| d.directory.clone())
        .unwrap_or_default();
    if directory_str.is_empty() {
        anyhow::bail!(crate::upgrade_hints::with_stale_env_hint(String::from(
            "Set [download].directory in the config file before running import-existing.",
        )));
    }
    let directory_path = config::expand_tilde(&directory_str);
    config::validate_download_dir(&directory_path)?;
    let directory: std::sync::Arc<std::path::Path> = std::sync::Arc::from(directory_path.as_path());

    let path_fields = config::resolve_path_derivation_fields(toml)?;
    let media = config::resolve_media_selection(toml.and_then(|t| t.filters.as_ref()))?;

    let config = PathDerivationConfig::from_path_fields(directory, path_fields, media);
    Ok(config)
}

#[cfg(test)]
mod build_config_tests {
    //! Unit tests for [`build_import_path_config`] -- the
    //! TOML > default resolution chain for import-existing's path-derivation
    //! settings. Each new TOML field consumed by import-existing needs a row
    //! in this test mod or the resolver is unverified.
    //!
    //! Construction of `ImportArgs` happens through `Cli::try_parse_from`
    //! (rather than struct literals) so a regression that reorders
    //! `or_else` arms or flips a default reaches us through the same
    //! parse path that production uses.
    use super::build_import_path_config;
    use crate::config::{Config, GlobalArgs, TomlConfig};
    use crate::types::{FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};

    fn toml_with_download(body: &str) -> TomlConfig {
        toml::from_str(&format!(
            r#"
            [download]
            directory = "/photos"

            {body}
            "#
        ))
        .expect("parse TOML")
    }

    /// TOML is the only durable import path/photo source in v0.20. This pins
    /// every field that import-existing needs to stay aligned with sync.
    #[test]
    fn build_import_path_config_uses_toml_path_photo_and_media_settings() {
        let toml = toml_with_download(
            r#"
            folder_structure = "%Y/%m"

            [photos]
            file_match_policy = "name-id7"
            live_photo_mov_filename_policy = "original"
            keep_unicode_in_filenames = true

            [filters]
            exclude = ["videos", "live-photo-stills"]
            "#,
        );

        let cfg = build_import_path_config(Some(&toml)).unwrap();

        assert_eq!(cfg.folder_structure, "%Y/%m");
        assert_eq!(cfg.file_match_policy, FileMatchPolicy::NameId7);
        assert_eq!(cfg.live_photo_mode, LivePhotoMode::VideoOnly);
        assert_eq!(
            cfg.live_photo_mov_filename_policy,
            LivePhotoMovFilenamePolicy::Original
        );
        assert!(cfg.keep_unicode_in_filenames);
        assert!(cfg.media.photos);
        assert!(!cfg.media.videos);
        assert!(cfg.media.live_photos);
    }

    /// Import refuses a folder template that sync refuses, so it never looks
    /// for files where sync would not put them.
    #[test]
    fn build_import_path_config_rejects_templates_sync_rejects() {
        let toml = toml_with_download(r#"folder_structure = "{album}/%Y""#);
        let err = build_import_path_config(Some(&toml)).expect_err("album token in base template");
        assert!(format!("{err:#}").contains("folder_structure"), "{err:#}");
    }

    #[test]
    fn sync_and_import_reject_system_directory_with_same_message() {
        use crate::cli::SyncArgs;

        let toml: TomlConfig = toml::from_str(
            r#"
            [download]
            directory = "/etc"
            "#,
        )
        .unwrap();
        let import_err =
            build_import_path_config(Some(&toml)).expect_err("import: system dir must reject");

        let sync = SyncArgs::default();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: Some("u@example.com".to_string()),
            domain: None,
            data_dir: None,
        };
        let sync_err = Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            sync,
            Some(&toml),
        )
        .expect_err("sync: system dir must reject");

        let import_msg = format!("{import_err:#}");
        let sync_msg = format!("{sync_err:#}");
        for (label, msg) in [("import", &import_msg), ("sync", &sync_msg)] {
            assert!(
                msg.contains("kei will not save photos into the system folder")
                    && msg.contains("/etc"),
                "{label} must name the rejection and the path; got: {msg}"
            );
        }
    }
}

#[cfg(test)]
mod library_folder_tests {
    use super::{
        UnshortenedLibraryFolder, build_import_path_config, find_unshortened_library_folders,
        format_unshortened_library_note, warn_unshortened_library_folders,
    };
    use crate::config::TomlConfig;
    use crate::selection::{AlbumSelector, SmartFolderSelector};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    const FULL_SHARED: &str = "SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890";
    const SHORT_SHARED: &str = "SharedSync-A1B2C3D4";

    fn core_for(
        dir: &Path,
        body: &str,
        albums: AlbumSelector,
        smart_folders: SmartFolderSelector,
        unfiled: bool,
    ) -> crate::sync_core::CoreConfig {
        let toml: TomlConfig = toml::from_str(&format!(
            "[download]\ndirectory = {:?}\n{body}\n",
            dir.to_string_lossy()
        ))
        .expect("parse TOML");
        let paths = build_import_path_config(Some(&toml)).expect("build import path config");
        crate::sync_core::CoreConfig {
            directory: dir.to_path_buf(),
            paths,
            albums,
            smart_folders,
            unfiled,
            temp_suffix: ".kei-part".to_owned(),
            concurrency: 4,
            retry: crate::retry::RetryConfig::default(),
            transfer: crate::sync_core::Transfer::None,
            bandwidth: None,
            metadata: None,
            refresh_metadata: false,
            min_free_bytes: crate::disk_space::MIN_FREE_BYTES,
            personality: crate::personality::Mode::Off,
        }
    }

    #[tokio::test]
    async fn detects_full_uuid_shared_folder_when_shortened_folder_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("PrimarySync")).unwrap();
        std::fs::create_dir(dir.path().join(FULL_SHARED)).unwrap();

        let core = core_for(
            dir.path(),
            r#"folder_structure = "{library}/%Y/%m/%d""#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );

        let found = find_unshortened_library_folders(&core, &["PrimarySync", FULL_SHARED]).await;
        assert_eq!(
            found,
            vec![UnshortenedLibraryFolder {
                found: FULL_SHARED.to_owned(),
                expected: SHORT_SHARED.to_owned(),
            }]
        );
    }

    #[tokio::test]
    async fn silent_when_shortened_folder_exists_or_full_folder_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FULL_SHARED)).unwrap();
        std::fs::create_dir(dir.path().join(SHORT_SHARED)).unwrap();

        let core = core_for(
            dir.path(),
            r#"folder_structure = "{library}/%Y/%m/%d""#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );
        assert!(
            find_unshortened_library_folders(&core, &["PrimarySync", FULL_SHARED])
                .await
                .is_empty()
        );

        let file_dir = tempfile::tempdir().unwrap();
        std::fs::write(file_dir.path().join(FULL_SHARED), b"not a folder").unwrap();
        let file_core = core_for(
            file_dir.path(),
            r#"folder_structure = "{library}/%Y/%m/%d""#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );
        assert!(
            find_unshortened_library_folders(&file_core, &[FULL_SHARED])
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn checks_only_active_templates_that_use_library_token() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FULL_SHARED)).unwrap();

        // `{library}` only appears in `folder_structure_albums`, but albums are disabled.
        let inactive = core_for(
            dir.path(),
            r#"
            folder_structure = "%Y/%m/%d"
            folder_structure_albums = "{library}/{album}"
            "#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );
        assert!(
            find_unshortened_library_folders(&inactive, &[FULL_SHARED])
                .await
                .is_empty()
        );

        // Enabling albums activates `folder_structure_albums`.
        let albums_active = core_for(
            dir.path(),
            r#"
            folder_structure = "%Y/%m/%d"
            folder_structure_albums = "{library}/{album}"
            "#,
            AlbumSelector::default(),
            SmartFolderSelector::None,
            false,
        );
        assert_eq!(
            find_unshortened_library_folders(&albums_active, &[FULL_SHARED])
                .await
                .len(),
            1
        );

        // Smart folders template with `{library}` activates when smart folders are selected.
        let smart_active = core_for(
            dir.path(),
            r#"
            folder_structure = "%Y/%m/%d"
            folder_structure_smart_folders = "{library}/{smart-folder}"
            "#,
            AlbumSelector::None,
            SmartFolderSelector::All {
                include_sensitive: false,
                excluded: Default::default(),
            },
            false,
        );
        assert_eq!(
            find_unshortened_library_folders(&smart_active, &[FULL_SHARED])
                .await
                .len(),
            1
        );
    }

    #[test]
    fn warning_and_summary_note_name_both_folders_and_stay_in_plain_language() {
        #[derive(Clone)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        struct GuardWriter(Arc<Mutex<Vec<u8>>>);

        impl std::io::Write for GuardWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
            type Writer = GuardWriter;
            fn make_writer(&'a self) -> Self::Writer {
                GuardWriter(Arc::clone(&self.0))
            }
        }

        let mismatch = UnshortenedLibraryFolder {
            found: FULL_SHARED.to_owned(),
            expected: SHORT_SHARED.to_owned(),
        };

        let buf = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Capture(Arc::clone(&buf)))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            warn_unshortened_library_folders(Path::new("/photos"), std::slice::from_ref(&mismatch));
        });
        let logged = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(logged.contains(FULL_SHARED), "{logged}");
        assert!(logged.contains(SHORT_SHARED), "{logged}");
        assert!(logged.contains("{library}"), "{logged}");
        assert!(logged.contains("symlink"), "{logged}");
        assert!(!logged.contains("zone"), "{logged}");

        let note = format_unshortened_library_note(&mismatch);
        assert!(note.contains(FULL_SHARED), "{note}");
        assert!(note.contains(SHORT_SHARED), "{note}");
        assert!(note.contains("{library}"), "{note}");
        assert!(note.contains("kei import-existing"), "{note}");
    }
}
