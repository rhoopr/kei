#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print login/2FA status to stdout"
)]

use crate::auth;
use crate::cli;
use crate::config;

use crate::sync_loop::retry_on_lock_contention;

/// Run the login command: authenticate, request 2FA push, or submit a 2FA code.
pub(crate) async fn run_login(
    subcommand: Option<cli::LoginCommand>,
    pw: &cli::PasswordArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let sources = config::resolve_password_sources(globals, pw, toml)?;
    let (username, password, domain, cookie_directory) = config::resolve_auth(globals, pw, toml)?;

    crate::config::require_apple_id(&username)?;

    let password_provider = super::super::make_provider_from_auth(
        password,
        &sources,
        &username,
        &cookie_directory,
        domain.as_str(),
        input_mode,
    );

    match subcommand {
        Some(cli::LoginCommand::GetCode) => {
            retry_on_lock_contention(|| {
                auth::send_2fa_push(
                    &cookie_directory,
                    &username,
                    &password_provider,
                    domain.as_str(),
                )
            })
            .await?;
            println!(
                "Asked Apple for a two-factor code. Check your trusted Apple devices, then run:"
            );
            println!(
                "  {}",
                cli::command_for_config(
                    "login submit-code <CODE>",
                    globals.config_source.recovery_path()
                )
            );
        }
        Some(cli::LoginCommand::SubmitCode { code }) => {
            let result = retry_on_lock_contention(|| {
                auth::authenticate_in_input_mode(
                    &cookie_directory,
                    &username,
                    &password_provider,
                    domain.as_str(),
                    None,
                    None,
                    Some(&code),
                    input_mode,
                )
            })
            .await?;
            if result.requires_2fa {
                println!("Two-factor code accepted. Signed in to iCloud.");
            } else {
                println!("Already signed in to iCloud. No two-factor code was needed.");
            }
        }
        None => {
            // Bare "kei login" = auth-only
            retry_on_lock_contention(|| {
                auth::authenticate_in_input_mode(
                    &cookie_directory,
                    &username,
                    &password_provider,
                    domain.as_str(),
                    None,
                    None,
                    None,
                    input_mode,
                )
            })
            .await?;
            println!("Signed in to iCloud.");
        }
    }
    Ok(())
}
