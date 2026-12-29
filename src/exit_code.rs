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
// 6: iCloud is busy (HTTP 429 or 5xx) and kei gave up for now; run again
//    later.
// 128 + signal: a one-shot run stopped by a signal (130 SIGINT, 143 SIGTERM).

/// Exit code for authentication failures.
const EXIT_AUTH: u8 = 3;
/// Exit code for terminal Apple authentication states that need operator action.
const EXIT_TERMINAL_AUTH: u8 = 4;
/// Exit code for a cycle that ran but left copies failed or a library unread.
const EXIT_PARTIAL: u8 = 5;
/// Exit code for iCloud refusing kei as busy (HTTP 429 or 5xx) after its
/// retries. Nothing needs the user but time: run kei again later.
const EXIT_BUSY: u8 = 6;

/// A one-shot cycle ran, but some copies failed or a library could not be
/// read. Holds the message shown to the user.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct PartialSyncError(pub(crate) String);

/// A one-shot cycle ran, but every failure was iCloud refusing kei as busy.
/// Nothing needs the user but time. Holds the message shown to the user.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct BusySyncError(pub(crate) String);

/// A command that cannot go on until the user acts, such as a missing
/// `--yes` or a malformed two-factor code. Not a bug in kei, so it exits 1
/// with no bug-report footer. Holds the message shown to the user.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct NeedsUserError(pub(crate) String);

/// Maps a fatal `Err` from `run` to an exit code and decides whether to log it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExitClassification {
    Partial,
    /// iCloud was busy and kei gave up for now. Signing in does not need
    /// the user, so this is not [`Self::Auth`].
    Busy,
    Auth,
    TwoFactor,
    TerminalAuth,
    /// A one-shot run stopped by a signal; carries the exit code.
    Stopped(u8),
    /// Not a bug in kei: the user needs to act, as for a full data folder or
    /// a [`NeedsUserError`]. Exit 1 with no bug-report footer.
    NeedsUser,
    /// Another kei run holds the account lock. Exits like
    /// [`Self::NeedsUser`].
    OtherRun,
    Other,
}

impl ExitClassification {
    pub(super) const fn exit_code(self) -> u8 {
        match self {
            Self::Partial => EXIT_PARTIAL,
            Self::Busy => EXIT_BUSY,
            Self::Auth | Self::TwoFactor => EXIT_AUTH,
            Self::TerminalAuth => EXIT_TERMINAL_AUTH,
            Self::Stopped(code) => code,
            Self::NeedsUser | Self::OtherRun | Self::Other => 1,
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
    if let Some(auth) = e.downcast_ref::<auth::error::AuthError>() {
        if auth.is_two_factor_required() {
            ExitClassification::TwoFactor
        } else if auth.is_terminal_apple_auth() {
            ExitClassification::TerminalAuth
        } else if auth.is_transient_apple_failure() {
            // Apple's sign-in service is busy: run again later. Exit 3 would
            // tell alerts that the user has to sign in.
            ExitClassification::Busy
        } else if auth.is_lock_contention() {
            // Not a sign-in problem.
            ExitClassification::OtherRun
        } else {
            ExitClassification::Auth
        }
    } else if let Some(stopped) = e.downcast_ref::<shutdown::Stopped>() {
        ExitClassification::Stopped(stopped.exit_code())
    } else if e.downcast_ref::<PartialSyncError>().is_some() {
        ExitClassification::Partial
    } else if e.downcast_ref::<BusySyncError>().is_some() {
        ExitClassification::Busy
    } else if e.downcast_ref::<NeedsUserError>().is_some()
        || e.downcast_ref::<crate::disk_space::full::DataFolderFull>()
            .is_some()
    {
        ExitClassification::NeedsUser
    } else if crate::icloud::photos::session::is_busy_error(e) {
        // iCloud was too busy to open the library, before any sync cycle.
        ExitClassification::Busy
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
