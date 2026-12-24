//! Friendly narration lines printed to stderr.
//!
//! Tracing in friendly mode is filtered to WARN+, so successful sync events
//! never reach the user via logging. This module fills that gap with
//! short lines printed to stderr.
//!
//! Off mode is a strict no-op: nothing is written, no allocation, no lock
//! contention.

use std::io::Write;

use crate::personality::Mode;

/// Write a single narration line to `w`, appending a newline. In off mode
/// this is a no-op and `w` is not touched.
fn line<W: Write>(w: &mut W, mode: Mode, text: &str) -> std::io::Result<()> {
    if !mode.is_friendly() {
        return Ok(());
    }
    writeln!(w, "{text}")
}

/// Print a narration line to stderr in friendly mode.
pub fn line_to_stderr(mode: Mode, text: &str) {
    // A closed or failing stderr must not abort the sync. Stderr locks itself
    // for each write, so off mode takes no lock.
    let _ = line(&mut std::io::stderr(), mode, text);
}

/// Post-auth narration: confirms the account that just authenticated.
/// Scrollback-stable: a `✓` checkmark prefix marks each phase boundary so the
/// run reads as a sequence of completed steps once the bar clears.
pub fn auth_ok_to_stderr(mode: Mode, username: &str) {
    line_to_stderr(mode, &format!("✓ Authenticated as {username}"));
}

/// Post-library-resolve narration: how many libraries kei is going to walk.
/// Asset and album totals aren't known until streaming enumeration finishes,
/// so this line stays at the library-count level.
pub fn libraries_resolved_to_stderr(mode: Mode, library_count: usize) {
    line_to_stderr(mode, &libraries_resolved_line(library_count));
}

fn libraries_resolved_line(library_count: usize) -> String {
    match library_count {
        0 => "No libraries available; nothing to sync.".to_string(),
        1 => "✓ Listed 1 library".to_string(),
        n => format!("✓ Listed {n} libraries"),
    }
}

/// First-Ctrl+C acknowledgement. Friendly mode filters `tracing::info` to
/// WARN+, so the shutdown handler's existing log lines are silent here -
/// without this narration the user sees no response and assumes the app
/// has hung. The off path keeps the original tracing lines for journals.
pub fn stop_signal_to_stderr(mode: Mode) {
    line_to_stderr(
        mode,
        "Stopping. Downloads in progress keep their partial files for the next run. Press Ctrl+C again to exit immediately.",
    );
}

/// Confirms a visible retry recovered so the prior warning doesn't sit in
/// scrollback as the last thing the user saw before downloads
/// resumed. Off mode is silent.
pub fn back_on_track_to_stderr(mode: Mode) {
    line_to_stderr(mode, BACK_ON_TRACK_LINE);
}

/// Friendly framing for the 2FA prompt. Printed once before
/// `Enter 2FA code (or press Enter to request a new code):`, so the user
/// understands a push has been sent and what they're being asked to type.
/// Off mode preserves today's bare prompt for scripted consumers.
pub fn two_fa_prompt_to_stderr(mode: Mode) {
    line_to_stderr(mode, TWO_FA_PROMPT_LINE);
}

const BACK_ON_TRACK_LINE: &str = "Back on track.";
const TWO_FA_PROMPT_LINE: &str =
    "Sent a code to your trusted devices. Approve the push and enter the 6-digit code below.";

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(mode: Mode, f: impl FnOnce(&mut Vec<u8>, Mode)) -> String {
        let mut buf = Vec::new();
        f(&mut buf, mode);
        String::from_utf8(buf).expect("narration writes valid utf-8")
    }

    #[test]
    fn off_mode_writes_nothing() {
        let out = capture(Mode::Off, |w, m| {
            line(w, m, "anything").expect("never errors in off");
        });
        assert!(out.is_empty(), "off mode must not write to the buffer");
    }

    #[test]
    fn friendly_mode_writes_line_with_newline() {
        let out = capture(Mode::Friendly, |w, m| {
            line(w, m, "hello there").expect("write should succeed");
        });
        assert_eq!(out, "hello there\n");
    }

    #[test]
    fn friendly_mode_multiple_lines_concatenate() {
        let out = capture(Mode::Friendly, |w, m| {
            line(w, m, "first").unwrap();
            line(w, m, "second").unwrap();
        });
        assert_eq!(out, "first\nsecond\n");
    }

    #[test]
    fn stop_signal_off_mode_writes_nothing() {
        let out = capture(Mode::Off, |w, m| {
            // Mirror line() with the same body stop_signal_to_stderr writes.
            line(
                w,
                m,
                "Stopping. Downloads in progress keep their partial files for the next run. Press Ctrl+C again to exit immediately.",
            )
            .unwrap();
        });
        assert!(out.is_empty());
    }

    #[test]
    fn stop_signal_friendly_writes_full_line() {
        let out = capture(Mode::Friendly, |w, m| {
            line(
                w,
                m,
                "Stopping. Downloads in progress keep their partial files for the next run. Press Ctrl+C again to exit immediately.",
            )
            .unwrap();
        });
        assert_eq!(
            out,
            "Stopping. Downloads in progress keep their partial files for the next run. Press Ctrl+C again to exit immediately.\n",
        );
    }

    #[test]
    fn libraries_resolved_singular_and_plural() {
        for (count, expected) in [
            (0, "No libraries available; nothing to sync."),
            (1, "✓ Listed 1 library"),
            (2, "✓ Listed 2 libraries"),
        ] {
            assert_eq!(libraries_resolved_line(count), expected);
        }
    }
}
