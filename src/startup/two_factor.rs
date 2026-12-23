//! Waiting for a 2FA code submitted by `kei login submit-code`.

use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::Context;

use super::session::{AuthErrorClass, classify_auth_error};
use crate::auth;
use crate::auth::error::{AuthError, SignInError, SignInFailure};

/// Interval between polls when waiting for a 2FA code submission.
const TWO_FA_POLL_SECS: u64 = 5;

/// How often the log repeats that kei is still waiting for a code. The wait
/// has no end: an unattended kei keeps waiting, and reports it in health,
/// until a code arrives or it is stopped.
const TWO_FA_REMINDER_SECS: u64 = 60 * 60;

/// First and longest pause before signing in is tried again when Apple is
/// busy or cannot be reached. The pause doubles in between.
const SIGN_IN_RETRY: Duration = Duration::from_secs(60);
const SIGN_IN_RETRY_MAX: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy, Debug)]
struct WaitConfig {
    poll_interval: Duration,
    reminder_interval: Duration,
}

impl Default for WaitConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(TWO_FA_POLL_SECS),
            reminder_interval: Duration::from_secs(TWO_FA_REMINDER_SECS),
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
async fn wait_for_2fa_submit(
    cookie_dir: &Path,
    username: &str,
    config: WaitConfig,
    realm: &str,
    instructions: &str,
) -> anyhow::Result<()> {
    let signal_paths = auth_signal_paths(cookie_dir, username, realm);
    let initial = read_auth_signal_snapshot(&signal_paths).await?;
    let session_path = &signal_paths[0];

    tracing::info!(
        session_path = %session_path.display(),
        wait_mode = "auth_state_update",
        poll_secs = config.poll_interval.as_secs(),
        "Waiting for a two-factor code; follow the steps shown above"
    );

    let mut next_reminder = tokio::time::Instant::now() + config.reminder_interval;
    loop {
        tokio::time::sleep(config.poll_interval).await;

        let current = read_auth_signal_snapshot(&signal_paths).await?;
        if current != initial {
            tracing::debug!(
                session_path = %session_path.display(),
                wait_mode = "auth_state_update",
                "Auth state updated, retrying authentication"
            );
            return Ok(());
        }
        if tokio::time::Instant::now() >= next_reminder {
            next_reminder += config.reminder_interval;
            tracing::warn!(
                "Still waiting for a two-factor code. {instructions} Use the same data directory ({})",
                cookie_dir.display()
            );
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
///
/// When Apple is busy or cannot be reached, `auth_fn` is tried again until
/// Apple answers. Going back to waiting for a change instead could wait
/// forever: the change that woke kei may have been the code.
pub(super) async fn wait_and_retry_2fa<T, F, Fut>(
    cookie_dir: &Path,
    username: &str,
    auth_fn: F,
    realm: &str,
    instructions: &str,
) -> Result<T, SignInError>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, SignInError>>,
{
    let config = WaitConfig::default();

    loop {
        wait_for_2fa_submit(cookie_dir, username, config, realm, instructions)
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

        let mut lock_attempts = 0;
        let mut retry_delay = SIGN_IN_RETRY;
        loop {
            let e = match (auth_fn)().await {
                Ok(result) => return Ok(result),
                Err(e) => e,
            };
            match classify_auth_error(&e) {
                AuthErrorClass::TwoFactorRequired => {
                    tracing::debug!("Session not yet trusted, continuing to wait...");
                    break;
                }
                AuthErrorClass::LockContention => {
                    lock_attempts += 1;
                    if lock_attempts == 3 {
                        tracing::debug!("Lock still held after retries, resuming wait...");
                        break;
                    }
                    tracing::debug!("Lock held by another process, retrying...");
                    tokio::time::sleep(config.poll_interval).await;
                }
                class if class == AuthErrorClass::AppleBusy || is_network_failure(&e) => {
                    tracing::warn!(
                        error = %e,
                        retry_delay_secs = retry_delay.as_secs(),
                        "Could not reach Apple's sign-in service, or it is busy; kei tries again"
                    );
                    tokio::time::sleep(retry_delay).await;
                    retry_delay = (retry_delay * 2).min(SIGN_IN_RETRY_MAX);
                }
                _ => return Err(e),
            }
        }
    }
}

/// Whether a sign-in failed because a request did not reach Apple or its
/// answer did not arrive, as when the network is down. Such a failure is
/// [`SignInFailure::Other`]; only an answer kei could not read is an
/// [`AuthError`].
fn is_network_failure(error: &SignInError) -> bool {
    let error = match error.failure() {
        SignInFailure::Auth(AuthError::Http(error)) => Some(&**error),
        SignInFailure::Other(error) => error.downcast_ref::<reqwest::Error>(),
        SignInFailure::Auth(_) | SignInFailure::RetryWithCleanAuth(_) => None,
    };
    error.is_some_and(|error| {
        error.is_connect() || error.is_timeout() || error.is_request() || error.is_body()
    })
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

    /// The wait has no end of its own: it ends when the saved session
    /// changes, as `kei login submit-code` changes it.
    #[tokio::test(start_paused = true)]
    async fn a_wait_lasts_until_the_session_changes() {
        let dir = tempfile::tempdir().unwrap();
        let [_, session, _] =
            auth::session::persisted_auth_files(dir.path(), "user@test.com", "com");
        std::fs::write(&session, b"{}").unwrap();
        let config = WaitConfig {
            poll_interval: Duration::from_secs(60),
            reminder_interval: Duration::from_secs(3600),
        };
        let wait = wait_for_2fa_submit(dir.path(), "user@test.com", config, "com", "");
        tokio::pin!(wait);
        tokio::select! {
            result = &mut wait => panic!("the wait ended on its own: {result:?}"),
            () = tokio::time::sleep(Duration::from_secs(2 * 24 * 3600)) => {}
        }
        std::fs::write(&session, br#"{"trusted":true}"#).unwrap();
        wait.await.unwrap();
    }

    #[tokio::test]
    async fn a_wait_without_a_saved_session_exits_as_a_sign_in_problem() {
        let dir = tempfile::tempdir().unwrap();
        let config = WaitConfig::default();
        let error = wait_for_2fa_submit(dir.path(), "user@test.com", config, "com", "")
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

    /// Apple being busy or out of reach when kei signs in after a code
    /// arrives does not end the wait. kei signs in again without another
    /// change to the saved session, because that change may have been the
    /// code. An error a retry cannot fix still ends it.
    #[tokio::test]
    async fn a_busy_or_unreachable_apple_does_not_end_the_wait() {
        // A connection refused on a port nothing listens on.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = listener.local_addr().unwrap();
        drop(listener);
        let unreachable = reqwest::Client::new()
            .get(format!("http://{closed}/"))
            .send()
            .await
            .unwrap_err();
        let unreachable = SignInError::from(auth::session::RequestError::from(unreachable));
        let busy = || {
            SignInError::from(AuthError::ServiceError {
                code: "http_503".into(),
                message: "busy".into(),
            })
        };
        let run = |answers: Vec<Result<(), SignInError>>| async move {
            let dir = tempfile::tempdir().unwrap();
            let [_, session, _] =
                auth::session::persisted_auth_files(dir.path(), "user@test.com", "com");
            std::fs::write(&session, b"{}").unwrap();
            let answers = std::sync::Mutex::new(answers.into_iter());
            let wait = wait_and_retry_2fa(
                dir.path(),
                "user@test.com",
                || {
                    let answer = answers.lock().unwrap().next().expect("no more sign-ins");
                    async move { answer }
                },
                "com",
                "",
            );
            tokio::pin!(wait);
            tokio::select! {
                _ = &mut wait => panic!("the wait ended before the session changed"),
                () = tokio::time::sleep(Duration::from_secs(60)) => {}
            }
            std::fs::write(&session, br#"{"trusted":true}"#).unwrap();
            tokio::time::timeout(Duration::from_secs(3600), wait)
                .await
                .expect("kei signs in again on its own")
        };
        tokio::time::pause();
        run(vec![Err(busy()), Err(unreachable), Err(busy()), Ok(())])
            .await
            .unwrap();
        run(vec![Err(
            AuthError::FailedLogin("wrong password".into()).into()
        )])
        .await
        .unwrap_err();
    }
}
