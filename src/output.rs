//! `print!`, `println!` and `eprintln!` for command output that do not crash
//! when the reader closes the other end early, as `kei status | head` does.
//!
//! The standard macros panic then. Import these by name in each module that
//! prints; the standard ones stay refused by clippy's `print_stdout` and
//! `print_stderr`.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write};

macro_rules! print_out {
    ($($arg:tt)*) => { $crate::output::to_stdout(format_args!($($arg)*)) };
}
macro_rules! print_out_line {
    () => { $crate::output::to_stdout(format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::output::to_stdout(format_args!("{}\n", format_args!($($arg)*)))
    };
}
macro_rules! print_err {
    ($($arg:tt)*) => { $crate::output::to_stderr(format_args!($($arg)*)) };
}
macro_rules! print_err_line {
    () => { $crate::output::to_stderr(format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::output::to_stderr(format_args!("{}\n", format_args!($($arg)*)))
    };
}
pub(crate) use {
    print_err as eprint, print_err_line as eprintln, print_out as print, print_out_line as println,
};

/// Print to stdout. The command carries on when nobody reads it any more, so
/// its exit status still says how it went.
///
/// # Panics
/// When stdout cannot be written for another reason, such as a full disk, as
/// the standard macros do: the output would be silently incomplete.
#[allow(
    clippy::panic,
    reason = "matches print!: incomplete output must not look complete"
)]
pub(crate) fn to_stdout(text: Arguments<'_>) {
    if let Err(error) = std::io::stdout().write_fmt(text)
        && error.kind() != ErrorKind::BrokenPipe
    {
        panic!("Could not write the output: {error}");
    }
}

/// Print to stderr. A failure is ignored: there is nowhere left to report it.
pub(crate) fn to_stderr(text: Arguments<'_>) {
    let _ = std::io::stderr().write_fmt(text);
}
