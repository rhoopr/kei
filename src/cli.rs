use crate::types::LogLevel;
use clap::{FromArgMatches, Parser, Subcommand};
use std::ffi::{OsStr, OsString};
use std::path::Path;

mod args;

use self::args::non_empty_string;
pub(crate) use self::args::parse_2fa_code;
pub use self::args::{
    CodeInput, ConfigAction, DoctorArgs, FriendlyArgs, ImportArgs, ListCommand, LoginCommand,
    ManifestArgs, ManifestFormat, MigrateStateArgs, PasswordAction, PasswordArgs, ReconcileArgs,
    ResetCommand, ServiceAction, ServiceRunArgs, StatusArgs, SupportExportArgs, SyncArgs,
    VerifyArgs,
};

pub(crate) fn command_for_config(command: &str, config: Option<&Path>) -> String {
    let Some(path) = config else {
        return format!("kei {command}");
    };
    let path = path.to_string_lossy();
    #[cfg(windows)]
    let quoted = path.replace('\'', "''"); // PowerShell literal string
    #[cfg(not(windows))]
    let quoted = path.replace('\'', "'\\''");
    format!("kei --config '{quoted}' {command}")
}

pub(crate) fn two_factor_instructions(config: Option<&Path>) -> String {
    format!(
        "Run `{}`, then `{}`.",
        command_for_config("login get-code", config),
        command_for_config("login submit-code <CODE>", config)
    )
}

/// Subcommands for kei.
#[allow(
    clippy::large_enum_variant,
    reason = "parsed once at startup; boxing flattened clap args would add command plumbing without runtime benefit"
)]
#[derive(Subcommand, Debug, Clone)]
pub enum Command {
    /// Download photos from iCloud
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#sync"
    )]
    Sync {
        #[command(flatten)]
        friendly: FriendlyArgs,

        #[command(flatten)]
        password: PasswordArgs,

        #[command(flatten)]
        sync: SyncArgs,
    },

    /// Sign in to iCloud and save the session for later runs
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#login"
    )]
    Login {
        #[command(flatten)]
        password: PasswordArgs,

        #[command(subcommand)]
        subcommand: Option<LoginCommand>,
    },

    /// List available albums or libraries
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#list"
    )]
    List {
        #[command(flatten)]
        password: PasswordArgs,

        /// Library whose albums to list; repeat for more (default: every library)
        ///
        /// Use primary, shared, a library name as `kei list libraries` shows
        /// it, or !name to leave one out. Same values as [filters].libraries.
        /// Only `kei list albums` uses it; `kei list libraries` always lists
        /// every library on the account.
        #[arg(long = "library", env = "KEI_LIBRARY", value_parser = non_empty_string)]
        libraries: Vec<String>,

        #[command(subcommand)]
        what: ListCommand,
    },

    /// Save or remove your iCloud password (system keyring or encrypted file)
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#password"
    )]
    Password {
        #[command(flatten)]
        password: PasswordArgs,

        #[command(subcommand)]
        action: PasswordAction,
    },

    /// Start over the state database, library listing or saved iCloud session
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#reset"
    )]
    Reset {
        #[command(subcommand)]
        what: ResetCommand,
    },

    /// Use a state database from an older kei version for this account
    ///
    /// kei signs in to iCloud first to check the account. It never overwrites
    /// an existing database.
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/account-state-migration.md"
    )]
    MigrateState(MigrateStateArgs),

    /// Show or create the config file
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#config"
    )]
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Show sync status and database summary
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#status"
    )]
    Status(StatusArgs),

    /// Run redacted local diagnostics for support
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#doctor"
    )]
    Doctor(DoctorArgs),

    /// Save a support file for bug reports, with private details removed
    ///
    /// Works offline: it does not sign in, scan or repair anything.
    #[command(
        after_help = "Read the file before you attach it to a bug report. kei never uploads it. If some information is missing, the file says so. You do not need to run a sync first.\n\nDocumentation: https://github.com/rhoopr/kei/blob/main/docs/support-export.md"
    )]
    SupportExport(SupportExportArgs),

    /// List every file kei tracks, as JSON or CSV, without contacting iCloud
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/manifest.md"
    )]
    Manifest(ManifestArgs),

    /// Adopt photos already in your download folder so sync does not download them again
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#import-existing"
    )]
    ImportExisting(ImportArgs),

    /// Verify downloaded files exist and optionally check checksums
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#verify"
    )]
    Verify(VerifyArgs),

    /// Find missing files and queue them to download again on the next sync.
    ///
    /// After [download].directory changes, it also makes the new folder the
    /// download folder. Files there that differ from what kei saved are kept
    /// and counted as locally modified.
    ///
    /// Also inspects one file (--inspect-path) and, once you confirm it is
    /// damaged (--confirm-damage), queues it to be replaced on the next sync.
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/commands.md#reconcile"
    )]
    Reconcile(ReconcileArgs),

    /// Run kei in the background under systemd, launchd, Task Scheduler or Docker
    #[command(
        after_help = "Documentation: https://github.com/rhoopr/kei/blob/main/docs/background-sync.md"
    )]
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
}

#[derive(Parser, Debug)]
#[command(
    name = "kei",
    about = "kei: photo sync engine",
    version,
    subcommand_required = true,
    arg_required_else_help = true,
    after_help = "Getting started:\n  \
        kei config setup     Create your config file\n  \
        kei sync             Download your photos\n\n\
        Common:\n  \
        kei status           See what has been downloaded\n  \
        kei login            Sign in to iCloud\n  \
        kei list albums      List your albums\n\n\
        Advanced:\n  \
        kei service run      Keep syncing in the background\n  \
        kei verify           Check downloaded files\n  \
        kei import-existing  Adopt photos you already downloaded\n\n\
        Documentation: https://github.com/rhoopr/kei/blob/main/docs/README.md\n\
        Support and issues: https://github.com/rhoopr/kei/issues"
)]
pub struct Cli {
    // ── Global options ──────────────────────────────────────────────
    /// Log level
    #[arg(long, value_enum, global = true, env = "KEI_LOG_LEVEL")]
    pub log_level: Option<LogLevel>,

    /// Show plain INFO log lines instead of the friendly terminal display (same as --log-level info)
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,

    /// Path to the config file
    ///
    /// Default: kei/config.toml under $XDG_CONFIG_HOME when that is an
    /// absolute path, else ~/.config/kei/config.toml. If only ~/.config/kei
    /// exists, kei keeps using it. If both folders exist, kei stops until you
    /// pass --config and set data_dir (or KEI_DATA_DIR). If the default file
    /// is missing and /config/config.toml exists, as in the Docker image, kei
    /// uses that.
    #[arg(long, global = true, env = "KEI_CONFIG")]
    pub config: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// User-stated friendly-mode preference, distilled from the
    /// `--friendly` / `--no-friendly` pair. `Some(true)` and `Some(false)` are explicit user requests
    /// that override the TOML and the auto-detected default; `None` means
    /// neither flag was set, so the resolution chain falls through to TOML
    /// then to the default-on-for-TTY policy.
    ///
    /// Clap's `overrides_with` makes the two flags mutually exclusive at the
    /// argument level: when both appear, the last one wins, so the
    /// post-parse state has at most one of `friendly` / `no_friendly` set.
    #[must_use]
    pub fn friendly_request(&self) -> Option<bool> {
        match &self.command {
            Command::Sync { friendly, .. } => friendly.request(),
            _ => None,
        }
    }
}

/// Rendered CLI parse failure with a concrete process exit code.
#[derive(Debug)]
pub struct ParseCliError {
    rendered: String,
    exit_code: i32,
    use_stderr: bool,
}

impl ParseCliError {
    #[must_use]
    pub fn rendered(&self) -> &str {
        &self.rendered
    }

    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        self.exit_code
    }

    #[must_use]
    pub const fn use_stderr(&self) -> bool {
        self.use_stderr
    }
}

impl std::fmt::Display for ParseCliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.rendered)
    }
}

impl std::error::Error for ParseCliError {}

fn command_context_from_argv(argv: &[OsString]) -> Option<&str> {
    let command = <Cli as clap::CommandFactory>::command();
    argv.iter()
        .skip(1)
        .filter_map(|token| token.to_str())
        .find(|token| command.find_subcommand(token).is_some())
}

fn should_append_removed_sync_surface_hint(argv: &[OsString], err: &clap::Error) -> bool {
    if err.kind() != clap::error::ErrorKind::UnknownArgument {
        return false;
    }

    match command_context_from_argv(argv) {
        None | Some("sync") | Some("import-existing") => true,
        Some("service") => argv
            .iter()
            .skip(1)
            .skip_while(|token| *token != OsStr::new("service"))
            .skip(1)
            .any(|token| token == OsStr::new("run")),
        Some(_) => false,
    }
}

fn with_removed_sync_surface_hint(message: String, command: Option<&str>) -> String {
    if message.contains("--retry-failed") {
        return format!(
            "{message}\n\nnote: --retry-failed is retired. Run `kei sync`; it retries failed downloads along with new work. Nothing was changed."
        );
    }
    if command == Some("import-existing") && message.contains("'--strict'") {
        return format!(
            "{message}\n\nnote: strict import is no longer supported. Run import-existing without --strict and remove the [import] section from config.toml. import-existing adopts files only at their planned paths with the expected size. Configuration was not changed."
        );
    }
    if message.contains("--recent") {
        return format!(
            "{message}\n\nnote: sync count selection is no longer supported. Remove --recent and --recent-scope, and remove recent/recent_scope from [filters]. To bound sync, set a fixed YYYY-MM-DD with --skip-created-before/--skip-created-after or [filters].skip_created_before/skip_created_after. Configuration was not changed."
        );
    }
    format!(
        "{message}\n\nnote: v0.20 removed durable sync CLI flags. Put persistent sync settings in config.toml instead.\n      See {}",
        crate::upgrade_hints::V020_MIGRATION_URL
    )
}

/// Guidance for the service-management commands removed in v0.30.0.
///
/// Clap would report these as an unrecognized subcommand. kei replaces that
/// message so an old unit, script or habit gets a pointer to the supervisor
/// that now owns the job. The exit status stays clap's usage-error code, the
/// same as for removed flags.
fn removed_service_command_message(argv: &[OsString], err: &clap::Error) -> Option<String> {
    use clap::error::{ContextKind, ContextValue, ErrorKind};

    if err.kind() != ErrorKind::InvalidSubcommand {
        return None;
    }
    let Some(ContextValue::String(invalid)) = err.get(ContextKind::InvalidSubcommand) else {
        return None;
    };
    let command = <Cli as clap::CommandFactory>::command();
    // The first token that is either a known command or the refused one tells
    // whether the refused name was given at the top level or under `service`.
    let parent = argv
        .iter()
        .skip(1)
        .filter_map(|token| token.to_str())
        .find(|token| *token == invalid || command.find_subcommand(token).is_some())
        .filter(|token| *token != invalid);
    let (removed, guidance) = match (parent, invalid.as_str()) {
        (None, "install") => (
            "kei install",
            "kei no longer installs services. Run `kei service run --config /path/to/config.toml` from systemd, launchd, Task Scheduler or Docker instead. A service that an earlier `kei install` set up on Linux or macOS keeps working. On Windows it no longer starts: remove it with `sc.exe delete com.rhoopr.kei` and set up a scheduled task.",
        ),
        (None, "uninstall") => (
            "kei uninstall",
            "kei no longer removes services. The guide below lists the commands that remove a service an earlier `kei install` set up, and the files that `kei uninstall --purge` used to delete.",
        ),
        (Some("service"), "status") => (
            "kei service status",
            "Ask the program that runs kei instead, for example `systemctl --user status kei`, `launchctl print gui/$(id -u)/com.rhoopr.kei`, Task Scheduler or `docker compose ps`. `kei status` still shows the backup.",
        ),
        _ => return None,
    };
    Some(format!(
        "error: `{removed}` was removed in v0.30.0. Nothing was changed.\n\n{guidance}\n\nSee {}\n",
        crate::upgrade_hints::BACKGROUND_SYNC_URL
    ))
}

/// Classify the Docker launch before any volume ownership initialization.
/// Clap still consumes option values, so a value named `support-export` cannot
/// masquerade as the command. Partial export arguments must also avoid repair.
/// The commands removed in v0.30.0 only print guidance, so they never repair
/// volumes either.
#[must_use]
pub(crate) fn is_early_read_only_invocation<I, T>(itr: I) -> bool
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    fn query_command(command: clap::Command) -> clap::Command {
        command
            .disable_help_flag(true)
            .disable_version_flag(true)
            .disable_help_subcommand(true)
            .arg(
                clap::Arg::new("entrypoint_help")
                    .long("help")
                    .short('h')
                    .action(clap::ArgAction::SetTrue),
            )
            .arg(
                clap::Arg::new("entrypoint_version")
                    .long("version")
                    .short('V')
                    .action(clap::ArgAction::SetTrue),
            )
            .mut_args(|argument| argument.env(None::<&str>))
            .mut_subcommands(query_command)
    }
    // Derive help from the same tree rather than guessing from tokens or
    // rendering help. Discard captured env bindings so invalid configuration
    // or credential environment cannot alter this argv decision.
    let argv: Vec<OsString> = itr.into_iter().map(Into::into).collect();
    let command = query_command(<Cli as clap::CommandFactory>::command());
    let help = clap::Command::new("help").subcommands(command.get_subcommands().cloned());
    let command = command.subcommand(help);
    if let Err(err) = command.clone().try_get_matches_from(&argv)
        && removed_service_command_message(&argv, &err).is_some()
    {
        return true;
    }
    command
        .ignore_errors(true)
        .try_get_matches_from(&argv)
        .is_ok_and(|matches| {
            matches.subcommand_name() == Some("support-export")
                || matches
                    .subcommand_matches("doctor")
                    .is_some_and(|doctor| doctor.get_flag("missing_reference_inventory"))
                || matches
                    .subcommand_matches("help")
                    .is_some_and(|help| help.subcommand_name() == Some("support-export"))
        })
}

/// Parse CLI arguments and render migration hints for removed sync flags.
pub fn parse_cli_with_sources<I, T>(itr: I) -> Result<Cli, ParseCliError>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let argv: Vec<OsString> = itr.into_iter().map(Into::into).collect();
    let cmd = <Cli as clap::CommandFactory>::command();
    let matches = cmd
        .try_get_matches_from(&argv)
        .map_err(|err| ParseCliError {
            rendered: if let Some(message) = removed_service_command_message(&argv, &err) {
                message
            } else if should_append_removed_sync_surface_hint(&argv, &err) {
                with_removed_sync_surface_hint(err.to_string(), command_context_from_argv(&argv))
            } else {
                err.to_string()
            },
            exit_code: err.exit_code(),
            use_stderr: err.use_stderr(),
        })?;
    let cli = Cli::from_arg_matches(&matches).map_err(|err| ParseCliError {
        rendered: err.to_string(),
        exit_code: err.exit_code(),
        use_stderr: err.use_stderr(),
    })?;
    Ok(cli)
}

impl Command {
    /// Inject the `ICLOUD_PASSWORD` value captured before `Cli::parse()`.
    ///
    /// The env var is removed from the process environment for security
    /// (prevents leaking via `/proc/*/environ`), but clap's `env` attribute
    /// never sees it. This method restores it into whichever `PasswordArgs`
    /// the active command carries.
    pub fn inject_env_password(&mut self, env_password: Option<String>) {
        let Some(pw) = env_password else { return };
        if let Self::Doctor(doctor) = self {
            doctor.has_env_password = true;
            return;
        }
        // An explicit `--password-file` or `--password-command` wins over
        // the ambient environment variable, as clap's conflict rules imply.
        if let Some(args) = self.password_args_mut()
            && args.password.is_none()
            && args.password_file.is_none()
            && args.password_command.is_none()
        {
            args.password = Some(pw);
        }
    }

    /// Return a mutable reference to the command's `PasswordArgs`, if any.
    fn password_args_mut(&mut self) -> Option<&mut PasswordArgs> {
        match self {
            Self::Sync { password, .. }
            | Self::Login { password, .. }
            | Self::List { password, .. }
            | Self::Password { password, .. } => Some(password),
            Self::ImportExisting(args) => Some(&mut args.password),
            Self::MigrateState(args) => Some(&mut args.password),
            Self::Service {
                action: ServiceAction::Run(args),
            } => Some(&mut args.password),
            Self::Reset { .. }
            | Self::Config { .. }
            | Self::Status(_)
            | Self::Doctor(_)
            | Self::SupportExport(_)
            | Self::Manifest(_)
            | Self::Verify(_)
            | Self::Reconcile(_) => None,
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::multiple_unsafe_ops_per_block,
    clippy::undocumented_unsafe_blocks,
    reason = "env var ops in tests are sequenced under a mutex — splitting/documenting adds noise"
)]
mod tests;

#[cfg(test)]
mod read_only_entrypoint_tests {
    #[test]
    fn missing_reference_inventory_query_handles_partial_and_help_arguments() {
        for arguments in [
            vec![
                "kei",
                "doctor",
                "--live",
                "--json",
                "--missing-reference-inventory",
            ],
            vec!["kei", "doctor", "--missing-reference-inventory"],
            vec!["kei", "doctor", "--missing-reference-inventory", "--help"],
            vec!["kei", "doctor", "--help", "--missing-reference-inventory"],
        ] {
            assert!(super::is_early_read_only_invocation(arguments));
        }
        for arguments in [
            vec!["kei", "doctor", "--live", "--json"],
            vec!["kei", "--config", "doctor", "status"],
            vec!["kei", "sync"],
        ] {
            assert!(!super::is_early_read_only_invocation(arguments));
        }
    }

    #[test]
    fn removed_service_commands_skip_volume_repair() {
        for arguments in [
            vec!["kei", "install"],
            vec!["kei", "install", "--user", "--dry-run"],
            vec!["kei", "install", "--system"],
            vec!["kei", "install", "--help"],
            vec!["kei", "--config", "/config/config.toml", "install"],
            vec!["kei", "uninstall"],
            vec!["kei", "uninstall", "--purge"],
            vec!["kei", "service", "status"],
            vec!["kei", "--log-level", "debug", "service", "status"],
        ] {
            assert!(
                super::is_early_read_only_invocation(arguments.clone()),
                "{arguments:?}"
            );
        }
        for arguments in [
            vec!["kei", "service", "run"],
            vec!["kei", "service", "run", "--config", "/config/config.toml"],
            vec!["kei", "--config", "install", "sync"],
            vec!["kei", "service", "install"],
            vec!["kei", "instal"],
            vec!["kei", "status"],
        ] {
            assert!(
                !super::is_early_read_only_invocation(arguments.clone()),
                "{arguments:?}"
            );
        }
    }
}
