#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use super::files::strip_session_routing_state_file;
use super::*;
use crate::auth::{self, responses};
use reqwest::cookie::CookieStore;

mod cookies;
mod lock;
mod saved_files;
mod sessions;

/// Return a unique temp directory for a session test.
///
/// Uses `tempfile` instead of a fixed path so
/// parallel test runs (and rapid sequential `cargo test` invocations)
/// never share lock files.
///
/// Returns `(TempDir, PathBuf)` -- the `TempDir` handle must be kept
/// alive for the test's duration to prevent early cleanup.
fn test_dir(_name: &str) -> (tempfile::TempDir, PathBuf) {
    let td = tempfile::tempdir().unwrap();
    let path = td.path().to_path_buf();
    (td, path)
}
