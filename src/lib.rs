//! kei: iCloud Photos sync engine.
//!
//! Moves photos and videos from iCloud Photos to local storage. Authentication
//! uses SRP-6a with Apple's custom variant followed by optional 2FA, and assets
//! are streamed from `CloudKit` with exponential-backoff retries on transient
//! failures.
//!
//! Lint configuration lives in `[lints.clippy]` in `Cargo.toml`.

// Test code is exempt from the panic-footgun, logging-hygiene, and
// numeric-cast lints that prod code enforces: unwrap/expect/panic are
// idiomatic in tests, a few tests write to stderr for failure diagnostics,
// and test fixtures commonly use `as` casts on values known to fit.
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unimplemented,
        clippy::print_stderr,
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        clippy::indexing_slicing,
    )
)]

mod account;
mod auth;
mod busy;
mod cli;
mod commands;
mod config;
mod credential;
mod dates;
mod disk_space;
mod download;
mod error_chain;
mod exit_code;
mod fs_util;
mod hardening;
mod health;
mod icloud;
mod kill_point;
mod logging;
mod metrics;
mod notifications;
mod password;
mod password_provider;
mod personality;
mod photo_metadata;
mod redact;
mod report;
mod retry;
mod selection;
mod service;
mod setup;
mod shutdown;
mod startup;
mod support;
mod sync_core;
mod sync_stats;
mod systemd;
mod types;
mod upgrade_hints;

#[cfg(test)]
mod public_surface;
#[cfg(test)]
mod test_helpers;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use password::SecretString;

pub(crate) use self::disk_space::check_download_folder;
use self::disk_space::explain_full_data_folder;
pub(crate) use self::exit_code::{BusySyncError, NeedsUserError, PartialSyncError};
use self::exit_code::{
    CliParseRenderStream, ExitClassification, classify_cli_parse_exit, classify_exit_error,
};
use self::hardening::harden_process;
use self::logging::{LOG_PROGRESS, StartupOutput, initialize_logging, resolve_startup_output};
pub(crate) use self::logging::{build_redacting_writer, wait_for_log_output};
use self::password_provider::{make_password_provider, make_provider_from_auth};

/// Whether this process can ask the operator for input.
///
/// Detect this once before the async runtime starts, then pass the result to
/// command owners. This prevents prompt and wait policy from drifting when a
/// command runs under cron, CI, Docker, or a service manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputMode {
    Interactive,
    NoInput,
}

impl InputMode {
    #[must_use]
    fn detect() -> Self {
        use std::io::IsTerminal;

        if std::io::stdin().is_terminal() {
            Self::Interactive
        } else {
            Self::NoInput
        }
    }

    #[must_use]
    pub(crate) const fn can_prompt(self) -> bool {
        matches!(self, Self::Interactive)
    }
}

/// Longest kei waits at exit for notification scripts it started.
const EXIT_SCRIPT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// The same wait after a stop signal, whose 30-second force exit and the
/// supervisor's grace period are already counting down. Long enough for
/// a script to start and for a quick one to finish.
const EXIT_SCRIPT_WAIT_AFTER_STOP: std::time::Duration = std::time::Duration::from_secs(2);

use cli::Command;
use config::TomlConfig;

use commands::{
    run_config_show, run_doctor, run_import_existing, run_list, run_login, run_manifest,
    run_migrate_state, run_password, run_reconcile, run_reset_leftovers, run_reset_session,
    run_reset_state, run_reset_sync_token, run_status, run_verify,
};

/// Binary entry point. Lives here so the binary at `src/main.rs` is a
/// no-logic shim; everything else - module tree, helpers, run() - is part
/// of the lib so it's reachable from integration tests, fuzz harnesses,
/// and any future companion binaries.
pub fn main_inner() -> ExitCode {
    // Private packaging query: classify argv without credential resolution,
    // runtime or configuration reads. Status 0 means an early read-only command, 1 means ordinary
    // command; unexpected process failure must stop wrapper initialization.
    if std::env::var_os("KEI_DOCKER_ENTRYPOINT_QUERY").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        return if cli::is_early_read_only_invocation(std::env::args_os()) {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        };
    }
    let input_mode = InputMode::detect();

    // Snapshot and scrub the password env var while truly single-threaded,
    // before the tokio runtime creates worker threads.
    let env_password = std::env::var("ICLOUD_PASSWORD")
        .ok()
        .filter(|s| !s.is_empty());
    // SAFETY: no other threads exist yet — the tokio runtime has not been built.
    unsafe { std::env::remove_var("ICLOUD_PASSWORD") };

    #[allow(
        clippy::expect_used,
        reason = "startup failure: no runtime means nothing can run"
    )]
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to create tokio runtime");

    let mut recovery_config = None;
    match rt.block_on(run(env_password, input_mode, &mut recovery_config)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if let Some(parse_exit) = classify_cli_parse_exit(&e) {
                #[allow(clippy::print_stdout, reason = "clap routes help/version to stdout")]
                #[allow(clippy::print_stderr, reason = "clap routes parse failures to stderr")]
                match parse_exit.stream {
                    CliParseRenderStream::Stdout => print!("{}", parse_exit.rendered),
                    CliParseRenderStream::Stderr => eprint!("{}", parse_exit.rendered),
                }
                return ExitCode::from(parse_exit.code);
            }

            let classification = classify_exit_error(&e);
            if !classification.should_log() {
                tracing::warn!("{e:#}");
            }
            if classification.should_log() {
                // Route the final error through tracing so it carries the same
                // timestamp + level prefix as the rest of the logs; makes
                // `docker logs` / `journalctl` output correlate cleanly.
                // Also echo to stderr unconditionally as a fallback for early
                // failures before `tracing_subscriber::fmt().init()` runs.
                tracing::error!(error = format!("{e:#}"), "kei exited with error");
                #[allow(
                    clippy::print_stderr,
                    reason = "fallback for failures that happen before tracing subscriber is installed"
                )]
                {
                    eprintln!("Error: {e:#}");
                    if classification == ExitClassification::TwoFactor {
                        eprintln!(
                            "{}",
                            cli::two_factor_instructions(recovery_config.as_deref())
                        );
                    }
                    if classification.should_suggest_diagnostics() {
                        eprintln!();
                        eprintln!(
                            "Run `{}` for a redacted diagnostic report.",
                            cli::command_for_config("doctor --json", recovery_config.as_deref())
                        );
                        eprintln!("Report bugs: https://github.com/rhoopr/kei/issues");
                    }
                }
            }
            ExitCode::from(classification.exit_code())
        }
    }
}

async fn run(
    env_password: Option<String>,
    input_mode: InputMode,
    recovery_config: &mut Option<PathBuf>,
) -> anyhow::Result<()> {
    let cli = cli::parse_cli_with_sources(std::env::args_os()).map_err(|e| anyhow::anyhow!(e))?;
    // Export has its own input path: no runtime config construction, logging,
    // credentials, service hooks, or network-capable command dispatch.
    if let cli::Command::SupportExport(args) = &cli.command {
        return support::export(args.clone(), cli.config.as_deref()).await;
    }
    if let cli::Command::Doctor(args) = &cli.command
        && args.missing_reference_inventory
    {
        anyhow::bail!(
            "`--missing-reference-inventory` was removed from `kei doctor`. Run `kei doctor` without it."
        );
    }
    // Diagnostics can be shared with support. Don't echo a private config path
    // in their stderr fallback after the command has redacted its report.
    if !matches!(cli.command, cli::Command::Doctor(_)) {
        *recovery_config = cli.config.as_deref().map(config::expand_tilde);
    }
    // Config discovery and loading stat and read files: keep them off the
    // runtime workers.
    let (cli, config) = fs_util::run_blocking(move || {
        let config = load_startup_config(&cli);
        (cli, config)
    })
    .await?;
    let mut config = config?;
    if let Command::Config {
        action: cli::ConfigAction::Setup { output: Some(path) },
    } = &cli.command
    {
        *recovery_config = Some(config::expand_tilde(path));
    }
    let output = resolve_startup_output(&cli, config.toml.as_ref());

    // Keep the guard until dispatch returns so fast commands drain their logs.
    let (make_writer, _writer_guard, redact_password, log_progress) =
        build_redacting_writer(std::io::stderr());
    let _ = LOG_PROGRESS.set(log_progress);
    let mut globals = config::GlobalArgs::from_bootstrap_env();
    globals.config_source = config.source.clone();
    let preview = match &cli.command {
        cli::Command::Sync { sync, .. } => sync.dry_run || sync.only_print_filenames,
        cli::Command::Service {
            action: cli::ServiceAction::Run(args),
        } => args.sync.dry_run || args.sync.only_print_filenames,
        _ => false,
    };
    let recording = !preview
        && matches!(
            &cli.command,
            cli::Command::Sync { .. }
                | cli::Command::ImportExisting(_)
                | cli::Command::Service {
                    action: cli::ServiceAction::Run(_)
                }
        );
    let (recorder, support_guard) = if recording {
        // Resolving the support history path discovers the data root.
        let (returned_globals, returned_config, started) = fs_util::run_blocking(move || {
            let started =
                support::initialize(&globals, config.toml.as_ref(), config.explicitly_set);
            (globals, config, started)
        })
        .await?;
        globals = returned_globals;
        config = returned_config;
        match started? {
            Some((recorder, guard)) => (Some(recorder), Some(guard)),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    initialize_logging(&output, make_writer, recorder);
    support::observe(
        "support_startup_v1",
        serde_json::json!({"phase": "startup", "outcome": "starting"}),
    );
    if config.used_docker_fallback {
        tracing::debug!(
            path = %config.path.display(),
            "Using Docker fallback config (default path not found)"
        );
    }

    let mut command = cli.command;
    // Restore the password scrubbed before runtime creation for every command.
    command.inject_env_password(env_password);
    let data_dir = (
        globals.data_dir.clone(),
        config.toml.as_ref().and_then(|t| t.data_dir.clone()),
    );
    let result = dispatch_command(
        command,
        &globals,
        config,
        output,
        redact_password,
        input_mode,
    )
    .await;
    // A notification sent just before exit, such as `sync_complete` or
    // `2fa_required` in a one-time sync, runs in its own task. Let it finish
    // while logging still works; dropping the runtime would stop it.
    let script_wait = if shutdown::stop_requested() {
        EXIT_SCRIPT_WAIT_AFTER_STOP
    } else {
        EXIT_SCRIPT_WAIT
    };
    if !notifications::wait_for_scripts(script_wait).await {
        tracing::warn!(
            "A notification script was still running after {} seconds; kei is exiting without waiting for it",
            script_wait.as_secs()
        );
    }
    let mut end = match &result {
        Ok(()) => serde_json::json!({"phase": "shutdown", "outcome": "success"}),
        Err(error) => support::classify_support_error("startup", error),
    };
    if let Some(map) = end.as_object_mut() {
        map.insert("phase".into(), serde_json::json!("shutdown"));
        map.insert(
            "outcome".into(),
            serde_json::json!(if result.is_ok() {
                "success"
            } else {
                "partial_failure"
            }),
        );
    }
    support::observe("support_startup_v1", end);
    if let Some(guard) = support_guard {
        guard.finish().await;
    }
    match result {
        Err(error) => Err(explain_full_data_folder(error, data_dir).await),
        Ok(()) => Ok(()),
    }
}

/// Config discovery facts and the load result, including recoverable doctor errors.
struct StartupConfig {
    source: config::ConfigSource,
    path: PathBuf,
    explicitly_set: bool,
    used_docker_fallback: bool,
    toml: Option<TomlConfig>,
    load_error: Option<String>,
}

fn load_startup_config(cli: &cli::Cli) -> anyhow::Result<StartupConfig> {
    let config_explicitly_set = cli.config.is_some();
    let (config_path, used_docker_fallback) = config::bootstrap_config(cli.config.as_deref())?;
    // An explicit --config may name a file that does not exist yet when its
    // folder does, so `kei setup --config PATH` can create it. A missing
    // folder is most likely a typo and stops here.
    let may_be_created =
        !config_path.exists() && config_path.parent().is_some_and(std::path::Path::is_dir);
    let config_required = config_explicitly_set && !may_be_created;
    let is_doctor_command = matches!(cli.command, cli::Command::Doctor(_));
    let (toml_config, mut source, toml_config_error) =
        match config::load_toml_config_with_source(&config_path, config_required) {
            Ok((config, source)) => (config, source, None),
            Err(e) if is_doctor_command => {
                (None, config::ConfigSource::Unavailable, Some(e.to_string()))
            }
            Err(e) => return Err(e),
        };

    if let config::ConfigSource::Absent {
        explicitly_selected,
        ..
    } = &mut source
    {
        *explicitly_selected = config_explicitly_set;
    }

    Ok(StartupConfig {
        source,
        path: config_path,
        explicitly_set: config_explicitly_set,
        used_docker_fallback,
        toml: toml_config,
        load_error: toml_config_error,
    })
}

async fn dispatch_command(
    command: Command,
    globals: &config::GlobalArgs,
    config: StartupConfig,
    output: StartupOutput,
    redact_password: Arc<std::sync::Mutex<Option<SecretString>>>,
    input_mode: InputMode,
) -> anyhow::Result<()> {
    let StartupConfig {
        path: config_path,
        toml: mut toml_config,
        load_error: toml_config_error,
        ..
    } = config;
    let mut globals = globals.clone();
    let globals = &mut globals;
    let StartupOutput {
        personality_mode,
        friendly_request,
        ..
    } = output;
    let (is_one_shot, pw, sync) = match command {
        Command::Status(args) => {
            return run_status(args, globals, toml_config.as_ref()).await;
        }
        Command::SupportExport(_) => {
            anyhow::bail!("support-export must use the offline entry point");
        }
        Command::Doctor(args) => {
            return run_doctor(
                args,
                globals,
                toml_config.as_ref(),
                &config_path,
                toml_config_error,
            )
            .await;
        }
        Command::MigrateState(args) => {
            return run_migrate_state(args, globals, toml_config.as_ref(), input_mode).await;
        }
        Command::Manifest(args) => {
            return run_manifest(args, globals, toml_config.as_ref()).await;
        }
        Command::Reset { what } => match what {
            cli::ResetCommand::State { yes } => {
                return run_reset_state(yes, globals, toml_config.as_ref(), input_mode).await;
            }
            cli::ResetCommand::SyncToken { yes } => {
                return run_reset_sync_token(yes, globals, toml_config.as_ref(), input_mode).await;
            }
            cli::ResetCommand::Leftovers => {
                return run_reset_leftovers(globals, toml_config.as_ref()).await;
            }
            cli::ResetCommand::Session { yes } => {
                return run_reset_session(yes, globals, toml_config.as_ref()).await;
            }
        },
        Command::Verify(args) => {
            return run_verify(args, globals, toml_config.as_ref()).await;
        }
        Command::Reconcile(args) => {
            return run_reconcile(args, globals, toml_config.as_ref()).await;
        }
        Command::ImportExisting(args) => {
            return run_import_existing(args, globals, toml_config.as_ref(), input_mode).await;
        }
        Command::Login {
            password,
            subcommand,
        } => {
            return run_login(
                subcommand,
                &password,
                globals,
                toml_config.as_ref(),
                input_mode,
            )
            .await;
        }
        Command::Password { password, action } => {
            return run_password(action, globals, &password, toml_config.as_ref(), input_mode);
        }
        Command::List {
            password,
            libraries,
            what,
        } => {
            return run_list(
                what,
                &password,
                libraries,
                globals,
                toml_config.as_ref(),
                input_mode,
            )
            .await;
        }
        Command::Config { action } => match action {
            cli::ConfigAction::Show => {
                return run_config_show(globals, toml_config.as_ref());
            }
            cli::ConfigAction::Setup { output } => {
                let path = output.map_or_else(|| config_path.clone(), |o| config::expand_tilde(&o));
                // The wizard reads the terminal and writes the config and
                // credential files; run it on the blocking pool.
                let setup = fs_util::run_blocking(move || setup::run_setup(&path, input_mode));
                match setup.await?? {
                    setup::SetupResult::SyncNow {
                        config_path: cfg_path,
                    } => {
                        // Reload TOML from the newly written config
                        let (loaded, source) = fs_util::run_blocking(move || {
                            config::load_toml_config_with_source(&cfg_path, true)
                        })
                        .await??;
                        toml_config = loaded;
                        globals.config_source = source;
                        // Setup "sync now" is a one-shot initial sync, not a daemon.
                        // The password comes from the source setup just configured.
                        (true, cli::PasswordArgs::default(), cli::SyncArgs::default())
                    }
                    setup::SetupResult::Done => return Ok(()),
                }
            }
        },
        Command::Service { action } => match action {
            cli::ServiceAction::Run(args) => {
                let cli::ServiceRunArgs { password, sync } = *args;
                return Box::pin(service::run::run(
                    globals,
                    startup::SyncArgs {
                        is_one_shot: false,
                        service_mode: true,
                        pw: password,
                        sync,
                        toml_config,
                        redact_password,
                        // service run is hard-off per gate; resolved mode is
                        // already Off here, but pass through for symmetry.
                        personality_mode,
                        friendly_request,
                        input_mode,
                    },
                ))
                .await;
            }
        },
        Command::Sync { password, sync, .. } => (false, password, sync),
    };
    Box::pin(startup::run_sync(
        globals,
        startup::SyncArgs {
            is_one_shot,
            service_mode: false,
            pw,
            sync,
            toml_config,
            redact_password,
            personality_mode,
            friendly_request,
            input_mode,
        },
    ))
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::resolve_log_filter;

    fn startup_cli() -> cli::Cli {
        cli::Cli {
            config: None,
            log_level: None,
            verbose: false,
            command: Command::Config {
                action: cli::ConfigAction::Show,
            },
        }
    }

    #[test]
    fn startup_config_loads_explicit_file_before_output_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "config_version = 2\nlog_level = 'warn'\n[ui]\nfriendly = false\n",
        )
        .unwrap();
        let cli = cli::Cli {
            config: Some(path.to_string_lossy().into_owned()),
            ..startup_cli()
        };
        let config = load_startup_config(&cli).unwrap();
        assert_eq!(config.path, path);
        assert!(config.explicitly_set);
        assert!(!config.used_docker_fallback);
        assert!(config.load_error.is_none());
        let output = resolve_startup_output(&cli, config.toml.as_ref());
        assert_eq!(output.default_filter, "warn");
        assert_eq!(output.personality_mode, personality::Mode::Off);
        assert_eq!(output.friendly_request, Some(false));
    }

    #[test]
    fn startup_config_allows_missing_file_only_when_parent_exists() {
        let dir = tempfile::tempdir().unwrap();
        let mut cli = startup_cli();
        cli.config = Some(
            dir.path()
                .join("config.toml")
                .to_string_lossy()
                .into_owned(),
        );
        let config = load_startup_config(&cli).unwrap();
        assert!(config.explicitly_set);
        assert!(config.toml.is_none());
        assert!(config.load_error.is_none());
        assert!(!config.path.exists(), "discovery must not create config");
        cli.config = Some(
            dir.path()
                .join("missing/config.toml")
                .to_string_lossy()
                .into_owned(),
        );
        let err = load_startup_config(&cli).err().unwrap();
        assert!(err.to_string().contains("Could not read config file"));
    }

    #[test]
    fn startup_config_retains_parse_error_only_for_doctor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "broken = [").unwrap();
        let mut cli = cli::Cli {
            config: Some(path.to_string_lossy().into_owned()),
            ..startup_cli()
        };
        let err = load_startup_config(&cli).err().unwrap().to_string();
        assert!(err.contains("Failed to parse config file"));
        cli.command = Command::Doctor(cli::DoctorArgs {
            has_env_password: false,
            missing_reference_inventory: false,
            json: true,
            live: false,
        });
        let config = load_startup_config(&cli).unwrap();
        assert_eq!(config.path, path);
        assert!(config.toml.is_none());
        assert_eq!(config.load_error.as_deref(), Some(err.as_str()));
    }

    #[test]
    fn startup_log_filter_preserves_precedence_and_explicitness() {
        use types::LogLevel::{Debug, Error, Info, Warn};

        for (cli_level, verbose, toml_level, expected, explicit) in [
            (None, false, None, "kei=info", false),
            (None, false, Some(Debug), "kei=debug,info", false),
            (None, false, Some(Warn), "warn", false),
            (None, false, Some(Error), "error", false),
            (None, true, Some(Error), "kei=info", true),
            (Some(Info), false, Some(Error), "kei=info", true),
            (Some(Debug), true, Some(Error), "kei=debug,info", true),
        ] {
            let cli = cli::Cli {
                log_level: cli_level,
                verbose,
                ..startup_cli()
            };
            let mut toml: TomlConfig = toml::from_str("").unwrap();
            toml.log_level = toml_level;
            assert_eq!(resolve_log_filter(&cli, Some(&toml)), (expected, explicit));
        }
        assert_eq!(
            resolve_log_filter(&startup_cli(), None),
            ("kei=info", false)
        );
    }

    #[test]
    fn startup_output_keeps_request_separate_from_hard_off_mode() {
        let toml: TomlConfig = toml::from_str("[ui]\nfriendly = false\n").unwrap();
        let mut cli = cli::Cli {
            log_level: Some(types::LogLevel::Debug),
            command: Command::Sync {
                friendly: cli::FriendlyArgs {
                    friendly: true,
                    no_friendly: false,
                },
                password: cli::PasswordArgs::default(),
                sync: cli::SyncArgs::default(),
            },
            ..startup_cli()
        };
        let output = resolve_startup_output(&cli, Some(&toml));
        assert_eq!(output.friendly_request, Some(true));
        assert_eq!(output.personality_mode, personality::Mode::Off);
        assert_eq!(output.default_filter, "kei=debug,info");

        cli.log_level = None;
        cli.command = Command::Config {
            action: cli::ConfigAction::Show,
        };
        let toml: TomlConfig = toml::from_str("[ui]\nfriendly = true\n").unwrap();
        let output = resolve_startup_output(&cli, Some(&toml));
        assert_eq!(output.friendly_request, Some(true));
        assert_eq!(output.personality_mode, personality::Mode::Off);
        assert_eq!(output.default_filter, "kei=info");
    }

    #[test]
    fn input_mode_only_allows_interactive_prompts() {
        assert!(InputMode::Interactive.can_prompt());
        assert!(!InputMode::NoInput.can_prompt());
    }

    // ── Watch-mode control flow tests ──────────────────────────────────

    use tokio_util::sync::CancellationToken;

    /// Run the watch-loop pattern and return how many cycles completed.
    async fn run_watch_loop(
        shutdown_token: &CancellationToken,
        watch_with_interval: Option<u64>,
    ) -> u32 {
        let mut cycles = 0u32;
        loop {
            if shutdown_token.is_cancelled() {
                break;
            }
            cycles += 1;
            if let Some(interval) = watch_with_interval {
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_secs(interval)) => {}
                    () = shutdown_token.cancelled() => { break; }
                }
            } else {
                break;
            }
        }
        cycles
    }

    /// The watch loop uses `tokio::select!` to make the inter-cycle sleep
    /// interruptible by a shutdown signal. Cancellation breaks out promptly
    /// despite a long interval.
    #[tokio::test]
    async fn watch_sleep_exits_promptly_on_shutdown() {
        let shutdown_token = CancellationToken::new();
        let token_clone = shutdown_token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            token_clone.cancel();
        });

        let start = std::time::Instant::now();
        let cycles = run_watch_loop(&shutdown_token, Some(3600)).await;

        assert_eq!(cycles, 1);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    /// A pre-cancelled token prevents any cycle from starting.
    #[test]
    fn watch_loop_skips_cycle_when_already_cancelled() {
        let shutdown_token = CancellationToken::new();
        shutdown_token.cancel();

        let mut cycles_started = 0u32;
        loop {
            if shutdown_token.is_cancelled() {
                break;
            }
            cycles_started += 1;
        }
        assert_eq!(cycles_started, 0);
    }

    /// When `watch_with_interval` is None the loop executes exactly once.
    #[tokio::test]
    async fn watch_loop_runs_once_without_interval() {
        let shutdown_token = CancellationToken::new();
        assert_eq!(run_watch_loop(&shutdown_token, None).await, 1);
    }

    /// Shutdown during inter-cycle sleep completes exactly one cycle.
    #[tokio::test]
    async fn watch_loop_completes_one_cycle_then_exits_on_shutdown() {
        let shutdown_token = CancellationToken::new();
        let token_clone = shutdown_token.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            token_clone.cancel();
        });
        assert_eq!(run_watch_loop(&shutdown_token, Some(3600)).await, 1);
    }
}

/// Wrappers around `pub(crate)` parser entry points so cargo-fuzz harnesses
/// in `fuzz/` can drive them through the lib instead of inlining source
/// files via `#[path]`. Gated on the `__fuzz_internals` feature; absent in
/// production builds.
///
/// Every entry point takes/returns only externally-nameable types
/// (`&[u8]`, `&str`, `serde_json::Value`) and discards typed results
/// internally so the lib's internal types stay `pub(crate)`. Don't add
/// anything here that isn't strictly needed by a fuzz target.
#[cfg(feature = "__fuzz_internals")]
#[doc(hidden)]
pub mod __fuzz;
