//! Arguments and subcommands of each kei command.

use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

/// Reject empty strings at CLI parse time.
pub(super) fn non_empty_string(s: &str) -> Result<String, String> {
    if s.is_empty() {
        Err("value must not be empty".to_string())
    } else {
        Ok(s.to_string())
    }
}

/// Strip non-digit characters and validate that the result is exactly 6 digits.
/// Accepts "123456", "123 456", "123-456", etc.
pub(crate) fn parse_2fa_code(s: &str) -> Result<String, String> {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    if digits.len() == 6 {
        Ok(digits)
    } else {
        Err("must contain exactly 6 digits".to_string())
    }
}

/// Explicit legacy-state adoption. No automatic account inference or overwrite.
#[derive(Debug, Clone, clap::Args)]
pub struct MigrateStateArgs {
    /// The older kei database file. Check that it belongs to this Apple ID first.
    #[arg(long)]
    pub legacy_db: PathBuf,
    /// Confirm that the database belongs to the Apple ID in your config
    #[arg(long, required = true)]
    pub confirm_ownership: bool,
    /// Two-factor code for the sign-in, if Apple asks for one
    #[arg(long)]
    pub code: Option<String>,
    #[command(flatten)]
    pub password: PasswordArgs,
}

/// Password arguments shared across commands that authenticate.
/// Flattened only onto commands that actually need a password (sync, login,
/// list, import-existing, password).
#[derive(Parser, Debug, Clone, Default)]
pub struct PasswordArgs {
    /// iCloud password. Other users can see it, and your shell saves it; use `kei password set` instead.
    ///
    /// --password-file and --password-command also keep the password out of
    /// sight.
    // `ICLOUD_PASSWORD` stays supported but is not advertised in help; startup
    // reads and scrubs it and `Command::inject_env_password` fills it in.
    #[arg(
        short = 'p',
        long,
        env = "ICLOUD_PASSWORD",
        hide_env = true,
        value_parser = non_empty_string
    )]
    pub password: Option<String>,

    /// Read the password from this file
    ///
    /// kei reads it each time it signs in, so a Docker secret such as
    /// /run/secrets/icloud_password works. A trailing newline is ignored.
    #[arg(long, env = "KEI_PASSWORD_FILE", conflicts_with = "password")]
    pub password_file: Option<String>,

    /// Run this command to get the password
    ///
    /// kei runs it each time it signs in, so password managers such as
    /// 1Password, Vault or pass work. Example:
    /// --password-command "op read 'op://vault/icloud/password'"
    #[arg(long, env = "KEI_PASSWORD_COMMAND", conflicts_with_all = ["password", "password_file"])]
    pub password_command: Option<String>,
}

/// Validate date syntax before startup can create support or state directories.
fn parse_created_date_argument(s: &str) -> Result<String, String> {
    crate::config::parse_created_date_filter(s).map_err(|error| error.to_string())?;
    Ok(s.to_owned())
}

/// Arguments for the sync command.
#[derive(Parser, Debug, Clone, Default)]
pub struct SyncArgs {
    /// Show what a sync would download, without downloading anything or changing your files
    #[arg(long)]
    pub dry_run: bool,

    /// Hide the progress bar
    #[arg(long)]
    pub no_progress_bar: bool,

    /// Skip photos and videos taken before this date, such as 2025-01-02
    ///
    /// A date is compared with the day the photo was taken, in the time zone
    /// where it was taken. Add a time, such as 2025-01-02T14:30:00, to compare
    /// in this computer's time zone. Same as [filters].skip_created_before.
    #[arg(long, value_parser = parse_created_date_argument)]
    pub skip_created_before: Option<String>,

    /// Skip photos and videos taken after this date, such as 2025-12-31
    ///
    /// A date is compared with the day the photo was taken, in the time zone
    /// where it was taken. Add a time, such as 2025-12-31T18:00:00, to compare
    /// in this computer's time zone. Same as [filters].skip_created_after.
    #[arg(long, value_parser = parse_created_date_argument)]
    pub skip_created_after: Option<String>,

    /// Print the paths of files a sync would download, without downloading them
    #[arg(long)]
    pub only_print_filenames: bool,

    /// After signing in, save the --password value in the system keyring or an encrypted file
    ///
    /// A password from --password-file, --password-command or the prompt is
    /// not saved. `kei password set` is the usual way to save a password.
    #[arg(long)]
    pub save_password: bool,

    /// Rewrite the metadata of every downloaded photo, without downloading again
    ///
    /// Runs once, then exits. A configured watch interval is ignored. Needs
    /// the whole library selected: all albums and unfiled photos, with no
    /// smart folders, excludes or date limits. Writes EXIF/XMP as set in
    /// [metadata]. Use with sync, not service run.
    #[arg(
        long,
        conflicts_with_all = ["dry_run", "only_print_filenames"]
    )]
    pub refresh_metadata: bool,

    /// Replace the date taken stored in each file with the date and time zone iCloud has
    ///
    /// This can overwrite what the camera recorded. Requires --refresh-metadata
    /// and "capture-date" in [metadata].embed.
    #[arg(long, requires = "refresh_metadata")]
    pub repair_capture_timestamps: bool,

    /// Retired: use reconcile --inspect-path and --confirm-damage for each damaged file.
    #[arg(
        long,
        conflicts_with_all = ["dry_run", "only_print_filenames", "refresh_metadata"]
    )]
    pub repair_truncated: bool,
}

/// Runtime-friendly output toggles.
///
/// These are deliberately not global options. They only affect `kei sync`;
/// non-sync subcommands either do no long running terminal rendering or force
/// friendly mode off.
#[derive(Parser, Debug, Clone, Default)]
pub struct FriendlyArgs {
    /// Use friendly terminal progress and summaries (default on interactive terminals)
    #[arg(
        long,
        overrides_with = "no_friendly",
        long_help = "Use the friendly progress display. \
                     It is on by default in a terminal, so this flag only overrides [ui].friendly = false. \
                     kei still uses plain log lines when output is not a terminal, under `kei service run` or \
                     systemd, in a container, with TERM=dumb, or with --no-progress-bar, --only-print-filenames, \
                     --log-level, --verbose, RUST_LOG or [report].json."
    )]
    pub friendly: bool,

    /// Use plain log lines instead of the friendly terminal display
    #[arg(
        long,
        overrides_with = "friendly",
        long_help = "Use plain log lines instead of the friendly progress display. \
                     Overrides --friendly and [ui].friendly."
    )]
    pub no_friendly: bool,
}

/// Arguments for the status command.
#[derive(Parser, Debug, Clone)]
pub struct StatusArgs {
    /// List files that failed to download, with the error
    #[arg(long)]
    pub failed: bool,

    /// List files the next sync still has to download (Owed in the summary)
    ///
    /// The list comes from the last sync, so it can include files your
    /// current settings no longer select.
    #[arg(long)]
    pub pending: bool,

    /// List downloaded files
    #[arg(long)]
    pub downloaded: bool,

    /// Show files the previous release saved that the upgrade did not take
    /// over, and temporary metadata files kei kept after it was stopped
    /// during a metadata write. They stay on disk and kei no longer tracks
    /// them.
    #[arg(long)]
    pub leftovers: bool,
}

/// Arguments for local diagnostics.
#[derive(Parser, Debug, Clone)]
pub struct DoctorArgs {
    /// Whether startup captured a direct sync password before scrubbing the environment.
    #[arg(skip)]
    pub(crate) has_env_password: bool,
    /// Retired: the sync engine no longer tracks missing parent references.
    /// Hidden from help; still accepted so it can be refused with that
    /// explanation, and so the Docker entrypoint still treats it as read-only.
    #[arg(long, hide = true)]
    pub missing_reference_inventory: bool,

    /// Emit a redacted JSON diagnostics report
    #[arg(long)]
    pub json: bool,

    /// Include live iCloud checks. The default doctor run is local-only.
    #[arg(long)]
    pub live: bool,
}

/// Arguments for a privacy-safe, offline support export.
#[derive(Parser, Debug, Clone)]
pub struct SupportExportArgs {
    /// File to write. kei never overwrites an existing file.
    #[arg(long, default_value = "kei-support.json")]
    pub output: std::path::PathBuf,
}

/// Manifest export format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ManifestFormat {
    /// Pretty-printed JSON array
    Json,
    /// CSV with one row per file
    Csv,
}

/// Arguments for the manifest command.
#[derive(Parser, Debug, Clone)]
pub struct ManifestArgs {
    /// Output format
    #[arg(long, value_enum, default_value_t = ManifestFormat::Json)]
    pub format: ManifestFormat,
}

/// Arguments for the import-existing command.
#[derive(Parser, Debug, Clone)]
pub struct ImportArgs {
    #[command(flatten)]
    pub password: PasswordArgs,

    /// Library to import; repeat for more (default: [filters].libraries, or primary)
    ///
    /// Use primary, shared, all, a library name as `kei list libraries` shows
    /// it, or !name to leave one out. Same values as [filters].libraries.
    #[arg(long = "library", value_parser = non_empty_string)]
    pub libraries: Vec<String>,

    /// Retired. Accepted with any value, or none, only so that
    /// `import-existing` can say it is no longer supported.
    #[arg(
        long,
        hide = true,
        num_args = 0..=1,
        default_missing_value = "",
        allow_negative_numbers = true
    )]
    pub recent: Option<String>,

    /// Show which files would be adopted, without changing anything
    ///
    /// Use it to check that your folder and filename settings match the files
    /// you are importing.
    #[arg(long)]
    pub dry_run: bool,

    /// Hide the progress bar
    #[arg(long)]
    pub no_progress_bar: bool,

    /// Continue when iCloud lists no photos in the selected libraries.
    ///
    /// Without this flag, import-existing stops when iCloud lists no photos
    /// and kei has no record of any, because that is often a temporary iCloud
    /// or sign-in problem. Set it if the libraries really are empty.
    #[arg(long, env = "KEI_FORCE_EMPTY")]
    pub force_empty: bool,
}

/// Arguments for the verify command.
#[derive(Parser, Debug, Clone)]
pub struct VerifyArgs {
    /// Also check each file's contents against the checksum kei recorded
    ///
    /// Files with no recorded checksum are counted separately.
    #[arg(long)]
    pub checksums: bool,
}

/// Arguments for the reconcile command.
#[derive(Parser, Debug, Clone)]
pub struct ReconcileArgs {
    #[command(subcommand)]
    pub action: Option<ReconcileAction>,
    /// List missing files without changing anything
    #[arg(long)]
    pub dry_run: bool,
    /// Print the fingerprint of one downloaded file, for use with --confirm-damage
    #[arg(long)]
    pub inspect_path: Option<PathBuf>,
    /// Mark the --inspect-path file as damaged; give the fingerprint it printed
    ///
    /// The next sync downloads it again and replaces the file, but only if it
    /// still matches that fingerprint. Other files are not touched.
    #[arg(
        long,
        value_name = "FINGERPRINT",
        requires = "inspect_path",
        conflicts_with = "dry_run"
    )]
    pub confirm_damage: Option<String>,
}

// ── New subcommand types ─────────────────────────────────────────────

/// Login subcommands.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum LoginCommand {
    /// Ask Apple to send a two-factor code to your devices
    GetCode,
    /// Enter a two-factor code without a prompt, for Docker or headless use
    #[command(
        after_help = "To keep the code out of the process list, send it on standard input or in KEI_TWO_FACTOR_CODE:\n  echo 123456 | kei login submit-code\n  KEI_TWO_FACTOR_CODE=123456 kei login submit-code"
    )]
    SubmitCode {
        /// The 6-digit two-factor code from your Apple device. Leave it out, or use `-`, to read it from standard input
        #[arg(value_parser = parse_code_input, env = "KEI_TWO_FACTOR_CODE", hide_env_values = true)]
        code: Option<CodeInput>,
    },
}

/// Where `login submit-code` gets its two-factor code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodeInput {
    /// The code as given in the argument or `KEI_TWO_FACTOR_CODE`. It is
    /// checked when the command reads it, as a code from standard input is,
    /// so a malformed one gets the same error and exit code and is never
    /// echoed.
    Given(String),
    /// Read the code from standard input: `-`, or a blank value such as an
    /// empty `KEI_TWO_FACTOR_CODE` left by a Compose file.
    Stdin,
}

fn parse_code_input(s: &str) -> Result<CodeInput, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed == "-" {
        Ok(CodeInput::Stdin)
    } else {
        Ok(CodeInput::Given(s.to_owned()))
    }
}

/// List subcommands.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ListCommand {
    /// List available albums
    Albums,
    /// List available libraries
    Libraries,
}

/// Password management actions.
#[derive(Subcommand, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordAction {
    /// Save your password from a prompt, password file or password command
    #[command(
        after_help = "Headless examples:\n  kei password --password-file <PATH> set\n  kei password --password-command <COMMAND> set"
    )]
    Set,
    /// Remove the saved password
    Clear,
    /// Show where kei keeps your saved password: keyring, encrypted-file or none
    Backend,
}

/// Reset subcommands.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ResetCommand {
    /// Start the state database over, keeping the list of saved files
    State {
        /// Skip the confirmation prompt (needed when kei cannot ask, such as in a script)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Make the next sync list the whole library again
    ///
    /// Normally a sync reads only what changed in iCloud. After this, the next
    /// sync lists every photo and video, which can take a long time on a large
    /// library. Downloaded files are kept. Without --yes, kei asks first, and
    /// stops with an error when it cannot ask.
    SyncToken {
        /// Skip the confirmation prompt (needed when kei cannot ask, such as in a script)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Dismiss the list of files the upgrade did not take over.
    ///
    /// `kei status --leftovers` lists files the previous release saved that
    /// this release does not track, and temporary metadata files kei kept.
    /// This forgets that list; the files stay on disk.
    Leftovers,
    /// Delete the saved iCloud session so the next sign-in starts from scratch
    ///
    /// The next sign-in needs your password and a two-factor code again. Your
    /// saved password and the state database are kept. Try this when
    /// two-factor codes keep failing. Without --yes, kei asks first, and stops
    /// with an error when it cannot ask.
    Session {
        /// Skip the confirmation prompt (needed when kei cannot ask, such as in a script)
        #[arg(long, short = 'y')]
        yes: bool,
    },
}

/// Config management actions.
#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum ConfigAction {
    /// Print the settings kei will use, as TOML
    Show,
    /// Create a config file by answering questions
    Setup {
        /// Where to write the config file (overrides --config)
        #[arg(short = 'o', long)]
        output: Option<String>,
    },
}

/// Arguments for `kei service run`.
///
/// Shares the reduced runtime [`SyncArgs`] with `kei sync`, but omits
/// friendly-mode toggles because service mode forces friendly output off.
#[derive(Args, Debug, Clone)]
pub struct ServiceRunArgs {
    #[command(flatten)]
    pub password: PasswordArgs,

    #[command(flatten)]
    pub sync: SyncArgs,
}

/// Subcommands under `kei service`.
#[derive(Subcommand, Debug, Clone)]
pub enum ServiceAction {
    /// Keep kei running and syncing on a schedule
    ///
    /// Start it from systemd, launchd, Task Scheduler or Docker, or run it
    /// directly to test. Works like `kei sync`, but keeps running and syncs
    /// once a day unless [watch].interval is set.
    Run(Box<ServiceRunArgs>),
}

impl FriendlyArgs {
    /// User-stated friendly-mode preference, distilled from the
    /// `--friendly` / `--no-friendly` pair. `Some(true)` and `Some(false)` are
    /// explicit user requests; `None` means neither flag was set.
    #[must_use]
    pub fn request(&self) -> Option<bool> {
        if self.no_friendly {
            Some(false)
        } else if self.friendly {
            Some(true)
        } else {
            None
        }
    }
}

/// Retired legacy file trust command. Existing trust records are retained.
#[derive(Debug, Clone, clap::Args)]
pub struct TrustedLegacyArgs {
    #[command(subcommand)]
    pub action: TrustedLegacyAction,
}
#[derive(Debug, Clone, clap::Subcommand)]
pub enum TrustedLegacyAction {
    /// Retired: run `kei sync` instead. Nothing is changed.
    Plan {
        #[arg(long)]
        library: String,
        #[arg(long)]
        output: std::path::PathBuf,
    },
    /// Retired: run `kei sync` instead. Nothing is changed.
    Apply {
        #[arg(long)]
        plan: std::path::PathBuf,
    },
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum ReconcileAction {
    /// Retired: run `kei sync` instead. Nothing is changed.
    TrustLegacyFiles(TrustedLegacyArgs),
}
