use crate::account::AccountOwner;
use crate::auth;
use crate::cli;
use crate::config;
use crate::output::{print, println};
use crate::sync_core::access::{self, Location};
use crate::sync_core::upgrade;

/// The refusal for a reset that cannot ask to confirm, such as in a script.
/// `outcome` says what was left as it was and why the reset needs care.
fn needs_yes(globals: &config::GlobalArgs, command: &str, outcome: &str) -> anyhow::Error {
    crate::NeedsUserError(format!(
        "`{}` needs `--yes` when kei cannot ask you to confirm, such as in a script. {outcome}",
        cli::command_for_config(command, globals.config_source.recovery_path())
    ))
    .into()
}

/// Run the reset-state command: start the account's state over after
/// checking it belongs to this account. The record of saved copies is kept,
/// so the next sync takes them over instead of downloading them again.
pub(crate) async fn run_reset_state(
    yes: bool,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let (username, _, domain, cookie_dir) =
        config::resolve_auth(globals, &cli::PasswordArgs::default(), toml)?;
    crate::config::require_apple_id(&username)?;
    let location = Location::resolve(&cookie_dir, &username, domain.as_str()).await?;
    if !location.exists() {
        println!("No state database found at {}", location.current.display());
        return Ok(());
    }
    let owner = AccountOwner::configured(&username, domain.as_str());
    access::check_existing(&location, &owner).await?;
    let directory = super::download_directory(toml);
    // A previous release's state records absolute paths, read against the
    // download folder. Without one its list of saved files would be lost,
    // so nothing is changed (#1168).
    if !location.current_exists() && directory.is_none() {
        anyhow::bail!(crate::NeedsUserError(format!(
            "{} Then run `{}` again.",
            upgrade::PREVIOUS_NEEDS_DIRECTORY,
            cli::command_for_config("reset state", globals.config_source.recovery_path())
        )));
    }

    if !yes {
        use std::io::Write;
        if !input_mode.can_prompt() {
            return Err(needs_yes(
                globals,
                "reset state",
                "The state database was not changed.",
            ));
        }
        println!("This will reset the state database at:");
        for path in [&location.current, &location.legacy] {
            if path.exists() {
                println!("  {}", path.display());
            }
        }
        println!();
        println!("The next sync lists every library again.");
        println!(
            "The list of saved files is kept, so the next sync takes them over instead of downloading them again."
        );
        print!("Are you sure? [y/N] ");
        std::io::stdout().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    let lock = access::AccountLock {
        cookie_dir: &cookie_dir,
        username: &username,
        realm: domain.as_str(),
    };
    let report = upgrade::reset(&location, &owner, directory.as_deref(), lock).await?;
    println!(
        "State database reset. {} saved file{} kept for the next sync to take over; any it does not take over are listed by `{}`.",
        report.carried,
        if report.carried == 1 { " is" } else { "s are" },
        cli::command_for_config("status --leftovers", globals.config_source.recovery_path())
    );
    if report.deleted > 0 {
        println!(
            "kei also keeps its record of {} saved file{} of photos deleted in iCloud.",
            report.deleted,
            if report.deleted == 1 { "" } else { "s" }
        );
    }
    Ok(())
}

/// Run the reset-sync-token command.
///
/// `yes` skips the confirmation prompt. Without it, prompts on a TTY and
/// errors under non-interactive use, mirroring `reset state`. Forgetting the
/// saved positions makes the next sync list every library again, which on a
/// 100k-asset library is slow; the confirmation keeps a typo from
/// triggering that work by accident. Saved files and their records stay.
pub(crate) async fn run_reset_sync_token(
    yes: bool,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let (location, state) = super::core_state(globals, toml).await?;
    let Some(state) = state else {
        println!("No state database found at {}", location.current.display());
        return Ok(());
    };

    if !yes {
        use std::io::Write;
        if !input_mode.can_prompt() {
            return Err(needs_yes(
                globals,
                "reset sync-token",
                "Nothing was changed. A reset makes the next sync list every photo and video again, which can take a long time on a large library.",
            ));
        }
        println!(
            "This will make the next sync list every library again. It changes the state database at:"
        );
        println!("  {}", location.current.display());
        println!();
        println!(
            "Listing a large library can take a long time. Downloaded files and their records are kept."
        );
        print!("Are you sure? [y/N] ");
        std::io::stdout().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    let cleared = state.forget_positions().await?;
    if cleared == 0 {
        println!("No library listing to reset. The next sync lists every library from the start.");
    } else {
        println!(
            "Library listing reset. The next sync lists {cleared} librar{} again from the start.",
            if cleared == 1 { "y" } else { "ies" }
        );
    }
    Ok(())
}

/// Run the reset-leftovers command: forget the files the upgrade did not
/// take over. The files themselves stay on disk.
pub(crate) async fn run_reset_leftovers(
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<()> {
    let (location, state) = super::core_state(globals, toml).await?;
    let Some(state) = state else {
        println!("No state database found at {}", location.current.display());
        return Ok(());
    };
    let forgotten = state.forget_leftovers().await?;
    println!(
        "Dismissed {forgotten} leftover file{}. The files stay on disk.",
        if forgotten == 1 { "" } else { "s" }
    );
    Ok(())
}

/// Run the reset-session command: discard the local session so the next
/// `kei login` starts from a clean slate.
///
/// `yes` skips the confirmation prompt. Without it, prompts on a TTY and
/// errors under non-interactive use, mirroring `reset sync-token`.
/// Discarding the session (including trust tokens) forces the next
/// `kei login` to run the full password + 2FA flow; the stored password
/// and the state database are kept.
pub(crate) async fn run_reset_session(
    yes: bool,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<()> {
    // Reset never authenticates; resolve_auth only reads the password from
    // CLI/env args, so empty PasswordArgs are fine here.
    let password_args = cli::PasswordArgs::default();
    let (username, _, domain, cookie_directory) =
        config::resolve_auth(globals, &password_args, toml)?;

    crate::config::require_apple_id(&username)?;

    let state_guard =
        auth::session::SessionStateGuard::acquire(&cookie_directory, &username, domain.as_str())
            .await?;
    let files = state_guard.files();
    let existing: Vec<_> = files.iter().filter(|p| p.exists()).collect();

    // Nothing to remove: report and exit before the lock and the `--yes`
    // guard, mirroring the no-DB early return of the other reset subcommands.
    if existing.is_empty() {
        println!(
            "No saved session found in {}; nothing to reset.",
            cookie_directory.display()
        );
        return Ok(());
    }

    if !yes {
        use std::io::IsTerminal;
        use std::io::Write;
        if !std::io::stdin().is_terminal() {
            return Err(needs_yes(
                globals,
                "reset session",
                "Nothing was removed. After a reset, the next sign-in needs your password and a two-factor code again.",
            ));
        }
        println!("This will delete the saved iCloud session:");
        for path in &existing {
            println!("  {}", path.display());
        }
        println!();
        println!("The next sign-in needs your password and a two-factor code again.");
        println!("Your saved password and the state database are kept.");
        print!("Are you sure? [y/N] ");
        std::io::stdout().flush()?;

        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    let removed = state_guard.discard().await?;
    for path in &removed {
        println!("Removed {}", path.display());
    }
    println!(
        "Session reset. Run `{}` to sign in again.",
        cli::command_for_config("login", globals.config_source.recovery_path())
    );

    Ok(())
}
