//! Session authentication and recovery.
//!
//! Startup sign-in, the one re-authentication path taken whenever iCloud
//! refuses the session (at startup, mid-cycle, and after watch-mode idle),
//! 2FA waits, and idle lock handoffs. Whether an error means "iCloud refused
//! the session" is decided by [`is_session_error`] alone.

use super::photos::{init_photos_service, resolve_libraries};
use super::two_factor::wait_and_retry_2fa;
use crate::auth::error::{AuthError, SignInError, SignInFailure};
use crate::icloud::photos::session::{is_busy_error, is_session_error};
use crate::notifications::Notifier;
use crate::{auth, config, notifications};

/// Maximum number of re-authentication attempts before giving up.
pub(crate) const MAX_REAUTH_ATTEMPTS: u32 = 3;

/// Auth outcomes that change what session recovery does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AuthErrorClass {
    TwoFactorRequired,
    LockContention,
    SessionReset,
    AccountChanged,
    /// Signing in again cannot help: Apple rejected the password, locked the
    /// account, or wants a security key. Another attempt with the same
    /// password counts toward Apple's lockout.
    NeedsUser,
    /// Apple's sign-in service is rate limiting or failing (HTTP 429 or
    /// 5xx). Another sign-in now would only add to Apple's limit.
    AppleBusy,
    Other,
}

/// Classify an auth error at the session-recovery boundary.
///
/// Callers still return the original error; this only picks the branch:
/// wait for 2FA, retry on lock contention, or stop.
pub(super) fn classify_auth_error(err: &SignInError) -> AuthErrorClass {
    let SignInFailure::Auth(auth_err) = err.failure() else {
        return AuthErrorClass::Other;
    };
    match auth_err {
        AuthError::TwoFactorRequired | AuthError::TwoFactorRequiredAt(_) => {
            AuthErrorClass::TwoFactorRequired
        }
        AuthError::LockContention(_) => AuthErrorClass::LockContention,
        AuthError::AccountIdentityChanged => AuthErrorClass::AccountChanged,
        AuthError::SessionReset => AuthErrorClass::SessionReset,
        AuthError::TerminalAppleAuth { .. } | AuthError::FidoNotSupported { .. } => {
            AuthErrorClass::NeedsUser
        }
        error if error.is_transient_apple_failure() => AuthErrorClass::AppleBusy,
        AuthError::FailedLogin(_)
        | AuthError::InvalidToken(_)
        | AuthError::ApiError { .. }
        | AuthError::TwoFactorFailed(_)
        | AuthError::ServiceError { .. }
        | AuthError::Http(_)
        | AuthError::Io(_)
        | AuthError::Json(_) => AuthErrorClass::Other,
    }
}

async fn notify_two_factor_required(config: &config::Config, notifier: &Notifier) {
    let instructions = crate::cli::two_factor_instructions(config.runtime.config_path.as_deref());
    tracing::warn!(message = %instructions, "iCloud needs a two-factor code");
    send_two_factor_event(config, notifier).await;
}

/// Record in health that kei needs a code, and send `2fa_required` to the
/// notification script without logging the instructions, for a one-time
/// sync whose exit message prints them.
async fn send_two_factor_event(config: &config::Config, notifier: &Notifier) {
    let instructions = crate::cli::two_factor_instructions(config.runtime.config_path.as_deref());
    notifier.health().record_code_wait(&instructions).await;
    notifier.notify(
        notifications::Event::TwoFaRequired,
        "Two-factor authentication required. Follow the instructions on the sync host.",
        &config.auth.username,
        None,
        None,
    );
}

/// Whether startup should sign in again after an error from
/// `init_photos_service` or `resolve_libraries`.
///
/// Returns `true` only on the first session error. A second one bails
/// cleanly instead of looping under Docker's restart policy.
fn should_retry_session_init(err: &anyhow::Error, already_retried: bool) -> bool {
    !already_retried && is_session_error(err)
}

fn take_pending_auth<T>(pending_auth: &mut Option<T>) -> anyhow::Result<T> {
    pending_auth
        .take()
        .ok_or_else(|| anyhow::anyhow!("internal auth retry state missing before attempt"))
}

fn take_scoped_pending_auth(
    pending: &mut Option<auth::AuthResult>,
    expected: Option<&str>,
) -> anyhow::Result<auth::AuthResult> {
    let mut result = take_pending_auth(pending)?;
    result.session.bind_principal(&result.data, expected)?;
    Ok(result)
}

/// Sign in again after iCloud refused the session.
///
/// This is the only re-authentication path. Startup calls it from
/// [`initialize_libraries`]; mid-cycle and idle recovery call it through
/// [`reauthenticate_in_place`]. The caller has released the session lock and
/// passes the generation it released, so a session another process reset in
/// the meantime is refused rather than overwritten.
///
/// 1. Remove only the validation cache, so Apple checks the saved session.
/// 2. Authenticate with the saved session (`/validate`, then `/accountLogin`).
/// 3. If that fails for a reason other than 2FA, a reset or changed session,
///    lock contention, a rejected password or locked account, or a busy
///    Apple, strip the session's routing state and authenticate again, which
///    runs SRP. Skip this when step 2 already discarded the saved session and
///    signed in again from a clean state: its error stands.
///
/// When either attempt needs 2FA, the saved session is retried once, because
/// the failed attempt may have written trusted state. Then the user is
/// notified; watch mode waits for `kei login submit-code`, and a one-shot run
/// returns the error.
async fn reauthenticate(
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
    expected_generation: Option<auth::session::SessionGeneration>,
) -> Result<auth::AuthResult, SignInError> {
    if config.runtime.dry_run {
        return Err(SignInError::other(anyhow::anyhow!(
            "iCloud refused the saved session, and a dry run does not sign in again. Run `{}`, then run the dry run again.",
            crate::cli::command_for_config("login", config.runtime.config_path.as_deref())
        )));
    }
    clear_validation_cache_for_reauth(
        &config.auth.cookie_directory,
        &config.auth.username,
        config.auth.domain.as_str(),
    )
    .await;
    let saved_generation = || {
        auth::saved_session_generation(
            &config.auth.cookie_directory,
            &config.auth.username,
            config.auth.domain.as_str(),
        )
    };
    let started = match expected_generation {
        Some(generation) => Some(generation),
        None => saved_generation().await.ok(),
    };
    let error =
        match authenticate_sync_session(config, password_provider, input_mode, expected_generation)
            .await
        {
            Ok(result) => return Ok(result),
            Err(error) => error,
        };
    match classify_auth_error(&error) {
        AuthErrorClass::TwoFactorRequired => {
            return after_two_factor_required(
                config,
                password_provider,
                notifier,
                input_mode,
                expected_generation,
                error,
            )
            .await;
        }
        // A rejected password or a locked account would only be rejected
        // again, and each attempt counts toward Apple's lockout. A busy Apple
        // would only see more sign-ins. Neither is fixed by stripping the
        // saved session.
        AuthErrorClass::SessionReset
        | AuthErrorClass::LockContention
        | AuthErrorClass::AccountChanged
        | AuthErrorClass::NeedsUser
        | AuthErrorClass::AppleBusy => return Err(error),
        AuthErrorClass::Other => {}
    }

    // The attempt held the session lock, so a new generation means it
    // discarded the saved session and already signed in again from a clean
    // state (#1262). Stripping with the generation from before would only
    // report a reset session, or try the password a third time.
    if started.is_some() && saved_generation().await.ok() != started {
        return Err(error);
    }
    tracing::warn!(
        %error,
        "Could not sign in with the saved session; signing in with your password instead"
    );

    auth::strip_session_routing_state(
        &config.auth.cookie_directory,
        &config.auth.username,
        config.auth.domain.as_str(),
        expected_generation,
    )
    .await?;

    match authenticate_sync_session(config, password_provider, input_mode, expected_generation)
        .await
    {
        Err(error) if classify_auth_error(&error) == AuthErrorClass::TwoFactorRequired => {
            after_two_factor_required(
                config,
                password_provider,
                notifier,
                input_mode,
                expected_generation,
                error,
            )
            .await
        }
        result => result,
    }
}

async fn after_two_factor_required(
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
    expected_generation: Option<auth::session::SessionGeneration>,
    error: SignInError,
) -> Result<auth::AuthResult, SignInError> {
    let generation = auth::two_factor_generation(&error).or(expected_generation);
    if let Some(result) =
        retry_persisted_session_after_two_factor(config, password_provider, input_mode, generation)
            .await?
    {
        return Ok(result);
    }
    if !should_wait_for_2fa(config.watch.interval.is_some(), &error) {
        notify_two_factor_required(config, notifier).await;
        return Err(error);
    }
    notify_and_wait_for_2fa(config, password_provider, notifier, input_mode, generation).await
}

/// Re-authenticate while the cycle's Photos service and libraries keep using
/// `shared_session`. The lock is released for the sign-in, and the
/// authenticated session replaces the old one in place, so everything holding
/// the shared session uses the new one.
async fn reauthenticate_in_place(
    shared_session: &auth::SharedSession,
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
) -> Result<(), SignInError> {
    let generation = {
        let session = shared_session.read().await;
        let generation = session.generation();
        session.release_lock().map_err(SignInError::other)?;
        generation
    };
    let replacement = reauthenticate(
        config,
        password_provider,
        notifier,
        input_mode,
        Some(generation),
    )
    .await?;
    let mut session = shared_session.write().await;
    replace_authenticated_session(&mut session, replacement)
}

fn replace_authenticated_session(
    current: &mut auth::session::Session,
    mut replacement: auth::AuthResult,
) -> Result<(), SignInError> {
    replacement
        .session
        .bind_principal(&replacement.data, current.principal())?;
    *current = replacement.session;
    Ok(())
}

async fn clear_validation_cache_for_reauth(
    cookie_dir: &std::path::Path,
    username: &str,
    realm: &str,
) {
    let cache_path = auth::validation_cache_file_path(cookie_dir, username, realm);
    match tokio::fs::remove_file(&cache_path).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::debug!(
                path = %cache_path.display(),
                error = %e,
                "Could not remove validation cache before session recovery"
            );
        }
    }
}

async fn authenticate_sync_session(
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    input_mode: crate::InputMode,
    expected_generation: Option<auth::session::SessionGeneration>,
) -> Result<auth::AuthResult, SignInError> {
    auth::authenticate_with_modes(
        &config.auth.cookie_directory,
        &config.auth.username,
        password_provider,
        config.auth.domain.as_str(),
        None,
        None,
        None,
        config.ui.personality_mode,
        input_mode,
        expected_generation,
        if config.runtime.dry_run {
            auth::AuthPersistence::ReadOnly
        } else {
            auth::AuthPersistence::Writable
        },
    )
    .await
}

async fn retry_persisted_session_after_two_factor(
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    input_mode: crate::InputMode,
    expected_generation: Option<auth::session::SessionGeneration>,
) -> Result<Option<auth::AuthResult>, SignInError> {
    tracing::debug!(
        "2FA-required auth wrote session state; retrying persisted-session auth once before waiting"
    );
    clear_validation_cache_for_reauth(
        &config.auth.cookie_directory,
        &config.auth.username,
        config.auth.domain.as_str(),
    )
    .await;
    match authenticate_sync_session(config, password_provider, input_mode, expected_generation)
        .await
    {
        Ok(result) => Ok(Some(result)),
        // A rejected password or locked account is not fixed by a code.
        Err(e)
            if matches!(
                classify_auth_error(&e),
                AuthErrorClass::SessionReset | AuthErrorClass::NeedsUser
            ) =>
        {
            Err(e)
        }
        Err(e) => {
            tracing::debug!(
                error = %e,
                "Persisted-session retry after 2FA-required auth did not recover"
            );
            Ok(None)
        }
    }
}

async fn notify_and_wait_for_2fa(
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
    expected_generation: Option<auth::session::SessionGeneration>,
) -> Result<auth::AuthResult, SignInError> {
    notify_two_factor_required(config, notifier).await;
    let result = wait_and_retry_2fa(
        &config.auth.cookie_directory,
        &config.auth.username,
        || authenticate_sync_session(config, password_provider, input_mode, expected_generation),
        config.auth.domain.as_str(),
        &crate::cli::two_factor_instructions(config.runtime.config_path.as_deref()),
    )
    .await?;
    notifier.health().record_signed_in().await;
    Ok(result)
}

/// Decide whether session recovery should block on a 2FA prompt or surface
/// the error to the caller.
///
/// In **watch mode** a 2FA-required error is recoverable: the loop notifies
/// the user, parks `wait_and_retry_2fa`, and resumes once a code arrives.
///
/// In **one-shot mode** there is nothing to wait on -- the caller (a CI run,
/// a cron, the systemd unit's first start) needs the error so it can exit
/// non-zero and the operator can run `kei login get-code`.
///
/// The initial-auth and re-authentication paths both use this predicate.
/// Keeping the wait decision in the sync owner prevents a foreground error
/// from being reclassified globally as service success.
fn should_wait_for_2fa(is_watch_mode: bool, err: &SignInError) -> bool {
    is_watch_mode && classify_auth_error(err) == AuthErrorClass::TwoFactorRequired
}

/// Retry an auth operation on lock contention, with a brief wait.
///
/// Short-lived commands like `login get-code` and `login submit-code` may
/// collide with a `sync` process that is mid-auth (SRP takes a few seconds).
/// Instead of failing immediately, wait for the lock to be released.
pub(crate) async fn retry_on_lock_contention<T, F, Fut>(auth_fn: F) -> Result<T, SignInError>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<T, SignInError>>,
{
    const MAX_ATTEMPTS: u32 = 6;
    const DELAY_SECS: u64 = 3;

    let mut attempt = 1;
    loop {
        match (auth_fn)().await {
            Err(e)
                if attempt < MAX_ATTEMPTS
                    && classify_auth_error(&e) == AuthErrorClass::LockContention =>
            {
                tracing::warn!(
                    attempt,
                    max_attempts = MAX_ATTEMPTS,
                    "Another kei process is holding the session lock, retrying..."
                );
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_secs(DELAY_SECS)).await;
            }
            result => return result,
        }
    }
}

/// Re-acquire the lock after idle sleep, then re-validate the session.
///
/// A session that no longer validates goes through [`reauthenticate`], the
/// same path as startup and mid-cycle recovery. A changed account, a rejected
/// password, a locked account or an account that needs a security key stops
/// here; any other failure leaves recovery to the cycle, which retries
/// mid-sync.
async fn reacquire_session(
    shared_session: &auth::SharedSession,
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    reacquire_session_lock_after_idle(shared_session).await?;

    let (result, signed_in) = match revalidate_after_idle(shared_session, config).await {
        Ok(true) => {
            tracing::debug!("Session still valid after re-validation");
            return Ok(());
        }
        Ok(false) => {
            tracing::info!("The iCloud session expired while kei waited; signing in again");
            let result = reauthenticate_in_place(
                shared_session,
                config,
                password_provider,
                notifier,
                input_mode,
            )
            .await;
            (result, true)
        }
        // The check itself failed, for example because Apple's sign-in
        // service is busy. No sign-in was tried.
        Err(e) => (Err(e), false),
    };
    if let Err(e) = result {
        // Retrying mid-sync would try the same rejected password again.
        if matches!(
            classify_auth_error(&e),
            AuthErrorClass::AccountChanged | AuthErrorClass::NeedsUser
        ) {
            return Err(e.into());
        }
        if signed_in {
            tracing::warn!(error = %e, "Could not sign in again before this sync; kei tries again during the sync");
        } else {
            tracing::warn!(error = %e, "Could not check the saved iCloud session before this sync; kei uses it and signs in again if iCloud refuses it");
        }
        reacquire_session_lock_after_idle(shared_session).await?;
    }

    Ok(())
}

/// Validate the session after idle. A write lock is held because validation
/// refreshes session state; the timeout stops a hung request from holding it.
async fn revalidate_after_idle(
    shared_session: &auth::SharedSession,
    config: &config::Config,
) -> Result<bool, SignInError> {
    let mut session = shared_session.write().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        auth::validate_session(&mut session, config.auth.domain.as_str()),
    )
    .await
    .map_err(|_e| {
        SignInError::other(anyhow::anyhow!(
            "iCloud did not answer the session check within 30 seconds"
        ))
    })?
}

async fn reacquire_session_lock_after_idle(
    shared_session: &auth::SharedSession,
) -> Result<(), SignInError> {
    // A command that took the lock while kei waited, such as `kei reset
    // state`, usually finishes within seconds, so kei waits for it as
    // `kei login` does before stopping.
    let Err(e) =
        retry_on_lock_contention(|| async { shared_session.read().await.reacquire_lock() }).await
    else {
        return Ok(());
    };

    if classify_auth_error(&e) == AuthErrorClass::LockContention {
        tracing::error!(
            error = %e,
            "Another kei process took the iCloud session lock while kei waited between syncs; stopping before the next sync"
        );
    } else {
        tracing::error!(
            error = %e,
            "Could not take back the iCloud session lock after waiting between syncs; stopping"
        );
    }
    Err(e.context(
        "Could not take back the iCloud session lock after waiting between syncs. kei stopped so that two kei processes do not use the same session. If another kei process uses this Apple ID, stop it, then start kei again.",
    ))
}

/// Authenticate startup, retaining the one-shot versus watch 2FA behavior.
pub(super) async fn authenticate_initial_session(
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
) -> Result<auth::AuthResult, SignInError> {
    match authenticate_sync_session(config, password_provider, input_mode, None).await {
        Err(error)
            if !config.runtime.dry_run
                && should_wait_for_2fa(config.watch.interval.is_some(), &error) =>
        {
            let generation = auth::two_factor_generation(&error);
            notify_and_wait_for_2fa(config, password_provider, notifier, input_mode, generation)
                .await
        }
        // A one-time sync exits with code 3 and prints the instructions.
        // Tell the notification script too; kei waits for it before exiting.
        Err(error)
            if !config.runtime.dry_run
                && classify_auth_error(&error) == AuthErrorClass::TwoFactorRequired =>
        {
            send_two_factor_event(config, notifier).await;
            Err(error)
        }
        Err(error) => Err(error),
        Ok(result) => {
            // An earlier run may have stopped while it needed a code.
            notifier.health().record_signed_in().await;
            Ok(result)
        }
    }
}

/// Initialize Photos and selected libraries with one session-recovery retry.
pub(super) async fn initialize_libraries(
    mut auth_result: auth::AuthResult,
    api_retry_config: crate::retry::RetryConfig,
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    input_mode: crate::InputMode,
) -> anyhow::Result<(
    auth::SharedSession,
    crate::icloud::photos::PhotosService,
    Vec<crate::icloud::photos::PhotoLibrary>,
)> {
    let is_watch_mode = config.watch.interval.is_some();
    // If init or discovery finds that iCloud refused the session, sign in
    // again once through `reauthenticate`. A second refusal bails cleanly
    // instead of looping under Docker's restart policy.
    auth_result
        .session
        .bind_principal(&auth_result.data, None)?;
    let expected_principal = auth_result.session.principal().map(str::to_owned);
    let mut pending_auth = Some(auth_result);
    let mut retried_after_session_error = false;
    let systemd = crate::systemd::SystemdNotifier::new(
        config.watch.notify_systemd && !config.runtime.dry_run,
    );
    loop {
        if is_watch_mode {
            systemd.notify_status("Discovering iCloud Photos libraries");
        }
        let this_auth = take_scoped_pending_auth(&mut pending_auth, expected_principal.as_deref())?;
        let mut released_generation = this_auth.session.generation();
        let init_result =
            init_photos_service(this_auth, api_retry_config, config.ui.personality_mode).await;
        let (error, live) = match init_result {
            Err(error) => (error, None),
            Ok((ss, mut ps)) => {
                let discovery = async {
                    let selected = resolve_libraries(
                        &config.filters.selection.libraries,
                        crate::selection::SelectorSource::Libraries,
                        &mut ps,
                    )
                    .await?;
                    // Planning needs the complete map. Qualify it before any
                    // state writes so failed discovery can be retried as a unit.
                    ps.all_libraries().await?;
                    Ok(selected)
                }
                .await;
                match discovery {
                    Ok(libraries) => return Ok((ss, ps, libraries)),
                    Err(error) => (error, Some((ss, ps))),
                }
            }
        };
        if !should_retry_session_init(&error, retried_after_session_error) {
            return Err(if is_busy_error(&error) {
                error.context(
                    "iCloud is busy, so kei could not open your library. Run kei again later",
                )
            } else {
                error
            });
        }
        if let Some((ss, ps)) = live {
            // Release the live session so recovery can take the lock.
            let session = ss.read().await;
            released_generation = session.generation();
            session.release_lock()?;
            drop(session);
            drop(ps);
            drop(ss);
        }
        tracing::warn!(
            %error,
            "iCloud refused the saved session at startup; signing in again"
        );
        retried_after_session_error = true;
        pending_auth = Some(
            reauthenticate(
                config,
                password_provider,
                notifier,
                input_mode,
                Some(released_generation),
            )
            .await?,
        );
    }
}

/// The runner's entry to recovery after iCloud refused a cycle. Recovery can
/// wait for a 2FA code, so a stop request ends it; returns `false` then. It
/// lets the account lock go while it signs in again, so the caller closes
/// the sync state first and opens it again afterwards.
pub(crate) async fn recover_cycle_unless_stopped(
    run: &crate::sync_core::runner::Run<'_>,
    reauth_attempts: &mut u32,
) -> anyhow::Result<bool> {
    tokio::select! {
        biased;
        () = run.shutdown.cancelled() => Ok(false),
        result = recover_expired_cycle(
            &run.session,
            run.config,
            run.password,
            run.notifier,
            reauth_attempts,
            run.input_mode,
        ) => result.map(|()| true).map_err(anyhow::Error::from),
    }
}

/// The runner's entry to [`reacquire_session`] after a watch-mode wait.
/// Re-validation can wait for a 2FA code, so a stop request ends it;
/// returns `false` then. It takes the account lock back and may let it go
/// again to sign in, so the caller keeps the sync state closed until this
/// returns.
pub(crate) async fn reacquire_session_unless_stopped(
    run: &crate::sync_core::runner::Run<'_>,
) -> anyhow::Result<bool> {
    tokio::select! {
        biased;
        () = run.shutdown.cancelled() => Ok(false),
        result = reacquire_session(
            &run.session,
            run.config,
            run.password,
            run.notifier,
            run.input_mode,
        ) => result.map(|()| true),
    }
}

/// Recover a cycle that iCloud refused, through the same [`reauthenticate`]
/// path as startup. The caller repeats the cycle from the saved positions.
async fn recover_expired_cycle(
    shared_session: &auth::SharedSession,
    config: &config::Config,
    password_provider: &crate::password::PasswordProvider,
    notifier: &Notifier,
    reauth_attempts: &mut u32,
    input_mode: crate::InputMode,
) -> Result<(), SignInError> {
    *reauth_attempts += 1;
    if *reauth_attempts >= MAX_REAUTH_ATTEMPTS {
        return Err(SignInError::other(anyhow::anyhow!(
            "Your iCloud session expired and kei could not refresh it after {MAX_REAUTH_ATTEMPTS} attempts. Run `{}` and try again.",
            crate::cli::command_for_config("login", config.runtime.config_path.as_deref())
        )));
    }
    tracing::warn!(
        reauth_attempts = *reauth_attempts,
        max_attempts = MAX_REAUTH_ATTEMPTS,
        "iCloud refused the session; signing in again"
    );
    if let Err(e) = reauthenticate_in_place(
        shared_session,
        config,
        password_provider,
        notifier,
        input_mode,
    )
    .await
    {
        if classify_auth_error(&e) != AuthErrorClass::TwoFactorRequired {
            notifier.notify(
                notifications::Event::SessionExpired,
                &format!("Could not sign in to iCloud again: {e}"),
                &config.auth.username,
                None,
                None,
            );
        }
        return Err(e);
    }
    tracing::info!("Signed in again; repeating the sync from where it stopped");
    Ok(())
}

#[cfg(test)]
mod tests;
