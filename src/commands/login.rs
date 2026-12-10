#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print login/2FA status to stdout"
)]

use crate::auth;
use crate::cli;
use crate::config;

use crate::startup::retry_on_lock_contention;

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
            let code = resolve_submitted_code(code, input_mode)?;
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

/// Longest line read from standard input for a two-factor code. A code with
/// separators is well under this; the cap keeps a stray pipe from being
/// buffered whole.
const MAX_CODE_LINE_BYTES: u64 = 256;

/// Get the code for `login submit-code` from the argument, `KEI_TWO_FACTOR_CODE`, or
/// standard input. Reading happens before any sign-in work, so a password
/// command cannot consume the piped code first.
fn resolve_submitted_code(
    code: Option<cli::CodeInput>,
    input_mode: crate::InputMode,
) -> anyhow::Result<String> {
    match code {
        Some(cli::CodeInput::Given(code)) => Ok(code),
        Some(cli::CodeInput::Stdin) | None => {
            if input_mode.can_prompt() {
                print!("Enter the two-factor code: ");
                std::io::Write::flush(&mut std::io::stdout())?;
            }
            read_code_line(std::io::stdin().lock())
        }
    }
}

/// Read and validate one line holding a two-factor code. Errors never echo
/// what was read.
fn read_code_line(reader: impl std::io::BufRead) -> anyhow::Result<String> {
    use std::io::BufRead;

    let mut line = String::new();
    let read = reader
        .take(MAX_CODE_LINE_BYTES)
        .read_line(&mut line)
        .map_err(|e| {
            anyhow::anyhow!("Could not read the two-factor code from standard input: {e}")
        })?;
    if read == 0 || line.trim().is_empty() {
        anyhow::bail!(
            "No two-factor code was given. Add it after `submit-code`, set KEI_TWO_FACTOR_CODE, \
             or send it on standard input, for example `echo 123456 | kei login submit-code`."
        );
    }
    cli::parse_2fa_code(&line).map_err(|_reason| {
        anyhow::anyhow!(
            "The two-factor code must have exactly 6 digits. Check the code on your Apple device and run the command again."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_code_from_first_line() {
        let code = read_code_line(&b"123 456\nignored\n"[..]).unwrap();
        assert_eq!(code, "123456");
    }

    #[test]
    fn reads_code_without_trailing_newline() {
        assert_eq!(read_code_line(&b"654321"[..]).unwrap(), "654321");
    }

    #[test]
    fn empty_input_explains_how_to_send_a_code() {
        for input in [&b""[..], &b"\n"[..], &b"   \n"[..]] {
            let err = read_code_line(input).unwrap_err().to_string();
            assert!(err.contains("No two-factor code was given"), "{err}");
        }
    }

    #[test]
    fn malformed_code_is_rejected_without_echoing_it() {
        let err = read_code_line(&b"98765\n"[..]).unwrap_err().to_string();
        assert!(err.contains("exactly 6 digits"), "{err}");
        assert!(!err.contains("98765"), "{err}");
    }

    #[test]
    fn overlong_line_is_rejected() {
        let input = "1".repeat(1024);
        let err = read_code_line(input.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("exactly 6 digits"), "{err}");
    }
}
