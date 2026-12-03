#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print credential-store status to stdout"
)]

use crate::cli;
use crate::config;
use crate::credential;
use crate::password::{self, ExposeSecret, SecretString};

/// Run the password subcommand: set, clear, or show backend.
pub(crate) fn run_password(
    action: cli::PasswordAction,
    globals: &config::GlobalArgs,
    pw: &cli::PasswordArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let (username, password, domain, cookie_directory) = config::resolve_auth(globals, pw, toml)?;

    if username.is_empty() {
        anyhow::bail!(
            "Set your iCloud username with ICLOUD_USERNAME or [auth].username before managing a password."
        );
    }

    let store = credential::CredentialStore::new(&username, &cookie_directory, domain.as_str());

    match action {
        cli::PasswordAction::Set => {
            let sources = config::resolve_password_sources(globals, pw, toml)?;
            let input = password_set_input(
                password,
                &sources,
                input_mode,
                globals.config_source.recovery_path(),
            )?;
            let backend = store.store(input.expose_secret())?;
            println!("Password stored in {} backend.", backend.as_str());
        }
        cli::PasswordAction::Clear => {
            store.delete()?;
            println!("Stored credential removed.");
        }
        cli::PasswordAction::Backend => {
            println!("{}", store.backend_name());
        }
    }
    Ok(())
}

/// The password to store: a password given directly, else the password file
/// or command, else a prompt.
fn password_set_input(
    password: Option<String>,
    sources: &config::PasswordSources,
    input_mode: crate::InputMode,
    config_path: Option<&std::path::Path>,
) -> anyhow::Result<SecretString> {
    if let Some(password) = password {
        return Ok(SecretString::from(password));
    }
    if let Some(command) = &sources.command {
        return password::run_password_command(command);
    }
    if let Some(path) = &sources.file {
        return password::read_password_file(path);
    }

    if !input_mode.can_prompt() {
        anyhow::bail!(
            "Cannot prompt because stdin is not a terminal. Use `{}` or `{}`.",
            cli::command_for_config("password --password-file <PATH> set", config_path),
            cli::command_for_config("password --password-command <COMMAND> set", config_path),
        );
    }

    crate::wait_for_log_output();
    let input = rpassword::prompt_password("iCloud Password: ")
        .map_err(|e| anyhow::anyhow!("Could not read password: {e}"))?;
    anyhow::ensure!(!input.is_empty(), "Password cannot be empty.");
    Ok(SecretString::from(input))
}
