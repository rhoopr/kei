//! Command startup and the top-level sync/watch cycle.

use crate::notifications::Notifier;
use crate::password::{ExposeSecret, SecretString};
use crate::startup::watch::{refresh_metadata_forces_one_shot, validate_capture_timestamp_repair};
use crate::startup::{SyncArgs, service_mode_default_interval};
use crate::systemd::SystemdNotifier;
use crate::{config, credential, download, make_password_provider, password, retry, shutdown};

/// Run the sync command: authenticate, enumerate photos, download, and
/// optionally loop in watch mode.
pub(crate) async fn run_sync(globals: &config::GlobalArgs, args: SyncArgs) -> anyhow::Result<()> {
    let SyncArgs {
        is_one_shot,
        service_mode,
        pw,
        sync,
        toml_config,
        redact_password,
        personality_mode,
        friendly_request,
        input_mode,
    } = args;

    let toml_existed = toml_config.is_some();
    // Resolving the config discovers the data root, and preparing it creates
    // the data folder and registers the download folder before anything is
    // written: keep both off the runtime workers.
    let build_globals = globals.clone();
    let mut config = crate::fs_util::run_blocking(move || {
        let config = config::Config::build_inner(
            &build_globals,
            &pw,
            sync,
            toml_config.as_ref(),
            personality_mode,
            friendly_request,
        )?;
        config.create_data_folder()?;
        anyhow::Ok(config)
    })
    .await??;
    config.runtime.dry_run |= config.runtime.only_print_filenames;
    validate_capture_timestamp_repair(config.runtime.repair_capture_timestamps, &config.metadata)?;
    // `--refresh-metadata` refuses the service and a narrowed selection.
    let refresh_once = refresh_metadata_forces_one_shot(
        config.runtime.refresh_metadata,
        service_mode,
        config.narrows_enumeration(),
    )?;
    // These run once, whatever [watch].interval says: retrying failures, the
    // wizard's first sync, a dry run and a metadata refresh.
    if is_one_shot || config.runtime.dry_run || refresh_once {
        config.watch.interval = None;
    }

    // Service-mode contract: the daemon must poll. If neither CLI nor TOML
    // supplied an interval, fall through to the canonical 24h default so a
    // launchd/systemd/SCM unit still has a heartbeat.
    if !config.runtime.dry_run
        && let Some(applied) = service_mode_default_interval(config.watch.interval, service_mode)
    {
        config.watch.interval = Some(applied);
        tracing::info!(
            interval_secs = applied,
            "No [watch].interval is set; `kei service run` syncs once a day"
        );
    }

    // Install password redaction now that we know the password
    if let Some(pw) = &config.auth.password
        && let Ok(mut guard) = redact_password.lock()
    {
        *guard = Some(SecretString::from(pw.expose_secret().to_owned()));
    }

    // Prevent core dumps from leaking in-memory credentials
    crate::harden_process();

    let sd_notifier = SystemdNotifier::new(config.watch.notify_systemd && !config.runtime.dry_run);
    // A dry run runs no script and writes no health.
    let notifier = if config.runtime.dry_run {
        Notifier::new(None)
    } else {
        Notifier::new(config.notifications.script.clone())
            .with_health(crate::health::Health::load(&config.auth.cookie_directory).await)
    };

    let outcome = sync_or_watch(
        &config,
        toml_existed,
        input_mode,
        service_mode,
        sd_notifier,
        &notifier,
    )
    .await;
    if let Err(error) = &outcome {
        // While another kei holds the account lock, health is about its sync,
        // whatever stopped this one, such as the HTTP port being taken.
        let other_run = crate::auth::session_lock_held(
            &config.auth.cookie_directory,
            &config.auth.username,
            config.auth.domain.as_str(),
        )
        .await
        .unwrap_or(false);
        if !other_run {
            notifier.health().record_failed_run(error).await;
        }
    }
    outcome
}

/// The sync itself, once its settings are resolved. A run that fails before
/// its first cycle ends is recorded in health by the caller, wherever it
/// failed.
async fn sync_or_watch(
    config: &config::Config,
    toml_existed: bool,
    input_mode: crate::InputMode,
    service_mode: bool,
    sd_notifier: SystemdNotifier,
    notifier: &Notifier,
) -> anyhow::Result<()> {
    let is_watch_mode = config.watch.interval.is_some();
    tracing::info!(concurrency = config.download.threads_num, "Starting kei");

    crate::config::require_apple_id(&config.auth.username)?;

    // Validate download directory early (before auth) to avoid wasting a 2FA code
    // when the user simply forgot the destination.
    if config.download.directory.as_os_str().is_empty() {
        let message = crate::upgrade_hints::with_stale_env_hint(String::from(if toml_existed {
            "Set [download].directory in the config file before syncing."
        } else {
            "No config file was found, so [download].directory is not set. Run `kei config setup` to create one, then run kei again."
        }));
        anyhow::bail!(crate::NeedsUserError(message));
    }

    let data_dir = config.auth.cookie_directory.clone();
    // A check the runtime cancelled at shutdown only skips a warning the next
    // start repeats.
    if let Err(error) =
        crate::fs_util::run_blocking(move || warn_if_network_data_directory(&data_dir)).await
    {
        tracing::debug!(%error, "Skipped the data directory filesystem check");
    }

    check_folder_at_start(config, is_watch_mode).await?;

    #[cfg(debug_assertions)]
    if crate::sync_core::runner::maybe_write_offline_fake_report(config).await? {
        return Ok(());
    }

    if !config.runtime.dry_run {
        crate::sync_core::legacy::state_path(
            &config.auth.cookie_directory,
            &config.auth.username,
            config.auth.domain.as_str(),
        )
        .await?;
    }
    let cred_store = credential::CredentialStore::new(
        &config.auth.username,
        &config.auth.cookie_directory,
        config.auth.domain.as_str(),
    );
    let source = password::build_password_source(
        config.auth.password.as_ref(),
        config.auth.password_command.as_deref(),
        config.auth.password_file.as_deref(),
        cred_store,
    );
    // Compute the save-password decision while `source` is still owned here.
    // The resulting action carries no password payload and survives moving the
    // source into the provider closure below.
    let save_password_action = (config.auth.save_password && !config.runtime.dry_run)
        .then(|| password::decide_save_password_action(&source));
    let password_provider = make_password_provider(source, input_mode);

    // Without a terminal, watch mode can wait as long as it takes for a
    // two-factor code before it is signed in. So the stop handler, the HTTP
    // server and the service manager's ready signal come first: a stop ends
    // the wait (#1300), `/healthz` reports it, and systemd does not time kei
    // out. With a terminal, signing in may wait on a prompt a stop cannot
    // interrupt, so the handler waits until signing in ends there.
    let unattended_watch = is_watch_mode && input_mode == crate::InputMode::NoInput;
    let early_shutdown = if unattended_watch {
        Some(shutdown::install_signal_handler(
            sd_notifier,
            config.ui.personality_mode,
        )?)
    } else {
        None
    };
    // The server stops when this function returns, by a stop or otherwise.
    let metrics_shutdown = tokio_util::sync::CancellationToken::new();
    let _metrics_guard = metrics_shutdown.clone().drop_guard();
    let (metrics_handle, _metrics_task) = if let Some(interval) = config.watch.interval {
        let (handle, task, _addr) = crate::metrics::spawn_server(
            config.server.bind,
            config.server.port,
            metrics_shutdown,
            Some(jiff::SignedDuration::from_secs((interval * 2) as i64)),
        )?;
        notifier.health().attach_metrics(handle.clone()).await;
        (Some(handle), Some(task))
    } else {
        (None, None)
    };
    let mut watch_start = early_shutdown
        .as_ref()
        .map(|token| sd_notifier.start_worker(token.clone()));

    let auth_result = match &early_shutdown {
        Some(token) => tokio::select! {
            biased;
            () = token.cancelled() => return shutdown::stop_result(true),
            result = super::session::authenticate_initial_session(
                config,
                &password_provider,
                notifier,
                input_mode,
            ) => result?,
        },
        None => {
            super::session::authenticate_initial_session(
                config,
                &password_provider,
                notifier,
                input_mode,
            )
            .await?
        }
    };
    let account_owner = crate::account::AccountOwner::authenticated(
        &config.auth.username,
        config.auth.domain.as_str(),
        &auth_result.data,
    )?;
    // Post-auth narration; no-op in off mode.
    crate::personality::narration::auth_ok_to_stderr(
        config.ui.personality_mode,
        &config.auth.username,
    );

    // Save password to credential store if requested. Only the ephemeral
    // `Direct` source (CLI flag / env var) persists; File / Command /
    // Store / Interactive each emit a warning explaining why the flag is
    // a no-op for that source.
    if let Some(action) = save_password_action {
        match action {
            password::SavePasswordAction::Save => {
                if let Some(ref pw) = config.auth.password {
                    let store = credential::CredentialStore::new(
                        &config.auth.username,
                        &config.auth.cookie_directory,
                        config.auth.domain.as_str(),
                    );
                    if let Err(e) = store.store(pw.expose_secret()) {
                        tracing::warn!(error = %e, "Could not save your password; this run continues, and `kei password set` can save it later");
                    } else {
                        tracing::info!(
                            backend = store.backend_name(),
                            "Password saved to credential store"
                        );
                    }
                }
            }
            password::SavePasswordAction::SkipWithWarning(reason) => {
                tracing::warn!(reason = %reason, "Skipping save of password to credential store");
            }
        }
    }

    // Fixed policy: 3 retries from a 5-second base delay, capped at 60.
    let api_retry_config = retry::RetryConfig::default();

    let shutdown_token = match early_shutdown {
        Some(token) => token,
        None => shutdown::install_signal_handler(sd_notifier, config.ui.personality_mode)?,
    };
    // Library discovery can take a watch interval to recover. Release the
    // service manager's start job without exposing a partial sync plan.
    if watch_start.is_none() && is_watch_mode {
        watch_start = Some(sd_notifier.start_worker(shutdown_token.clone()));
    }
    let _watch_start = watch_start;
    let (shared_session, libraries) = tokio::select! {
        biased;
        () = shutdown_token.cancelled() => return shutdown::stop_result(is_watch_mode || service_mode),
        result = super::session::initialize_libraries(
            auth_result,
            api_retry_config,
            config,
            &password_provider,
            notifier,
            input_mode,
        ) => result?,
    };
    tracing::debug!(
        count = libraries.len(),
        zones = %libraries.iter().map(|l| l.zone_name().to_string()).collect::<Vec<_>>().join(", "),
        "Resolved libraries"
    );
    // Post-library-resolve narration. Friendly-mode-only.
    crate::personality::narration::libraries_resolved_to_stderr(
        config.ui.personality_mode,
        libraries.len(),
    );

    let _one_shot_start =
        (!is_watch_mode).then(|| sd_notifier.start_worker(shutdown_token.clone()));
    crate::sync_core::runner::run(crate::sync_core::runner::Run {
        config,
        libraries,
        session: shared_session,
        owner: &account_owner,
        retry: api_retry_config,
        shutdown: &shutdown_token,
        notifier,
        metrics: metrics_handle.as_ref(),
        password: &password_provider,
        input_mode,
        systemd: sd_notifier,
        service_mode,
    })
    .await
}

/// Check the download folder before signing in, and create it for a new
/// backup. An error stops the start. Watch mode only warns about a folder
/// that each cycle checks again.
async fn check_folder_at_start(
    config: &crate::config::Config,
    is_watch_mode: bool,
) -> anyhow::Result<()> {
    if config.runtime.dry_run {
        return Ok(());
    }
    // An existing backup's folder that looks unmounted is not created,
    // probed or measured here, nor is a folder the setting changed to that
    // is missing, empty or unreadable while copies are saved in the old one.
    // Each cycle checks it again and stops until it is fixed. A new backup's
    // folder is created and checked as before.
    // State that exists but cannot be read yet is no proof of a new backup:
    // the folder is left alone and the cycle checks it once the state opens.
    let at_start = match crate::sync_core::access::Location::resolve(
        &config.auth.cookie_directory,
        &config.auth.username,
        config.auth.domain.as_str(),
    )
    .await
    {
        Ok(location) => {
            crate::sync_core::unmounted_folder_before_start(
                location,
                crate::account::AccountOwner::configured(
                    &config.auth.username,
                    config.auth.domain.as_str(),
                ),
                config.download.directory.clone(),
            )
            .await
        }
        Err(_) => crate::sync_core::FolderAtStart::Unknown,
    };
    if let crate::sync_core::FolderAtStart::Stop(problem) = at_start {
        // A one-time sync would only stop in its cycle: stop before signing
        // in, which may ask for a 2FA code. Watch mode waits for the folder.
        if !is_watch_mode {
            anyhow::bail!(problem);
        }
        tracing::warn!("{problem}");
        return Ok(());
    }

    // A folder on a filesystem with neither hard links nor a no-replace
    // rename, such as exFAT on macOS, would fail every copy. Stop as for an
    // unmounted folder: before signing in, creating the folder or writing
    // state. The test creates nothing that stays, so it also runs while the
    // state cannot be read yet. Watch mode warns, and each cycle tests again
    // and stops the same way until the test passes.
    // CONTRACT: DOWNLOAD_FOLDER_MUST_PUBLISH_WITHOUT_REPLACING
    if let Some(download::file::FolderPublication::Unsupported(problem)) =
        download::file::folder_publication(&config.download.directory).await
    {
        if !is_watch_mode {
            anyhow::bail!(problem);
        }
        tracing::warn!("{problem}");
        return Ok(());
    }

    // Validate download directory is writable before spending time on
    // authentication.
    if at_start == crate::sync_core::FolderAtStart::Ready {
        crate::check_download_folder(&config.download.directory).await?;
    }
    Ok(())
}

/// Warn when the data directory, which holds the sync state, is on a network
/// or FUSE filesystem. kei keeps running. Blocking: canonicalizes paths and
/// reads the mount table, so async callers go through the blocking pool.
fn warn_if_network_data_directory(data_dir: &std::path::Path) {
    let resolved = data_dir
        .ancestors()
        .find_map(|ancestor| std::fs::canonicalize(ancestor).ok());
    let Some(resolved) = resolved else {
        return;
    };
    if let Some(fstype) = crate::fs_util::network_filesystem(&resolved) {
        tracing::warn!(
            data_directory = %data_dir.display(),
            filesystem = %fstype,
            "The data directory is on a network or FUSE filesystem ({fstype}), which kei does not \
             support: its sync state and account lock may not hold there. Move the data \
             directory to a local disk. See {STORAGE_DOC}"
        );
    }
}

const STORAGE_DOC: &str = "https://github.com/rhoopr/kei/blob/main/docs/storage.md";
