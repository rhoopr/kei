//! Exit codes and how errors map to them.

use crate::{auth, cli, shutdown};

// Exit codes. `docs/backup-maintenance.md#exit-codes` lists them all; keep
// the two in step.
//
// 0: the cycle ran and is healthy; owed work may remain (see report.json
//    `backup`). Also a requested stop in watch mode or `kei service run`.
// 1: kei could not run the cycle: config, state, startup, a missing album,
//    or another kei run holds the account lock.
// 2: command-line usage error (clap).
// 3, 4: authentication.
// 5: partial: the cycle ran, but some copies failed or a library could not
//    be read.
// 128 + signal: a one-shot run stopped by a signal (130 SIGINT, 143 SIGTERM).

/// Exit code for authentication failures.
const EXIT_AUTH: u8 = 3;
/// Exit code for terminal Apple authentication states that need operator action.
const EXIT_TERMINAL_AUTH: u8 = 4;
/// Exit code for a cycle that ran but left copies failed or a library unread.
const EXIT_PARTIAL: u8 = 5;

/// A one-shot cycle ran, but some copies failed or a library could not be
/// read. Holds the message shown to the user.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct PartialSyncError(pub(crate) String);

/// A command that cannot go on until the user changes how they run it, such
/// as a missing `--yes` or a malformed two-factor code. Not a bug in kei, so
/// it exits 1 with no bug-report footer. Holds the message shown to the user.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct UsageError(pub(crate) String);

/// Maps a fatal `Err` from `run` to an exit code and decides whether to log it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExitClassification {
    Partial,
    Auth,
    TwoFactor,
    TerminalAuth,
    /// A one-shot run stopped by a signal; carries the exit code.
    Stopped(u8),
    /// The data folder ran out of space. Not a bug in kei, so no bug-report
    /// footer.
    DataFolderFull,
    /// Another kei run holds the account lock. Not a sign-in problem and
    /// not a bug, so exit 1 with no bug-report footer.
    LockContention,
    /// How the command was run needs to change. Not a bug, so no bug-report
    /// footer.
    Usage,
    Other,
}

impl ExitClassification {
    pub(super) const fn exit_code(self) -> u8 {
        match self {
            Self::Partial => EXIT_PARTIAL,
            Self::Auth | Self::TwoFactor => EXIT_AUTH,
            Self::TerminalAuth => EXIT_TERMINAL_AUTH,
            Self::Stopped(code) => code,
            Self::DataFolderFull | Self::LockContention | Self::Usage | Self::Other => 1,
        }
    }

    /// A requested stop is not an error; it is logged as a warning instead.
    pub(super) const fn should_log(self) -> bool {
        !matches!(self, Self::Stopped(_))
    }

    pub(super) const fn should_suggest_diagnostics(self) -> bool {
        matches!(self, Self::Other)
    }
}

pub(super) fn classify_exit_error(e: &anyhow::Error) -> ExitClassification {
    if e.downcast_ref::<auth::error::AuthError>()
        .is_some_and(auth::error::AuthError::is_two_factor_required)
    {
        ExitClassification::TwoFactor
    } else if e
        .downcast_ref::<auth::error::AuthError>()
        .is_some_and(auth::error::AuthError::is_terminal_apple_auth)
    {
        ExitClassification::TerminalAuth
    } else if e
        .downcast_ref::<auth::error::AuthError>()
        .is_some_and(auth::error::AuthError::is_lock_contention)
    {
        ExitClassification::LockContention
    } else if let Some(stopped) = e.downcast_ref::<shutdown::Stopped>() {
        ExitClassification::Stopped(stopped.exit_code())
    } else if e.downcast_ref::<UsageError>().is_some() {
        ExitClassification::Usage
    } else if e.downcast_ref::<PartialSyncError>().is_some() {
        ExitClassification::Partial
    } else if e.downcast_ref::<auth::error::AuthError>().is_some() {
        ExitClassification::Auth
    } else if e
        .downcast_ref::<crate::disk_space::full::DataFolderFull>()
        .is_some()
    {
        ExitClassification::DataFolderFull
    } else {
        ExitClassification::Other
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CliParseRenderStream {
    Stdout,
    Stderr,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct CliParseExit<'a> {
    pub(super) rendered: &'a str,
    pub(super) code: u8,
    pub(super) stream: CliParseRenderStream,
}

/// Classify clap/CLI parser exits before normal runtime error handling.
///
/// Help/version are successful parse exits that must print to stdout. Invalid
/// arguments must preserve clap's stderr routing and concrete exit code. Keep
/// this separate from [`classify_exit_error`] so CLI parse behavior does not
/// accidentally fall through to the generic `anyhow` exit classifier.
pub(super) fn classify_cli_parse_exit(e: &anyhow::Error) -> Option<CliParseExit<'_>> {
    let parse_err = e.downcast_ref::<cli::ParseCliError>()?;
    Some(CliParseExit {
        rendered: parse_err.rendered(),
        code: u8::try_from(parse_err.exit_code()).unwrap_or(1),
        stream: if parse_err.use_stderr() {
            CliParseRenderStream::Stderr
        } else {
            CliParseRenderStream::Stdout
        },
    })
}

#[cfg(test)]
mod tests;
