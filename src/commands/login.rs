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
        Some(cli::CodeInput::Given(code)) => checked_code(&code),
        Some(cli::CodeInput::Stdin) | None => {
            if input_mode.can_prompt() {
                print!("Enter the two-factor code: ");
                std::io::Write::flush(&mut std::io::stdout())?;
            }
            read_code_line(std::io::stdin().lock())
        }
    }
}

const MALFORMED_CODE: &str = "The two-factor code must have exactly 6 digits. Check the code on your Apple device and run the command again.";

/// The 6-digit code in `text`, from the argument, `KEI_TWO_FACTOR_CODE` or
/// standard input, with separators such as in "123 456" or "123-456" left
/// out. The error never echoes `text`.
fn checked_code(text: &str) -> anyhow::Result<String> {
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 6 {
        anyhow::bail!(crate::NeedsUserError(MALFORMED_CODE.to_owned()));
    }
    Ok(digits)
}

/// Read and validate one line holding a two-factor code. Errors never echo
/// what was read.
fn read_code_line(reader: impl std::io::BufRead) -> anyhow::Result<String> {
    use std::io::BufRead;

    let mut line = String::new();
    // Read one byte past the cap so an overlong line is rejected instead of
    // truncated into something that happens to hold 6 digits.
    let read = reader
        .take(MAX_CODE_LINE_BYTES + 1)
        .read_line(&mut line)
        .map_err(|e| {
            anyhow::anyhow!(
                "Could not read the two-factor code from standard input: {e}. \
                 Send only the 6-digit code, for example `echo 123456 | kei login submit-code`, and run the command again."
            )
        })?;
    if read == 0 || line.trim().is_empty() {
        anyhow::bail!(crate::NeedsUserError(
            "No two-factor code was given. Add it after `submit-code`, set KEI_TWO_FACTOR_CODE, \
             or send it on standard input, for example `echo 123456 | kei login submit-code`."
                .to_owned(),
        ));
    }
    if u64::try_from(read).unwrap_or(u64::MAX) > MAX_CODE_LINE_BYTES {
        anyhow::bail!(crate::NeedsUserError(MALFORMED_CODE.to_owned()));
    }
    checked_code(&line)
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
    fn a_code_without_exactly_6_digits_is_rejected() {
        for bad in ["12345", "1234567", "abcdef", "12-34"] {
            assert!(checked_code(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn overlong_line_is_rejected() {
        let input = "1".repeat(1024);
        let err = read_code_line(input.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("exactly 6 digits"), "{err}");
    }

    #[test]
    fn given_code_is_used_without_reading_stdin() {
        let code = resolve_submitted_code(
            Some(cli::CodeInput::Given("123-456".to_string())),
            crate::InputMode::NoInput,
        )
        .unwrap();
        assert_eq!(code, "123456");
    }

    /// A malformed code from the argument or `KEI_TWO_FACTOR_CODE` gets the
    /// error a malformed code from standard input gets, without echoing it.
    #[test]
    fn malformed_given_code_is_rejected_like_stdin_without_echoing_it() {
        let err = resolve_submitted_code(
            Some(cli::CodeInput::Given("9876543".to_string())),
            crate::InputMode::NoInput,
        )
        .unwrap_err()
        .to_string();
        let stdin_err = read_code_line(&b"9876543\n"[..]).unwrap_err().to_string();
        assert_eq!(err, stdin_err);
        assert!(!err.contains("9876543"), "{err}");
    }

    #[test]
    fn overlong_line_is_not_truncated_into_a_code() {
        // Six digits in the first 256 bytes must not be accepted when the
        // line goes on past the cap.
        let input = format!("123456{}7\n", " ".repeat(300));
        let err = read_code_line(input.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("exactly 6 digits"), "{err}");
    }
}
