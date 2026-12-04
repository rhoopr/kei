#![allow(
    clippy::print_stdout,
    reason = "interactive setup wizard whose purpose is to drive a stdout dialogue"
)]

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use console::Style;
use dialoguer::{Confirm, Input, MultiSelect, Password, Select};
use indicatif::ProgressBar;
use secrecy::ExposeSecret;

use crate::config::{
    MediaExclusion, MetadataFields, TomlAuth, TomlConfig, TomlDownload, TomlFilters, TomlMetadata,
    TomlNotifications, TomlPhotos, TomlWatch,
};
use crate::credential::{CredentialBackend, CredentialStore};
use crate::types::{Domain, FileMatchPolicy, LivePhotoMovFilenamePolicy, LogLevel};

/// Result of the setup wizard — either the user wants to sync now or just exit.
#[derive(Debug)]
pub(crate) enum SetupResult {
    /// User chose to sync now with the config written at this path.
    SyncNow { config_path: PathBuf },
    /// User chose not to sync now (or cancelled).
    Done,
}

/// Collected answers from the interactive setup wizard.
#[derive(Debug)]
struct SetupAnswers {
    /// Stored in kei's credential store when `secret_source` is
    /// [`SetupSecretSource::CredentialStore`]; never written to the config.
    password: secrecy::SecretString,
    secret_source: SetupSecretSource,
    /// The config file's settings. Every question writes its answer here.
    config: TomlConfig,
}

impl Default for SetupAnswers {
    fn default() -> Self {
        Self {
            password: secrecy::SecretString::from(String::new()),
            secret_source: SetupSecretSource::CredentialStore,
            config: TomlConfig {
                config_version: Some(crate::config::CONFIG_VERSION),
                auth: Some(TomlAuth::default()),
                download: Some(TomlDownload {
                    directory: Some("~/Photos/iCloud".to_string()),
                    ..TomlDownload::default()
                }),
                filters: Some(TomlFilters {
                    libraries: Some(vec!["all".to_string()]),
                    exclude: Some(Vec::new()),
                    ..TomlFilters::default()
                }),
                metadata: Some(TomlMetadata {
                    embed: Some(standard_embedded_fields().to_list()),
                    sidecar: Some(Vec::new()),
                    ..TomlMetadata::default()
                }),
                ..TomlConfig::default()
            },
        }
    }
}

impl SetupAnswers {
    fn auth(&mut self) -> &mut TomlAuth {
        self.config.auth.get_or_insert_with(TomlAuth::default)
    }

    fn download(&mut self) -> &mut TomlDownload {
        self.config
            .download
            .get_or_insert_with(TomlDownload::default)
    }

    fn filters(&mut self) -> &mut TomlFilters {
        self.config.filters.get_or_insert_with(TomlFilters::default)
    }

    fn photos(&mut self) -> &mut TomlPhotos {
        self.config.photos.get_or_insert_with(TomlPhotos::default)
    }

    fn watch(&mut self) -> &mut TomlWatch {
        self.config.watch.get_or_insert_with(TomlWatch::default)
    }

    fn metadata(&mut self) -> &mut TomlMetadata {
        self.config
            .metadata
            .get_or_insert_with(TomlMetadata::default)
    }

    fn username(&self) -> &str {
        self.config
            .auth
            .as_ref()
            .and_then(|a| a.username.as_deref())
            .unwrap_or_default()
    }

    fn domain(&self) -> Domain {
        self.config
            .auth
            .as_ref()
            .and_then(|a| a.domain)
            .unwrap_or(Domain::Com)
    }

    fn file_filters(&self) -> TomlFilters {
        self.config.filters.clone().unwrap_or_default()
    }

    fn watch_interval(&self) -> Option<u64> {
        self.config.watch.as_ref().and_then(|w| w.interval)
    }

    /// The config file setup writes: the answers, with the password file or
    /// command when one was chosen.
    fn file_config(&self) -> TomlConfig {
        let mut config = self.config.clone();
        let auth = config.auth.get_or_insert_with(TomlAuth::default);
        auth.password = None;
        (auth.password_file, auth.password_command) = match &self.secret_source {
            SetupSecretSource::CredentialStore => (None, None),
            SetupSecretSource::PasswordFile(path) => (Some(path.clone()), None),
            SetupSecretSource::PasswordCommand(command) => (None, Some(command.clone())),
        };
        config
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SetupSecretSource {
    CredentialStore,
    PasswordFile(String),
    PasswordCommand(String),
}

impl SetupSecretSource {
    fn needs_password_prompt(&self) -> bool {
        matches!(self, Self::CredentialStore)
    }
}

#[derive(Debug)]
struct SetupWriteResult {
    credential_backend: Option<CredentialBackend>,
}

// ── Delight helpers ──────────────────────────────────────────────

/// Print a dimmed section divider for visual structure between wizard steps.
/// Run `f` with a ticking spinner showing `msg`. Clears the spinner when done.
fn spinner_for<R>(msg: &'static str, f: impl FnOnce() -> R) -> R {
    let spinner = ProgressBar::new_spinner();
    spinner.set_message(msg);
    spinner.enable_steady_tick(std::time::Duration::from_millis(80));
    let result = f();
    spinner.finish_and_clear();
    result
}

fn section_header(text: &str) {
    let dim = Style::new().dim();
    println!();
    println!("{}", dim.apply_to(format!("  ── {text} ──")));
}

/// Print a line prefixed with a green bold checkmark.
fn check(text: &str) {
    let mark = Style::new().green().bold();
    println!("{} {text}", mark.apply_to("✓"));
}

/// Dim every comment line in a generated TOML string so the active
/// keys stand out. Returns a new String with ANSI escapes injected.
fn dim_comments(toml: &str) -> String {
    let dim = Style::new().dim();
    toml.lines()
        .map(|line| {
            if line.trim_start().starts_with('#') {
                dim.apply_to(line).to_string()
            } else if line.trim_start().starts_with('[') {
                Style::new().cyan().bold().apply_to(line).to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn print_toml_preview(toml_content: &str) {
    println!();
    println!("───────────────────────────────────────────────────────");
    print!("{}", dim_comments(toml_content));
    println!("───────────────────────────────────────────────────────");
    println!();
}

pub(crate) fn run_setup(
    config_path: &Path,
    input_mode: crate::InputMode,
) -> anyhow::Result<SetupResult> {
    if !input_mode.can_prompt() {
        bail!(
            "kei config setup needs an interactive terminal. Run it in a terminal, or write the config file yourself (see https://github.com/rhoopr/kei/wiki/Config)."
        );
    }

    println!();
    println!("Hey! Let's get kei set up.");
    println!();
    println!("For specific albums, have their exact, case-sensitive names ready.");
    if config_path.is_file() {
        println!(
            "To look them up first, use `{}`.",
            crate::cli::command_for_config("list albums", Some(config_path))
        );
    } else {
        println!("For a new account, look up album names in Photos before continuing.");
    }
    println!("If you quit before the last step, nothing is saved.");
    println!();

    // Check for existing config
    if config_path.exists() && !check_overwrite(config_path)? {
        println!("Setup cancelled.");
        return Ok(SetupResult::Done);
    }

    let mut answers = SetupAnswers::default();

    // Step 1: Account
    section_header("Account");
    ask_account_identity(&mut answers)?;
    check(&format!("Glad you're here, {}.", answers.username()));

    // Step 2: Secrets
    section_header("Secrets");
    ask_secret_source(&mut answers)?;
    if answers.secret_source.needs_password_prompt() {
        ask_account_password(&mut answers)?;
    }

    // Step 3: Where to save
    section_header("Where to save");
    ask_destination(&mut answers)?;

    // Step 4: What to download
    section_header("What to sync");
    ask_what_to_download(&mut answers)?;
    if answers.file_filters().albums.is_some() {
        check("Keeping it focused.");
    }

    // Step 5: Media types
    section_header("Media types");
    ask_media_types(&mut answers)?;

    // Step 7: Date range
    section_header("Date range");
    ask_date_range(&mut answers)?;

    // Step 8: Running mode
    section_header("Running mode");
    ask_running_mode(&mut answers)?;
    if answers.watch_interval().is_some() {
        check("Watch interval selected. Setup does not set up background sync.");
    }

    // Step 9: Extras
    section_header("Extras");
    ask_extras(&mut answers)?;

    apply_library_scoped_templates_for_all_libraries(&mut answers);

    // Generate TOML with a brief spinner so the user sees something happening,
    // and check it the way a sync will read it before showing it.
    let toml_content = spinner_for("Building your config...", || {
        generate_toml(&answers).and_then(|text| {
            check_generated(&text, config_path)?;
            Ok(text)
        })
    })
    .context("kei would refuse this config, so nothing was written. Run setup again with a different answer")?;
    check("All done.");
    println!();

    // The Select offers "Show again" so users on small terminals can
    // re-read the config after it scrolled past.
    let line_count = toml_content.lines().count();
    print_toml_preview(&toml_content);
    loop {
        let action_items = [
            format!("Write to {}", config_path.display()),
            format!("Show full configuration again ({line_count} lines)"),
            "Cancel and exit without writing".to_string(),
        ];
        let action = Select::new()
            .with_prompt("Look good?")
            .items(&action_items)
            .default(0)
            .interact()?;
        match action {
            0 => break,
            1 => print_toml_preview(&toml_content),
            _ => {
                println!("Setup cancelled.");
                return Ok(SetupResult::Done);
            }
        }
    }

    // Write files with a spinner for visual closure.
    let write_result = spinner_for("Writing your config...", || {
        write_setup_files(config_path, &toml_content, &answers)
    })?;

    check("Config saved.");
    println!();
    println!("  Config  →  {}", config_path.display());
    for line in secret_summary_lines(&answers, &write_result, Some(config_path)) {
        println!("{line}");
    }
    println!();
    let bold = Style::new().bold();
    for line in summary_lines(&answers.config) {
        println!("{line}");
    }
    println!("  Setup has not signed in to iCloud or started a sync.");
    if answers.watch_interval().is_some() {
        println!();
        println!("{}", background_sync_hint(config_path, &bold));
    }
    println!();

    // Offer to sync now
    let sync_now = Confirm::new()
        .with_prompt("Want to kick off your first sync right now?")
        .default(false)
        .interact()?;

    if sync_now {
        Ok(SetupResult::SyncNow {
            config_path: config_path.to_path_buf(),
        })
    } else {
        println!();
        println!("No rush. When you're ready:");
        println!();
        println!(
            "  {}",
            crate::cli::command_for_config("sync", Some(config_path))
        );
        println!();
        Ok(SetupResult::Done)
    }
}

/// How to keep a watch-mode config running after setup. kei leaves the
/// supervisor to the user, so setup names the command and links the guide.
fn background_sync_hint(config_path: &Path, bold: &Style) -> String {
    format!(
        "  To run continuously in the background, start {} from systemd, launchd, Task Scheduler or Docker.\n  See {}",
        bold.apply_to(crate::cli::command_for_config(
            "service run",
            Some(config_path)
        )),
        crate::upgrade_hints::BACKGROUND_SYNC_URL
    )
}

/// What the written config selects, for the closing summary.
fn summary_lines(config: &TomlConfig) -> Vec<String> {
    let filters = config.filters.clone().unwrap_or_default();
    let list = |values: &Option<Vec<String>>, default: &str| {
        values
            .as_ref()
            .filter(|v| !v.is_empty())
            .map_or_else(|| default.to_string(), |v| v.join(", "))
    };
    let mut lines = vec![
        format!(
            "  Destination: {}",
            config
                .download
                .as_ref()
                .and_then(|d| d.directory.as_deref())
                .unwrap_or_default()
        ),
        format!(
            "  Libraries: {}; albums: {}; include unfiled: {}",
            list(&filters.libraries, "primary"),
            list(&filters.albums, "all"),
            filters.unfiled.unwrap_or(crate::config::unfiled_default())
        ),
        format!(
            "  Capture dates: {} through {}",
            filters
                .skip_created_before
                .as_deref()
                .unwrap_or("no lower limit"),
            filters
                .skip_created_after
                .as_deref()
                .unwrap_or("no upper limit")
        ),
    ];
    if let Some(smart_folders) = filters.smart_folders.as_ref().filter(|v| !v.is_empty()) {
        lines.push(format!("  Smart folders: {}", smart_folders.join(", ")));
    }
    if let Some(exclude) = filters.exclude.as_ref().filter(|v| !v.is_empty()) {
        lines.push(format!(
            "  Excluded media: {}",
            exclude
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    lines
}

fn apply_library_scoped_templates_for_all_libraries(answers: &mut SetupAnswers) {
    if answers.file_filters().libraries.as_deref() != Some(&["all".to_string()][..]) {
        return;
    }
    let download = answers.download();
    download.folder_structure = Some(library_template_or_default(
        download.folder_structure.as_deref(),
        crate::config::DEFAULT_FOLDER_STRUCTURE,
    ));
}

fn ensure_library_token(template: &str) -> String {
    if template.contains("{library}") {
        return template.to_string();
    }
    if template.is_empty() {
        return "{library}".to_string();
    }
    format!("{{library}}/{template}")
}

fn library_template_or_default(template: Option<&str>, default: &str) -> String {
    ensure_library_token(template.unwrap_or(default))
}

fn write_setup_files(
    config_path: &Path,
    toml_content: &str,
    answers: &SetupAnswers,
) -> anyhow::Result<SetupWriteResult> {
    write_setup_files_with_store(
        config_path,
        toml_content,
        answers,
        std::env::var("KEI_DATA_DIR").ok().as_deref(),
        |username, config_dir, pw| {
            CredentialStore::new(username, config_dir, answers.domain().as_str()).store(pw)
        },
    )
}

fn write_setup_files_with_store(
    config_path: &Path,
    toml_content: &str,
    answers: &SetupAnswers,
    env_data_dir: Option<&str>,
    store_password: impl FnOnce(&str, &Path, &str) -> anyhow::Result<CredentialBackend>,
) -> anyhow::Result<SetupWriteResult> {
    let config_dir = credential_store_dir(answers, env_data_dir)?;
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Could not create directory {}", parent.display()))?;
    }

    let credential_backend = match &answers.secret_source {
        SetupSecretSource::CredentialStore => Some(store_password(
            answers.username(),
            &config_dir,
            answers.password.expose_secret(),
        )?),
        SetupSecretSource::PasswordFile(_) | SetupSecretSource::PasswordCommand(_) => None,
    };
    crate::config::write_config_file(
        config_path,
        toml_content,
        crate::config::ConfigWrite::Replace,
    )?;

    Ok(SetupWriteResult { credential_backend })
}

fn credential_store_dir(
    answers: &SetupAnswers,
    env_data_dir: Option<&str>,
) -> anyhow::Result<PathBuf> {
    crate::config::resolve_data_dir(env_data_dir, answers.config.data_dir.as_deref())
}

fn secret_summary_lines(
    answers: &SetupAnswers,
    write_result: &SetupWriteResult,
    config: Option<&Path>,
) -> Vec<String> {
    match &answers.secret_source {
        SetupSecretSource::CredentialStore => {
            let backend = write_result
                .credential_backend
                .map(CredentialBackend::as_str)
                .unwrap_or("credential-store");
            vec![
                format!("  Secrets →  {backend} backend"),
                format!(
                    "             Use `{}` to check it or `{}` to change it.",
                    crate::cli::command_for_config("password backend", config),
                    crate::cli::command_for_config("password set", config)
                ),
            ]
        }
        SetupSecretSource::PasswordFile(path) => {
            vec![format!(
                "  Secrets →  password file: {path} (access not checked; run doctor on the sync host)"
            )]
        }
        SetupSecretSource::PasswordCommand(_) => {
            vec!["  Secrets →  password command from config (not executed)".to_string()]
        }
    }
}

fn check_overwrite(path: &Path) -> anyhow::Result<bool> {
    Confirm::new()
        .with_prompt(format!("{} already exists. Overwrite?", path.display()))
        .default(false)
        .interact()
        .map_err(Into::into)
}

// ── Step 1: Account ────────────────────────────────────────────────

fn ask_account_identity(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    let username: String = Input::new()
        .with_prompt("Apple ID email")
        .validate_with(|input: &String| {
            if input.contains('@') && input.contains('.') {
                Ok(())
            } else {
                Err("Please enter a valid email address")
            }
        })
        .interact_text()?;
    answers.auth().username = Some(username);

    println!();
    let region_items = ["iCloud.com", "iCloud.com.cn (China)"];
    let region = Select::new()
        .with_prompt("iCloud region")
        .items(region_items)
        .default(0)
        .interact()?;

    answers.auth().domain = match region {
        1 => Some(Domain::Cn),
        _ => None, // com is the default, no need to write it
    };

    Ok(())
}

fn ask_account_password(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    // `with_confirmation` re-prompts on mismatch in-place, so a typo costs
    // one extra round, not a broken config that fails the next sync.
    answers.password = secrecy::SecretString::from(
        Password::new()
            .with_prompt("iCloud password")
            .with_confirmation(
                "Re-enter password to confirm",
                "Passwords didn't match, try again",
            )
            .interact()?,
    );

    Ok(())
}

// ── Step 2: Where to save ──────────────────────────────────────────

fn ask_destination(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    let directory: String = Input::new()
        .with_prompt("Where should photos be saved?")
        .default("~/Photos/iCloud".to_string())
        .validate_with(|dir: &String| {
            crate::config::validate_download_dir(&crate::config::expand_tilde(dir))
                .map_err(|e| e.to_string())
        })
        .interact_text()?;
    answers.download().directory = Some(directory);

    // Data directory for sessions, state DB, credentials, health. The default
    // is right for almost everyone, so it's offered here as a single line with
    // an obvious skip, not gated behind the "additional options?" extras prompt.
    let data_dir: String = Input::new()
        .with_prompt(
            "Data directory for kei's saved session and state (leave blank for the default)",
        )
        .allow_empty(true)
        .validate_with(|dir: &String| {
            if dir.is_empty() {
                return Ok(());
            }
            crate::config::check_data_dir(&crate::config::expand_tilde(dir))
                .map_err(|e| e.to_string())
        })
        .interact_text()?;
    if !data_dir.is_empty() {
        answers.config.data_dir = Some(data_dir);
    }

    println!();
    let folder_items = [
        "By date: 2024/03/15  (%Y/%m/%d)",
        "By month: 2024/03  (%Y/%m)",
        "By year: 2024  (%Y)",
        "All in one folder",
        "Custom pattern...",
    ];
    let folder = Select::new()
        .with_prompt("How should photos be organized into folders?")
        .items(folder_items)
        .default(0)
        .interact()?;

    // The unfiled-pass template (`folder_structure`) and the per-album
    // template (`folder_structure_albums`) are independent in v0.13.
    // To match user intent ("organize photos by date") and v0.12 layout
    // behavior, when the user picks a date hierarchy we apply the same
    // template under each album folder by setting
    // `folder_structure_albums = "{album}/<template>"`. The default
    // `{album}` (flat per-album folder) stays for "All in one folder",
    // since collapsing the date hierarchy to nothing inside per-album
    // folders is what the user implicitly asked for.
    let unfiled_template: Option<String> = match folder {
        1 => Some("%Y/%m".to_string()),
        2 => Some("%Y".to_string()),
        3 => Some(String::new()),
        4 => {
            let custom: String = Input::new()
                .with_prompt("Folder pattern (strftime format)")
                .default(crate::config::DEFAULT_FOLDER_STRUCTURE.to_string())
                .validate_with(|pattern: &String| {
                    crate::config::check_unfiled_template(pattern).map_err(|e| e.to_string())
                })
                .interact_text()?;
            Some(custom)
        }
        // 0 keeps the default folder structure.
        _ => None,
    };

    let date_template_for_albums: Option<&str> = match folder {
        0 => Some(crate::config::DEFAULT_FOLDER_STRUCTURE),
        1 => Some("%Y/%m"),
        2 => Some("%Y"),
        // 3 ("all in one folder") and 4 (custom) intentionally leave the
        // album template at the v0.13 default `{album}`. For 4 the user
        // can edit the generated TOML if they want a custom album layout
        // too; offering yet another wizard prompt here clutters the flow.
        _ => None,
    };
    let download = answers.download();
    download.folder_structure_albums = date_template_for_albums.map(|t| format!("{{album}}/{t}"));
    download.folder_structure = unfiled_template;

    Ok(())
}

// ── Step 3: Secrets ────────────────────────────────────────────────

/// Password sources offered when the user declines the credential store.
/// Both keep the password out of kei's files and environment. Password
/// commands run through `sh -c`, which native Windows lacks, so Windows
/// offers only the file.
#[cfg(not(windows))]
const SECRET_SOURCE_CHOICES: &[&str] = &["Use an existing password file", "Use a password command"];
#[cfg(windows)]
const SECRET_SOURCE_CHOICES: &[&str] = &["Use an existing password file"];

fn ask_secret_source(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    let use_store = Confirm::new()
        .with_prompt("Store the password in kei's credential store?")
        .default(true)
        .interact()?;
    if use_store {
        answers.secret_source = SetupSecretSource::CredentialStore;
        println!(
            "  kei will save the password in your system keyring, or in an encrypted file if no keyring is available."
        );
        return Ok(());
    }

    let choice = Select::new()
        .with_prompt("How should kei read the password?")
        .items(SECRET_SOURCE_CHOICES)
        .default(0)
        .interact()?;
    answers.secret_source = match choice {
        0 => {
            let path: String = Input::new()
                .with_prompt("Password file path")
                .validate_with(|input: &String| {
                    if input.trim().is_empty() {
                        Err("Password file path cannot be empty.")
                    } else {
                        Ok(())
                    }
                })
                .interact_text()?;
            SetupSecretSource::PasswordFile(path.trim().to_string())
        }
        _ => {
            let command: String = Input::new()
                .with_prompt("Password command")
                .validate_with(|input: &String| {
                    if input.trim().is_empty() {
                        Err("Password command cannot be empty.")
                    } else {
                        Ok(())
                    }
                })
                .interact_text()?;
            SetupSecretSource::PasswordCommand(command.trim().to_string())
        }
    };

    Ok(())
}

// ── Step 4: What to download ───────────────────────────────────────

fn ask_what_to_download(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    let scope_items = ["Entire library", "Specific albums"];
    let scope = Select::new()
        .with_prompt("Download your entire library or specific albums?")
        .items(scope_items)
        .default(0)
        .interact()?;

    let mut albums: Vec<String> = Vec::new();
    if scope == 1 {
        // One album per prompt; blank input ends the loop. We can't comma-split
        // the input because `--album` / `[filters].albums` no longer split
        // (v0.13), so a single comma-separated entry would silently break any
        // album whose name contains a comma.
        println!("  Enter one album per line. Press Enter on a blank line to finish.");
        loop {
            let prompt = if albums.is_empty() {
                "Album name".to_string()
            } else {
                format!("Album name ({} so far, blank to finish)", albums.len())
            };
            let name: String = Input::new()
                .with_prompt(prompt)
                .default(String::new())
                .show_default(false)
                .allow_empty(true)
                .validate_with(|name: &String| {
                    if albums.is_empty() && name.trim().is_empty() {
                        Err("Enter at least one album name.")
                    } else {
                        Ok(())
                    }
                })
                .interact_text()?;
            let trimmed = name.trim();
            if trimmed.is_empty() {
                break;
            }
            albums.push(trimmed.to_string());
        }

        // Default sourced from runtime so the wizard stays truthful if
        // `unfiled_default()` ever changes. Emit explicitly so the generated
        // config records the user's intended album/unfiled scope.
        if !albums.is_empty() {
            println!();
            let also_unfiled = Confirm::new()
                .with_prompt("Also download photos that aren't in any of these albums?")
                .default(crate::config::unfiled_default())
                .interact()?;
            answers.filters().unfiled = Some(also_unfiled);
            answers.filters().albums = Some(albums);
        }
    } else {
        // scope == 0 ("entire library") -- albums default to `all`. Set
        // unfiled explicitly so the generated config records the full
        // library scope.
        answers.filters().unfiled = Some(true);
    }

    println!();
    let library_items = [
        "Yes, sync all libraries (including shared)",
        "No, just my main library",
    ];
    let library = Select::new()
        .with_prompt("Do you use shared or family libraries?")
        .items(library_items)
        .default(0)
        .interact()?;

    answers.filters().libraries = match library {
        0 => Some(vec!["all".to_string()]),
        _ => None, // kei's default (`primary`)
    };

    Ok(())
}

/// Setup's embedded fields when every question keeps its default: all
/// standard fields, without album names or people.
fn standard_embedded_fields() -> MetadataFields {
    let fields = MetadataFields::CAPTURE_DATE
        | MetadataFields::ORIENTATION
        | MetadataFields::RATING
        | MetadataFields::LOCATION
        | MetadataFields::DESCRIPTION;
    #[cfg(feature = "xmp")]
    let fields = fields | MetadataFields::TITLE | MetadataFields::KEYWORDS;
    fields
}

// ── Step 4: Media types ────────────────────────────────────────────

fn ask_media_types(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    println!(
        "kei downloads the full-resolution original of each photo and video, plus its current edit and any RAW or JPEG version."
    );
    let components = [
        MediaExclusion::Photos,
        MediaExclusion::Videos,
        MediaExclusion::LivePhotoStills,
        MediaExclusion::LivePhotoVideos,
    ];
    let excluded = MultiSelect::new()
        .with_prompt("Media types to skip (leave all unchecked to download everything)")
        .items([
            "Ordinary photos",
            "Ordinary videos",
            "Live Photo stills",
            "Live Photo videos",
        ])
        .interact()?;
    anyhow::ensure!(
        excluded.len() < components.len(),
        "You chose to skip every media type, so there is nothing to download. Run `kei config setup` again and leave at least one unchecked."
    );
    let exclude: Vec<MediaExclusion> = excluded
        .into_iter()
        .filter_map(|index| components.get(index).copied())
        .collect();

    // The .mov filename policy only matters when both image and video land
    // on disk together. Image-only / video-only / skip leave the .mov on its
    // own (or absent), so the suffix-vs-original choice is moot.
    let download_both_parts = !exclude.contains(&MediaExclusion::LivePhotoStills)
        && !exclude.contains(&MediaExclusion::LivePhotoVideos);
    answers.filters().exclude = Some(exclude);
    if download_both_parts {
        let mov_items = [
            "Add -live suffix (IMG_1234-live.mov)",
            "Same name as the photo (IMG_1234.mov)",
        ];
        let mov_policy = Select::new()
            .with_prompt("How should the video part of live photos be named?")
            .items(mov_items)
            .default(0)
            .interact()?;
        answers.photos().live_photo_mov_filename_policy = match mov_policy {
            1 => Some(LivePhotoMovFilenamePolicy::Original),
            _ => None, // suffix is the default
        };
    }

    Ok(())
}

// ── Step 6: Date range ─────────────────────────────────────────────

fn ask_date_range(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    let limit = Confirm::new()
        .with_prompt("Want to limit syncing to a fixed capture-date range?")
        .default(false)
        .interact()?;

    if !limit {
        return Ok(());
    }

    answers.filters().skip_created_before = date_prompt("Only sync photos created after")?;
    answers.filters().skip_created_after = date_prompt("Only sync photos created before")?;

    Ok(())
}

/// One of the two date-range prompts (`skip_created_before` /
/// `skip_created_after`). Returns the trimmed value or `None` for blank.
/// The fixed-date syntax hint is uniform across both prompts.
fn date_prompt(label: &str) -> anyhow::Result<Option<String>> {
    let prompt = format!(
        "{label} (YYYY-MM-DD, or YYYY-MM-DDTHH:MM:SS in this computer's time zone; blank = no limit)"
    );
    let raw: String = Input::new()
        .with_prompt(prompt)
        .default(String::new())
        .show_default(false)
        .allow_empty(true)
        .validate_with(|s: &String| validate_date_or_blank(s))
        .interact_text()?;
    let trimmed = raw.trim();
    Ok(if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    })
}

/// Accept blank or anything `config::parse_created_date_filter` parses cleanly,
/// so a typo here surfaces with the same error the runtime would print.
fn validate_date_or_blank(s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        return Ok(());
    }
    crate::config::parse_created_date_filter(s.trim())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ── Step 7: Running mode ───────────────────────────────────────────

fn ask_running_mode(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    let mode_items = [
        "Manually when needed",
        "Continuously in the background (watch mode)",
    ];
    let mode = Select::new()
        .with_prompt("How will you run kei?")
        .items(mode_items)
        .default(0)
        .interact()?;

    if mode == 1 {
        let range = crate::config::WATCH_INTERVAL_RANGE;
        let interval: u64 = Input::new()
            .with_prompt(format!(
                "How often to sync, in seconds (between {} and {})",
                range.start(),
                range.end()
            ))
            .default(3600u64)
            .validate_with(|n: &u64| in_range(n, &range, " seconds"))
            .interact_text()?;
        answers.watch().interval = Some(interval);

        let systemd = Confirm::new()
            .with_prompt("Running as a systemd service?")
            .default(false)
            .interact()?;

        if systemd {
            answers.watch().notify_systemd = Some(true);
        }
    }

    Ok(())
}

/// Accept `n` when config validation would accept it.
fn in_range<T: PartialOrd + std::fmt::Display>(
    n: &T,
    range: &std::ops::RangeInclusive<T>,
    unit: &str,
) -> Result<(), String> {
    if range.contains(n) {
        Ok(())
    } else {
        Err(format!(
            "Enter a value between {} and {}{unit}.",
            range.start(),
            range.end()
        ))
    }
}

// ── Step 8: Extras ─────────────────────────────────────────────────

fn ask_extras(answers: &mut SetupAnswers) -> anyhow::Result<()> {
    println!();
    let configure = Confirm::new()
        .with_prompt("Configure advanced options?")
        .default(false)
        .interact()?;

    if !configure {
        return Ok(());
    }

    println!();

    // Smart folders (Favorites, Hidden, Recently Deleted, etc.). v0.13 added
    // these as a first-class selector; default is `none`. One name per prompt
    // line for the same reason as the album loop.
    let include_smart = Confirm::new()
        .with_prompt("Include smart folders (Favorites, Hidden, Recently Deleted, etc.)?")
        .default(false)
        .interact()?;
    let mut smart_folders: Vec<String> = Vec::new();
    if include_smart {
        let smart_scope_items = [
            "All visible smart folders (Favorites, etc., excludes Hidden + Recently Deleted)",
            "All including Hidden + Recently Deleted",
            "Specific smart folders by name",
        ];
        let smart_scope = Select::new()
            .with_prompt("Which smart folders?")
            .items(smart_scope_items)
            .default(0)
            .interact()?;
        match smart_scope {
            0 => smart_folders = vec!["all".to_string()],
            1 => smart_folders = vec!["all-with-sensitive".to_string()],
            _ => {
                // Source-of-truth for the available names; stays in sync if
                // any are added or renamed.
                let known: Vec<&'static str> =
                    crate::icloud::photos::smart_folders::smart_folder_names().collect();
                println!(
                    "  Enter one smart-folder name per line. Press Enter on a blank line to finish."
                );
                println!("  Names are case-sensitive. Available smart folders:");
                println!("  {}.", known.join(", "));
                loop {
                    let name: String = Input::new()
                        .with_prompt("Smart folder name (blank to finish)")
                        .default(String::new())
                        .show_default(false)
                        .allow_empty(true)
                        .interact_text()?;
                    let trimmed = name.trim();
                    if trimmed.is_empty() {
                        break;
                    }
                    smart_folders.push(trimmed.to_string());
                }
            }
        }
    }
    if !smart_folders.is_empty() {
        answers.filters().smart_folders = Some(smart_folders);
    }

    // Notifications
    println!();
    let notify = Confirm::new()
        .with_prompt(
            "Run a notification script on events (two-factor code needed, sync complete, errors)?",
        )
        .default(false)
        .interact()?;
    if notify {
        let script: String = Input::new().with_prompt("Script path").interact_text()?;
        if !script.is_empty() {
            answers.config.notifications = Some(TomlNotifications {
                script: Some(script),
            });
        }
    }

    // Performance. The range is the one config validation uses, so the
    // wizard rejects what sync would also reject.
    println!();
    let range = crate::config::THREADS_RANGE;
    let default_threads = crate::config::default_threads(false);
    let threads: u16 = Input::new()
        .with_prompt(format!(
            "How many files to download at once (between {} and {})",
            range.start(),
            range.end()
        ))
        .default(default_threads)
        .validate_with(|n: &u16| in_range(n, &range, ""))
        .interact_text()?;
    if threads != default_threads {
        answers.download().threads = Some(threads);
    }

    let bandwidth: String = Input::new()
        .with_prompt("Bandwidth limit (e.g. 10MB, 500K; blank = no limit)")
        .default(String::new())
        .show_default(false)
        .interact_text()?;
    if !bandwidth.trim().is_empty() {
        // Validate at the same place the runtime config does, so a typo here
        // surfaces immediately instead of on the next sync.
        match crate::config::parse_bandwidth_limit(bandwidth.trim()) {
            Ok(_) => answers.download().bandwidth_limit = Some(bandwidth.trim().to_string()),
            Err(e) => println!(
                "  Bandwidth limit not saved ({e}). You can set [download].bandwidth_limit in the config file later."
            ),
        }
    }

    // Filenames
    println!();
    let keep_unicode = Confirm::new()
        .with_prompt("Preserve Unicode characters in filenames?")
        .default(false)
        .interact()?;
    answers.photos().keep_unicode_in_filenames = keep_unicode.then_some(true);

    let edited_as_primary = Confirm::new()
        .with_prompt("Give edited versions the original filename? (originals use _original)")
        .default(false)
        .interact()?;
    answers.photos().edited_as_primary = edited_as_primary.then_some(true);

    let mut embed = MetadataFields::empty();
    for (field, prompt) in [
        (
            MetadataFields::CAPTURE_DATE,
            "Write the capture date into photos that lack one?",
        ),
        (
            MetadataFields::ORIENTATION,
            "Fill missing orientation on proven untransformed JPEG/TIFF originals?",
        ),
        (
            MetadataFields::RATING,
            "Write favourite/rating metadata into photos?",
        ),
        (
            MetadataFields::LOCATION,
            "Write location into photos that lack one?",
        ),
        (
            MetadataFields::DESCRIPTION,
            "Write description/caption metadata into photos?",
        ),
    ] {
        if Confirm::new()
            .with_prompt(prompt)
            .default(true)
            .interact()?
        {
            embed |= field;
        }
    }
    #[cfg(feature = "xmp")]
    if Confirm::new()
        .with_prompt("Embed standard XMP title and keywords into supported files?")
        .default(true)
        .interact()?
    {
        embed |= MetadataFields::TITLE | MetadataFields::KEYWORDS;
    }
    answers.metadata().embed = Some(embed.to_list());

    answers.metadata().sidecar = Some(Vec::new());
    #[cfg(feature = "xmp")]
    if Confirm::new()
        .with_prompt("Write a sidecar `.xmp` file alongside each photo?")
        .default(false)
        .interact()?
    {
        let mut sidecar = MetadataFields::CAPTURE_DATE
            | MetadataFields::RATING
            | MetadataFields::DESCRIPTION
            | MetadataFields::TITLE
            | MetadataFields::KEYWORDS;
        // Location in sidecars is its own choice; it defaults to the
        // embedded answer.
        if Confirm::new()
            .with_prompt("Include location (GPS) in sidecars?")
            .default(embed.contains(MetadataFields::LOCATION))
            .interact()?
        {
            sidecar |= MetadataFields::LOCATION;
        }
        answers.metadata().sidecar = Some(sidecar.to_list());
    }

    // Dedup
    println!();
    let dedup_items = [
        "By name and size, add suffix for duplicates",
        "By name and iCloud ID (deterministic)",
    ];
    let dedup = Select::new()
        .with_prompt("File deduplication strategy")
        .items(dedup_items)
        .default(0)
        .interact()?;
    if dedup == 1 {
        answers.photos().file_match_policy = Some(FileMatchPolicy::NameId7);
    }

    // Log level
    println!();
    let log_items = ["info", "debug", "warn", "error"];
    let log = Select::new()
        .with_prompt("Log level")
        .items(log_items)
        .default(0)
        .interact()?;
    answers.config.log_level = match log {
        1 => Some(LogLevel::Debug),
        2 => Some(LogLevel::Warn),
        3 => Some(LogLevel::Error),
        _ => None, // info is the default
    };

    Ok(())
}

// ── TOML generation ────────────────────────────────────────────────

/// The config file text: the answers, with every other setting's default
/// as a comment.
fn generate_toml(answers: &SetupAnswers) -> anyhow::Result<String> {
    let mut header = vec!["kei configuration", "Generated by: kei setup"];
    if answers.secret_source == SetupSecretSource::CredentialStore {
        header.extend([
            "The password is stored in kei's credential store, not in this file.",
            "Use `kei password backend` to check it or `kei password set` to change it.",
        ]);
    }
    crate::config::render_config(
        &answers.file_config(),
        &header,
        crate::config::ConfigStyle::Annotated,
    )
}

/// Read `text` the way a sync reads the config file at `config_path`, without
/// the command line or environment, and refuse what a sync would refuse.
fn check_generated(text: &str, config_path: &Path) -> anyhow::Result<()> {
    let parsed = crate::config::parse_config_text(text, config_path)?;
    crate::config::Config::check_file(&parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MetadataFields, TomlConfig};

    /// Default answers for an account.
    fn answers() -> SetupAnswers {
        let mut answers = SetupAnswers {
            password: secrecy::SecretString::from("setup-secret-value"),
            ..SetupAnswers::default()
        };
        answers.auth().username = Some("user@example.com".to_string());
        answers
    }

    fn with(change: impl FnOnce(&mut SetupAnswers)) -> SetupAnswers {
        let mut answers = answers();
        change(&mut answers);
        answers
    }

    fn generated(answers: &SetupAnswers) -> (String, TomlConfig) {
        let text = generate_toml(answers).unwrap();
        let parsed = toml::from_str(&text).unwrap_or_else(|e| panic!("{e}\n\n{text}"));
        (text, parsed)
    }

    /// The settings a config sets. A section header with nothing set under
    /// it, which an annotated file has, sets nothing.
    fn settings(config: &TomlConfig) -> toml::Table {
        let mut table = toml::Table::try_from(config).unwrap();
        table.retain(|_, value| !matches!(value, toml::Value::Table(t) if t.is_empty()));
        table
    }

    /// The lines that set something, without the commented defaults.
    fn active_lines(text: &str) -> String {
        text.lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Answers for every path through the wizard.
    fn scenarios() -> Vec<(&'static str, SetupAnswers)> {
        #[cfg_attr(windows, expect(unused_mut, reason = "no password command on Windows"))]
        let mut scenarios = vec![
            ("defaults", answers()),
            (
                "password file",
                with(|a| {
                    a.secret_source =
                        SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string());
                }),
            ),
            (
                "main library only",
                with(|a| {
                    a.filters().libraries = None;
                    a.filters().unfiled = Some(true);
                }),
            ),
            (
                "specific albums only",
                with(|a| {
                    a.filters().albums = Some(vec!["Vacation".to_string()]);
                    a.filters().unfiled = Some(false);
                }),
            ),
            (
                "specific albums and unfiled",
                with(|a| {
                    a.filters().albums = Some(vec!["Vacation".to_string()]);
                    a.filters().unfiled = Some(true);
                }),
            ),
            (
                "date folders for every library",
                with(|a| {
                    a.download().folder_structure_albums = Some("{album}/%Y/%m".to_string());
                    a.download().folder_structure = Some("%Y/%m".to_string());
                    apply_library_scoped_templates_for_all_libraries(a);
                }),
            ),
            (
                "all in one folder",
                with(|a| {
                    a.download().folder_structure = Some(String::new());
                    apply_library_scoped_templates_for_all_libraries(a);
                }),
            ),
            (
                "watch under systemd",
                with(|a| {
                    a.watch().interval = Some(3600);
                    a.watch().notify_systemd = Some(true);
                }),
            ),
            (
                "every advanced option",
                with(|a| {
                    a.auth().domain = Some(Domain::Cn);
                    a.config.data_dir = Some("~/.kei".to_string());
                    a.config.log_level = Some(LogLevel::Debug);
                    a.download().directory = Some("~/photos".to_string());
                    a.download().threads = Some(4);
                    a.download().bandwidth_limit = Some("10MB".to_string());
                    a.filters().albums = Some(vec![
                        "Favorites".to_string(),
                        "Vacation \"2024\"".to_string(),
                    ]);
                    a.filters().unfiled = Some(false);
                    a.filters().smart_folders = Some(vec!["all".to_string()]);
                    a.filters().exclude = Some(vec![MediaExclusion::Videos]);
                    a.filters().skip_created_before = Some("2024-01-01".to_string());
                    a.filters().skip_created_after = Some("2025-01-01".to_string());
                    a.photos().live_photo_mov_filename_policy =
                        Some(LivePhotoMovFilenamePolicy::Original);
                    a.photos().file_match_policy = Some(FileMatchPolicy::NameId7);
                    a.photos().keep_unicode_in_filenames = Some(true);
                    a.photos().edited_as_primary = Some(true);
                    // Setup offers sidecars only in builds that can write them.
                    #[cfg(feature = "xmp")]
                    {
                        a.metadata().sidecar = Some(MetadataFields::RATING.to_list());
                    }
                    a.watch().interval = Some(1800);
                    a.config.notifications = Some(TomlNotifications {
                        script: Some("/usr/local/bin/notify.sh".to_string()),
                    });
                    apply_library_scoped_templates_for_all_libraries(a);
                }),
            ),
        ];
        // Setup offers a password command only where kei can run one.
        #[cfg(not(windows))]
        scenarios.push((
            "password command",
            with(|a| {
                a.secret_source =
                    SetupSecretSource::PasswordCommand("op read item kei".to_string());
            }),
        ));
        scenarios
    }

    /// Every path through the wizard writes a config file that kei loads and
    /// a sync accepts, holding the answers given.
    #[test]
    fn every_setup_path_writes_a_config_a_sync_accepts() {
        for (name, answers) in scenarios() {
            let dir = tempfile::tempdir().unwrap();
            let config_path = dir.path().join("config.toml");
            let text = generate_toml(&answers).unwrap();
            check_generated(&text, &config_path).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            write_setup_files_with_store(&config_path, &text, &answers, None, |_, _, _| {
                Ok(CredentialBackend::EncryptedFile)
            })
            .unwrap();

            let (loaded, _) =
                crate::config::load_toml_config_with_source(&config_path, true).unwrap();
            let loaded = loaded.unwrap();
            crate::config::Config::check_file(&loaded).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert_eq!(
                settings(&loaded),
                settings(&answers.file_config()),
                "{name}:\n{text}"
            );
            assert!(!text.contains("setup-secret-value"), "{name}");
        }
    }

    #[test]
    fn a_config_a_sync_would_refuse_is_refused_without_creating_folders() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let refused = with(|a| {
            a.config.data_dir = Some(data_dir.display().to_string());
            a.download().directory = Some("/usr".to_string());
        });
        let text = generate_toml(&refused).unwrap();
        let error = check_generated(&text, &dir.path().join("config.toml")).unwrap_err();
        assert!(format!("{error:#}").contains("system folder"), "{error:#}");
        assert!(!data_dir.exists());

        let accepted = with(|a| a.config.data_dir = Some(data_dir.display().to_string()));
        check_generated(
            &generate_toml(&accepted).unwrap(),
            &dir.path().join("config.toml"),
        )
        .unwrap();
        assert!(
            !data_dir.exists(),
            "checking the config must not create the data folder"
        );
    }

    #[test]
    fn generated_config_shows_unset_defaults_as_comments() {
        let (text, parsed) = generated(&answers());
        for line in [
            "config_version = 2",
            "username = \"user@example.com\"",
            "directory = \"~/Photos/iCloud\"",
            "libraries = [\"all\"]",
            "exclude = []",
            "# threads = 10",
            "# log_level = \"info\"",
            "# domain = \"com\"",
            "# interval = 86400",
            "# friendly = true",
            "# port = 9090",
            "[server]",
            "[ui]",
            "The password is stored in kei's credential store",
            "kei password backend",
        ] {
            assert!(text.contains(line), "missing {line:?}:\n{text}");
        }
        assert!(!text.contains("password_file ="), "{text}");
        assert!(!text.contains("password_command ="), "{text}");
        assert_eq!(parsed.ui.and_then(|u| u.friendly), None);
        assert_eq!(parsed.watch.and_then(|w| w.interval), None);

        let (text, _) = generated(&with(|a| {
            a.secret_source = SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string());
        }));
        assert!(
            text.contains("password_file = \"/run/secrets/icloud\""),
            "{text}"
        );
        assert!(!text.contains("credential store"), "{text}");
    }

    #[test]
    fn setup_standard_metadata_defaults_are_explicit_and_opt_outs_stay_empty() {
        for embed in [standard_embedded_fields(), MetadataFields::empty()] {
            let (_, parsed) = generated(&with(|a| a.metadata().embed = Some(embed.to_list())));
            let metadata = parsed.metadata.unwrap();
            assert_eq!(metadata.embed, Some(embed.to_list()));
            assert_eq!(metadata.sidecar, Some(Vec::new()));
            assert!(!metadata.has_switches());
        }
        let standard = MetadataFields::CAPTURE_DATE
            | MetadataFields::ORIENTATION
            | MetadataFields::RATING
            | MetadataFields::LOCATION
            | MetadataFields::DESCRIPTION;
        let defaults = standard_embedded_fields();
        assert!(defaults.contains(standard));
        assert!(!defaults.intersects(MetadataFields::ALBUMS | MetadataFields::PEOPLE));
        #[cfg(feature = "xmp")]
        assert!(defaults.contains(MetadataFields::TITLE | MetadataFields::KEYWORDS));
    }

    /// The wizard must never emit a removed TOML key. Add future removed keys
    /// to `REMOVED_KEYS`.
    #[test]
    fn test_wizard_never_emits_removed_keys() {
        const REMOVED_KEYS: &[(&str, &str)] = &[
            ("resolution =", "full-resolution renditions are fixed"),
            ("edited =", "current edits are included"),
            (
                "alternative =",
                "available RAW/JPEG renditions are included",
            ),
            ("raw_policy =", "provider rendition identities are fixed"),
            ("live_photo_mode =", "use filters.exclude"),
            ("media =", "use filters.exclude"),
            (
                "cookie_directory =",
                "[auth].cookie_directory -> top-level data_dir",
            ),
            ("library =", "[filters].library -> [filters].libraries"),
            ("album =", "[filters].album -> [filters].albums"),
            (
                "exclude_albums =",
                "[filters].exclude_albums -> !name entries",
            ),
            ("skip_live_photos =", "use filters.exclude"),
            ("skip_videos =", "use filters.exclude"),
            ("skip_photos =", "use filters.exclude"),
            (
                "threads_num =",
                "[download].threads_num -> [download].threads",
            ),
            ("pid_file =", "the supervisor tracks kei's process"),
        ];
        for (name, answers) in scenarios() {
            let text = generate_toml(&answers).unwrap();
            let active = active_lines(&text);
            for (needle, why) in REMOVED_KEYS {
                assert!(
                    !active.contains(needle),
                    "{name}: emitted removed key `{needle}` ({why}):\n{text}"
                );
            }
        }
    }

    #[test]
    fn names_with_quotes_backslashes_and_newlines_survive() {
        let albums = vec![
            "Vacation \"2024\"".to_string(),
            "C:\\Albums".to_string(),
            "Two\nlines".to_string(),
        ];
        let (_, parsed) = generated(&with(|a| a.filters().albums = Some(albums.clone())));
        assert_eq!(parsed.filters.unwrap().albums, Some(albums));
    }

    #[test]
    fn summary_lines_describe_the_selection() {
        let config = with(|a| {
            a.filters().albums = Some(vec!["Vacation".to_string()]);
            a.filters().unfiled = Some(false);
            a.filters().exclude = Some(vec![MediaExclusion::Videos]);
        })
        .file_config();
        let lines = summary_lines(&config);
        assert_eq!(lines[0], "  Destination: ~/Photos/iCloud");
        assert_eq!(
            lines[1],
            "  Libraries: all; albums: Vacation; include unfiled: false"
        );
        assert_eq!(
            lines[2],
            "  Capture dates: no lower limit through no upper limit"
        );
        assert_eq!(lines[3], "  Excluded media: videos");
        let primary = with(|a| a.filters().libraries = None).file_config();
        assert!(summary_lines(&primary)[1].starts_with("  Libraries: primary; albums: all"));
    }

    #[test]
    fn setup_number_prompts_accept_exactly_what_config_validation_accepts() {
        let threads = crate::config::THREADS_RANGE;
        for n in [0, 1, 64, 65] {
            assert_eq!(
                in_range(&n, &threads, "").is_ok(),
                threads.contains(&n),
                "{n}"
            );
        }
        let watch = crate::config::WATCH_INTERVAL_RANGE;
        for n in [59, 60, 86_400, 86_401] {
            assert_eq!(
                in_range(&n, &watch, " seconds").is_ok(),
                watch.contains(&n),
                "{n}"
            );
        }
        assert_eq!(
            in_range(&65u16, &threads, "").unwrap_err(),
            "Enter a value between 1 and 64."
        );
    }

    #[test]
    fn dim_comments_preserves_toml_text_while_styling_comments_and_sections() {
        let rendered = dim_comments("# comment\n[auth]\nusername = \"u\"");

        assert!(rendered.contains("# comment"));
        assert!(rendered.contains("[auth]"));
        assert!(rendered.contains("username = \"u\""));
        assert_eq!(rendered.lines().count(), 3);
    }

    #[test]
    fn setup_secret_source_password_prompt_policy_is_explicit() {
        assert!(SetupSecretSource::CredentialStore.needs_password_prompt());
        assert!(
            !SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string())
                .needs_password_prompt()
        );
        assert!(
            !SetupSecretSource::PasswordCommand("op read item kei".to_string())
                .needs_password_prompt()
        );
    }

    #[test]
    fn apply_library_scoped_templates_sets_library_safe_defaults_for_all_libraries() {
        let mut answers =
            with(|a| a.download().folder_structure_albums = Some("{album}/%Y/%m/%d".to_string()));
        apply_library_scoped_templates_for_all_libraries(&mut answers);
        let download = answers.download();
        assert_eq!(
            download.folder_structure.as_deref(),
            Some("{library}/%Y/%m/%d")
        );
        assert_eq!(
            download.folder_structure_albums.as_deref(),
            Some("{album}/%Y/%m/%d")
        );
        assert_eq!(download.folder_structure_smart_folders, None);
    }

    #[test]
    fn apply_library_scoped_templates_does_not_mutate_primary_only_setup() {
        let mut answers = with(|a| a.filters().libraries = None);
        apply_library_scoped_templates_for_all_libraries(&mut answers);
        let download = answers.download();
        assert_eq!(download.folder_structure, None);
        assert_eq!(download.folder_structure_albums, None);
        assert_eq!(download.folder_structure_smart_folders, None);
    }

    #[test]
    fn apply_library_scoped_templates_avoids_double_prefixing() {
        let mut answers = with(|a| {
            a.download().folder_structure = Some("{library}/%Y/%m".to_string());
            a.download().folder_structure_albums = Some("{album}".to_string());
        });
        apply_library_scoped_templates_for_all_libraries(&mut answers);
        let download = answers.download();
        assert_eq!(
            download.folder_structure.as_deref(),
            Some("{library}/%Y/%m")
        );
        assert_eq!(download.folder_structure_albums.as_deref(), Some("{album}"));
    }

    #[test]
    fn sync_command_for_config_shell_quotes_paths() {
        assert_eq!(
            crate::cli::command_for_config("sync", Some(Path::new("/tmp/kei config.toml"))),
            "kei --config '/tmp/kei config.toml' sync"
        );
        assert_eq!(
            crate::cli::command_for_config("sync", Some(Path::new("/tmp/rob's-config.toml"))),
            if cfg!(windows) {
                "kei --config '/tmp/rob''s-config.toml' sync"
            } else {
                "kei --config '/tmp/rob'\\''s-config.toml' sync"
            }
        );
    }

    #[test]
    fn background_sync_hint_points_to_service_run_and_the_guide() {
        let hint = background_sync_hint(Path::new("/tmp/kei/config.toml"), &Style::new());
        assert!(
            hint.contains("kei --config '/tmp/kei/config.toml' service run"),
            "{hint}"
        );
        assert!(
            hint.contains(crate::upgrade_hints::BACKGROUND_SYNC_URL),
            "{hint}"
        );
        assert!(!hint.contains("install"), "{hint}");
    }

    #[test]
    fn test_write_setup_files_stores_password_and_skips_env_file() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let config_path = dir.path().join("config.toml");
        let answers = with(|a| a.config.data_dir = Some(data_dir.display().to_string()));
        let toml_str = generate_toml(&answers).unwrap();

        let result = write_setup_files_with_store(
            &config_path,
            &toml_str,
            &answers,
            None,
            |username, credential_dir, password| {
                assert_eq!(username, "user@example.com");
                assert_eq!(credential_dir, data_dir.as_path());
                assert_eq!(password, "setup-secret-value");
                Ok(CredentialBackend::Keyring)
            },
        )
        .unwrap();

        assert_eq!(result.credential_backend, Some(CredentialBackend::Keyring));
        assert!(!dir.path().join(".env").exists());
        let summary = secret_summary_lines(&answers, &result, None);
        assert_eq!(summary[0], "  Secrets →  keyring backend");
        assert!(summary[1].contains("kei password backend"), "{summary:?}");
        assert!(summary[1].contains("kei password set"), "{summary:?}");
        let written = std::fs::read_to_string(&config_path).unwrap();
        assert!(!written.contains("setup-secret-value"));
        let parsed: TomlConfig = toml::from_str(&written).unwrap();
        assert!(parsed.auth.unwrap().password.is_none());
    }

    #[test]
    fn test_write_setup_files_reports_encrypted_file_backend() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let answers = answers();
        let toml_str = generate_toml(&answers).unwrap();

        let result = write_setup_files_with_store(
            &config_path,
            &toml_str,
            &answers,
            None,
            |_username, _credential_dir, password| {
                assert_eq!(password, "setup-secret-value");
                Ok(CredentialBackend::EncryptedFile)
            },
        )
        .unwrap();

        assert_eq!(
            result.credential_backend,
            Some(CredentialBackend::EncryptedFile)
        );
        let summary = secret_summary_lines(&answers, &result, None);
        assert_eq!(summary[0], "  Secrets →  encrypted-file backend");
    }

    #[test]
    fn test_write_setup_files_does_not_write_config_when_credential_store_fails() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let answers = answers();
        let toml_str = generate_toml(&answers).unwrap();

        let err = write_setup_files_with_store(
            &config_path,
            &toml_str,
            &answers,
            None,
            |_username, _credential_dir, _password| anyhow::bail!("store failed"),
        )
        .unwrap_err();

        assert!(err.to_string().contains("store failed"), "{err}");
        assert!(
            !config_path.exists(),
            "config must not be committed unless the selected credential store accepts the password"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn setup_secret_choices_offer_only_file_and_command_sources() {
        assert_eq!(
            SECRET_SOURCE_CHOICES,
            ["Use an existing password file", "Use a password command"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn setup_secret_choices_offer_only_the_password_file_on_windows() {
        assert_eq!(SECRET_SOURCE_CHOICES, ["Use an existing password file"]);
    }

    #[test]
    fn write_setup_files_never_writes_the_password_or_icloud_password() {
        for secret_source in [
            SetupSecretSource::CredentialStore,
            SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string()),
            SetupSecretSource::PasswordCommand("op read item kei".to_string()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let config_path = dir.path().join("config.toml");
            let answers = with(|a| a.secret_source = secret_source);
            let toml_str = generate_toml(&answers).unwrap();

            write_setup_files_with_store(
                &config_path,
                &toml_str,
                &answers,
                None,
                |_username, _credential_dir, _password| Ok(CredentialBackend::Keyring),
            )
            .unwrap();

            let written: Vec<_> = std::fs::read_dir(dir.path())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(
                written,
                [std::ffi::OsString::from("config.toml")],
                "setup must write only the config for {:?}",
                answers.secret_source
            );
            let config = std::fs::read_to_string(&config_path).unwrap();
            assert!(!config.contains("setup-secret-value"), "{config}");
            assert!(!config.contains("ICLOUD_PASSWORD"), "{config}");
        }
    }

    /// The config file the setup wizard writes must have mode 0o600, since it
    /// names the account and may name a password file or command.
    #[cfg(unix)]
    #[test]
    fn test_config_file_created_with_restricted_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        let answers = with(|a| {
            a.secret_source = SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string());
        });
        let toml_str = generate_toml(&answers).unwrap();
        write_setup_files_with_store(
            &config_path,
            &toml_str,
            &answers,
            None,
            |_username, _credential_dir, _password| {
                panic!("a password file source must not touch credential storage");
            },
        )
        .unwrap();

        let mode = std::fs::metadata(&config_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "expected mode 0o600, got {mode:#o}");
    }

    #[test]
    fn secret_summary_lines_covers_every_secret_source() {
        for (secret_source, expected) in [
            (
                SetupSecretSource::CredentialStore,
                vec![
                    "  Secrets →  credential-store backend".to_string(),
                    "             Use `kei password backend` to check it or `kei password set` to change it."
                        .to_string(),
                ],
            ),
            (
                SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string()),
                vec!["  Secrets →  password file: /run/secrets/icloud (access not checked; run doctor on the sync host)".to_string()],
            ),
            (
                SetupSecretSource::PasswordCommand("op read item kei".to_string()),
                vec!["  Secrets →  password command from config (not executed)".to_string()],
            ),
        ] {
            let answers = with(|a| a.secret_source = secret_source);
            let write_result = SetupWriteResult {
                credential_backend: None,
            };
            assert_eq!(
                secret_summary_lines(&answers, &write_result, None),
                expected,
                "unexpected secret summary for {:?}",
                answers.secret_source
            );
        }
    }

    #[test]
    fn credential_store_dir_uses_data_dir_or_cookie_default() {
        let custom = with(|a| a.config.data_dir = Some("/var/lib/kei".to_string()));
        assert_eq!(
            credential_store_dir(&custom, None).unwrap(),
            PathBuf::from("/var/lib/kei")
        );
        assert_eq!(
            credential_store_dir(&answers(), None).unwrap(),
            crate::config::kei_data_dir().unwrap().join("cookies")
        );
        assert_eq!(
            credential_store_dir(&custom, Some("/env/data")).unwrap(),
            PathBuf::from("/env/data")
        );
    }

    #[test]
    fn write_setup_files_with_external_secret_source_writes_only_config() {
        for secret_source in [
            SetupSecretSource::PasswordFile("/run/secrets/icloud".to_string()),
            SetupSecretSource::PasswordCommand("op read item kei".to_string()),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let config_path = dir.path().join("config.toml");
            let answers = with(|a| a.secret_source = secret_source);

            let result = write_setup_files_with_store(
                &config_path,
                "[auth]\nusername = \"user@example.com\"\n",
                &answers,
                None,
                |_username, _dir, _pw| {
                    panic!("external secret sources must not write to credential store")
                },
            )
            .expect("setup files");

            assert_eq!(result.credential_backend, None);
            assert!(config_path.exists());
            assert!(!dir.path().join(".env").exists());
        }
    }

    // ── Numeric / date wizard-input validators ──────────────────────

    #[test]
    fn validate_date_or_blank_accepts_empty() {
        assert!(validate_date_or_blank("").is_ok());
        assert!(validate_date_or_blank("   ").is_ok());
    }

    #[test]
    fn validate_date_or_blank_accepts_iso_date() {
        assert!(validate_date_or_blank("2025-01-02").is_ok());
        assert!(validate_date_or_blank("2025-01-02T14:30:00").is_ok());
    }

    #[test]
    fn validate_date_or_blank_rejects_relative_interval_with_resolution() {
        for value in ["30d", "1d", " 30d "] {
            let err = validate_date_or_blank(value).unwrap_err();
            assert!(
                err.contains("Relative dates such as 30d are no longer supported"),
                "{err}"
            );
            assert!(err.contains("remove this date limit"), "{err}");
            assert!(err.contains("YYYY-MM-DD"), "{err}");
        }
    }

    #[test]
    fn validate_date_or_blank_rejects_garbage() {
        for bad in ["2024-13-99", "tomorrow", "30dx", "abc", "999"] {
            assert!(
                validate_date_or_blank(bad).is_err(),
                "bad input {bad:?} should have been rejected"
            );
        }
    }
}
