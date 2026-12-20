//! Waiting for a 2FA code submitted by `kei login submit-code`.

use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::Context;

use super::session::{AuthErrorClass, classify_auth_error};
use crate::auth;
use crate::auth::error::{AuthError, SignInError};

/// Interval between polls when waiting for a 2FA code submission.
const TWO_FA_POLL_SECS: u64 = 5;

/// Maximum time to wait for `submit-code` to update persisted auth state.
const TWO_FA_WAIT_TIMEOUT_SECS: u64 = 10 * 60;

#[derive(Clone, Copy, Debug)]
struct WaitConfig {
    poll_interval: Duration,
    timeout: Duration,
}

impl Default for WaitConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(TWO_FA_POLL_SECS),
            timeout: Duration::from_secs(TWO_FA_WAIT_TIMEOUT_SECS),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct AuthSignalSnapshot {
    modified: Option<SystemTime>,
    contents: Option<Vec<u8>>,
}

fn auth_signal_paths(cookie_dir: &Path, username: &str, realm: &str) -> [std::path::PathBuf; 3] {
    let [cookie, session, cache] = auth::session::persisted_auth_files(cookie_dir, username, realm);
    [session, cookie, cache]
}

async fn read_required_session_signal(session_path: &Path) -> anyhow::Result<AuthSignalSnapshot> {
    let contents = tokio::fs::read(session_path).await.map_err(|e| {
        let reason = match e.kind() {
            std::io::ErrorKind::NotFound => "missing",
            std::io::ErrorKind::PermissionDenied => "unreadable",
            _ => "unavailable",
        };
        anyhow::anyhow!(
            "Cannot wait for your two-factor code because the saved session file is {reason}: {path}. \
             Follow the two-factor steps shown above, then restart the service or run kei again. Error: {e}",
            path = session_path.display()
        )
    })?;

    let modified = tokio::fs::metadata(session_path)
        .await
        .with_context(|| {
            format!(
                "Cannot wait for your two-factor code because the saved session file is unavailable: {}",
                session_path.display()
            )
        })?
        .modified()
        .with_context(|| {
            format!(
                "Cannot wait for your two-factor code because kei cannot read when the saved session file last changed: {}",
                session_path.display()
            )
        })?;

    Ok(AuthSignalSnapshot {
        modified: Some(modified),
        contents: Some(contents),
    })
}

async fn read_optional_auth_signal(path: &Path) -> AuthSignalSnapshot {
    let modified = tokio::fs::metadata(path)
        .await
        .and_then(|m| m.modified())
        .ok();
    let contents = tokio::fs::read(path).await.ok();
    AuthSignalSnapshot { modified, contents }
}

async fn read_auth_signal_snapshot(
    paths: &[std::path::PathBuf],
) -> anyhow::Result<Vec<AuthSignalSnapshot>> {
    let Some((session_path, optional_paths)) = paths.split_first() else {
        return Ok(Vec::new());
    };

    let mut snapshot = Vec::with_capacity(paths.len());
    snapshot.push(read_required_session_signal(session_path).await?);
    for path in optional_paths {
        snapshot.push(read_optional_auth_signal(path).await);
    }
    Ok(snapshot)
}

/// Wait for `submit-code` to update persisted auth state, with no network traffic.
///
/// Polls the session, cookie jar, and validation cache every 5 seconds. Most
/// Apple 2FA flows update session headers during trust, but the Extended Device
/// Protection 409 shape can accept the code without changing the session file.
/// `submit-code` still writes a fresh validation cache after accountLogin
/// succeeds, and that is enough to wake the service loop so it can retry auth.
async fn wait_for_2fa_submit_until(
    cookie_dir: &Path,
    username: &str,
    config: WaitConfig,
    deadline: tokio::time::Instant,
    realm: &str,
) -> anyhow::Result<()> {
    let signal_paths = auth_signal_paths(cookie_dir, username, realm);
    let initial = read_auth_signal_snapshot(&signal_paths).await?;
    let session_path = &signal_paths[0];

    tracing::info!(
        session_path = %session_path.display(),
        wait_mode = "auth_state_update",
        timeout_secs = config.timeout.as_secs(),
        poll_secs = config.poll_interval.as_secs(),
        "Waiting for a two-factor code; follow the steps shown above"
    );

    loop {
        let remaining = deadline
            .checked_duration_since(tokio::time::Instant::now())
            .unwrap_or_default();
        if remaining.is_zero() {
            tracing::warn!(
                session_path = %session_path.display(),
                wait_mode = "auth_state_update",
                timeout_secs = config.timeout.as_secs(),
                "No two-factor code arrived in time"
            );
            anyhow::bail!(
                "No two-factor code arrived within {timeout_secs} seconds. Follow the two-factor steps \
                 shown above with the same data directory ({path}), then restart the service or run kei again.",
                timeout_secs = config.timeout.as_secs(),
                path = cookie_dir.display()
            );
        }

        tokio::time::sleep(config.poll_interval.min(remaining)).await;

        let current = read_auth_signal_snapshot(&signal_paths).await?;
        if current != initial {
            tracing::debug!(
                session_path = %session_path.display(),
                wait_mode = "auth_state_update",
                "Auth state updated, retrying authentication"
            );
            return Ok(());
        }
    }
}

/// A wait for a code that ended without one still means signing in needs
/// the user: it exits 3 like any other missing code, not 1 with the
/// bug-report footer. The message says why the wait ended.
fn wait_ended(error: anyhow::Error) -> SignInError {
    SignInError::other(
        anyhow::Error::new(AuthError::TwoFactorRequired).context(format!("{error:#}")),
    )
}

/// Wait for a 2FA code submission, then retry authentication.
///
/// Polls persisted auth state in a loop. After each auth-state change, retries
/// `auth_fn` up to 3 times, 5 seconds apart, because `submit-code` may still
/// hold the session lock when auth state changes. A false wakeup from
/// `get-code`'s SRP writes loops back to waiting when Apple still reports
/// 2FA required.
pub(super) async fn wait_and_retry_2fa<T, F, Fut>(
    cookie_dir: &Path,
    username: &str,
    auth_fn: F,
    realm: &str,
) -> Result<T, SignInError>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, SignInError>>,
{
    let config = WaitConfig::default();
    let deadline = tokio::time::Instant::now() + config.timeout;

    loop {
        wait_for_2fa_submit_until(cookie_dir, username, config, deadline, realm)
            .await
            .map_err(wait_ended)?;

        // Invalidate the validation cache so authenticate() actually checks
        // with Apple instead of returning stale cached data from before 2FA.
        let cache_path = auth::validation_cache_file_path(cookie_dir, username, realm);
        if cache_path.exists()
            && let Err(e) = tokio::fs::remove_file(&cache_path).await
        {
            tracing::debug!(error = %e, "Could not remove validation cache");
        }

        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(config.poll_interval).await;
            }
            match (auth_fn)().await {
                Ok(result) => return Ok(result),
                Err(e) => match classify_auth_error(&e) {
                    AuthErrorClass::TwoFactorRequired => {
                        tracing::debug!("Session not yet trusted, continuing to wait...");
                        break;
                    }
                    AuthErrorClass::LockContention => {
                        tracing::debug!("Lock held by another process, retrying...");
                    }
                    _ => return Err(e),
                },
            }
        }
        tracing::debug!("Lock still held after retries, resuming wait...");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exit_code(error: SignInError) -> (u8, bool, String) {
        let error = anyhow::Error::from(error);
        let class = crate::classify_exit_error(&error);
        (
            class.exit_code(),
            class.should_suggest_diagnostics(),
            format!("{error:#}"),
        )
    }

    #[tokio::test]
    async fn a_wait_that_runs_out_exits_as_a_sign_in_problem() {
        let dir = tempfile::tempdir().unwrap();
        let [_, session, _] =
            auth::session::persisted_auth_files(dir.path(), "user@test.com", "com");
        std::fs::write(&session, b"{}").unwrap();
        let config = WaitConfig {
            poll_interval: Duration::from_millis(10),
            timeout: Duration::ZERO,
        };
        let error = wait_for_2fa_submit_until(
            dir.path(),
            "user@test.com",
            config,
            tokio::time::Instant::now(),
            "com",
        )
        .await
        .unwrap_err();

        let (code, bug_footer, message) = exit_code(wait_ended(error));
        assert_eq!(code, 3);
        assert!(!bug_footer, "a missing code is not a kei bug");
        assert!(
            message.starts_with("No two-factor code arrived"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn a_wait_without_a_saved_session_exits_as_a_sign_in_problem() {
        let dir = tempfile::tempdir().unwrap();
        let error = wait_for_2fa_submit_until(
            dir.path(),
            "user@test.com",
            WaitConfig::default(),
            tokio::time::Instant::now(),
            "com",
        )
        .await
        .unwrap_err();

        let (code, bug_footer, message) = exit_code(wait_ended(error));
        assert_eq!(code, 3);
        assert!(!bug_footer);
        assert!(
            message.contains("saved session file is missing"),
            "{message}"
        );
    }
}
