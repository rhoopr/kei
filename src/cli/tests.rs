use super::*;
use clap::Parser;
use std::path::PathBuf;

mod auth;
mod commands;
mod refusals;
mod sync_flags;

fn parse(args: &[&str]) -> Cli {
    Cli::try_parse_from(args).unwrap()
}

fn assert_removed_sync_flag(args: &[&str]) {
    let err = Cli::try_parse_from(args).expect_err("removed sync flag must fail to parse");
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}

fn assert_removed_global_option(option: &str, value: &str) {
    let err = Cli::try_parse_from(["kei", option, value])
        .expect_err("removed global option must fail to parse");
    assert_eq!(err.kind(), clap::error::ErrorKind::UnknownArgument);
}

fn assert_removed_sync_option(tail: &[&str]) {
    let mut args = vec!["kei"];
    args.extend_from_slice(tail);
    assert_removed_sync_flag(&args);
}

fn base_args() -> Vec<&'static str> {
    vec!["kei", "sync"]
}

/// Scrub auth-related env vars for the duration of the returned guard so
/// tests that exercise clap's flag parsing don't get contaminated when the
/// developer has `ICLOUD_USERNAME` / `ICLOUD_PASSWORD` exported (via
/// `.env` sourcing for live tests). A process-wide mutex serializes
/// concurrent calls to this helper.
///
/// Note that this only protects against other callers of `scrub_auth_env`.
/// `setenv`/`getenv` on POSIX aren't thread-safe against each other, so an
/// unrelated test reading an env var while the guard is mutating could
/// theoretically race. The CLI unit tests only touch these two vars via
/// clap's `env = "..."` attributes during `try_parse_from`, which happens
/// synchronously on one thread per test — so in practice the guard is
/// sufficient for this suite. If a future test reads env from another
/// thread, it needs to coordinate through the same mutex.
fn scrub_auth_env() -> AuthEnvGuard {
    use std::sync::Mutex;
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev_user = std::env::var("ICLOUD_USERNAME").ok();
    let prev_pw = std::env::var("ICLOUD_PASSWORD").ok();
    // SAFETY: the enclosing MutexGuard serializes every other caller of
    // scrub_auth_env, and the test suite does not read these env vars
    // from separate threads.
    unsafe {
        std::env::remove_var("ICLOUD_USERNAME");
        std::env::remove_var("ICLOUD_PASSWORD");
    }
    AuthEnvGuard {
        _lock: guard,
        prev_user,
        prev_pw,
    }
}

struct AuthEnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    prev_user: Option<String>,
    prev_pw: Option<String>,
}

impl Drop for AuthEnvGuard {
    fn drop(&mut self) {
        // SAFETY: still holding the static mutex, so restoration is
        // exclusive under the same "no cross-thread readers" condition
        // described on scrub_auth_env.
        unsafe {
            if let Some(v) = self.prev_user.take() {
                std::env::set_var("ICLOUD_USERNAME", v);
            }
            if let Some(v) = self.prev_pw.take() {
                std::env::set_var("ICLOUD_PASSWORD", v);
            }
        }
    }
}
