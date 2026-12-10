//! Session authentication and recovery.
//!
//! Startup sign-in, the one re-authentication path taken whenever iCloud
//! refuses the session (at startup, mid-cycle, and after watch-mode idle),
//! 2FA waits, and idle lock handoffs. Whether an error means "iCloud refused
//! the session" is decided by [`is_session_error`] alone.

use super::photos::{init_photos_service, resolve_libraries};
use super::two_factor::wait_and_retry_2fa;
use crate::icloud::photos::session::is_session_error;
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
/// Callers still return the original `anyhow::Error`; this only picks the
/// branch: wait for 2FA, retry on lock contention, or stop.
pub(super) fn classify_auth_error(err: &anyhow::Error) -> AuthErrorClass {
    let Some(auth_err) = err.downcast_ref::<auth::error::AuthError>() else {
        return AuthErrorClass::Other;
    };
    if auth_err.is_two_factor_required() {
        AuthErrorClass::TwoFactorRequired
    } else if auth_err.is_lock_contention() {
        AuthErrorClass::LockContention
    } else if auth_err.is_account_identity_changed() {
        AuthErrorClass::AccountChanged
    } else if auth_err.is_session_reset() {
        AuthErrorClass::SessionReset
    } else if auth_err.is_terminal_apple_auth()
        || matches!(auth_err, auth::error::AuthError::FidoNotSupported { .. })
    {
        AuthErrorClass::NeedsUser
    } else if auth_err.is_transient_apple_failure() {
        AuthErrorClass::AppleBusy
    } else {
        AuthErrorClass::Other
    }
}

fn notify_two_factor_required(config: &config::Config, notifier: &Notifier) {
    let instructions = crate::cli::two_factor_instructions(config.runtime.config_path.as_deref());
    tracing::warn!(message = %instructions, "iCloud needs a two-factor code");
    send_two_factor_event(config, notifier);
}

/// Send `2fa_required` to the notification script without logging the
/// instructions, for a one-time sync whose exit message prints them.
fn send_two_factor_event(config: &config::Config, notifier: &Notifier) {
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
) -> anyhow::Result<auth::AuthResult> {
    anyhow::ensure!(
        !config.runtime.dry_run,
        "iCloud refused the saved session, and a dry run does not sign in again. Run `{}`, then run the dry run again.",
        crate::cli::command_for_config("login", config.runtime.config_path.as_deref())
    );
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
    error: anyhow::Error,
) -> anyhow::Result<auth::AuthResult> {
    let generation = auth::two_factor_generation(&error).or(expected_generation);
    if let Some(result) =
        retry_persisted_session_after_two_factor(config, password_provider, input_mode, generation)
            .await?
    {
        return Ok(result);
    }
    if !should_wait_for_2fa(config.watch.interval.is_some(), &error) {
        notify_two_factor_required(config, notifier);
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
) -> anyhow::Result<()> {
    let generation = {
        let session = shared_session.read().await;
        let generation = session.generation();
        session.release_lock()?;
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
) -> anyhow::Result<()> {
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
) -> anyhow::Result<auth::AuthResult> {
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
) -> anyhow::Result<Option<auth::AuthResult>> {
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
) -> anyhow::Result<auth::AuthResult> {
    notify_two_factor_required(config, notifier);
    wait_and_retry_2fa(
        &config.auth.cookie_directory,
        &config.auth.username,
        || authenticate_sync_session(config, password_provider, input_mode, expected_generation),
        config.auth.domain.as_str(),
    )
    .await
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
fn should_wait_for_2fa(is_watch_mode: bool, err: &anyhow::Error) -> bool {
    is_watch_mode && classify_auth_error(err) == AuthErrorClass::TwoFactorRequired
}

/// Retry an auth operation on lock contention, with a brief wait.
///
/// Short-lived commands like `login get-code` and `login submit-code` may
/// collide with a `sync` process that is mid-auth (SRP takes a few seconds).
/// Instead of failing immediately, wait for the lock to be released.
pub(crate) async fn retry_on_lock_contention<T, F, Fut>(auth_fn: F) -> anyhow::Result<T>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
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
            return Err(e);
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
) -> anyhow::Result<bool> {
    let mut session = shared_session.write().await;
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        auth::validate_session(&mut session, config.auth.domain.as_str()),
    )
    .await
    .map_err(|_e| anyhow::anyhow!("iCloud did not answer the session check within 30 seconds"))?
}

async fn reacquire_session_lock_after_idle(
    shared_session: &auth::SharedSession,
) -> anyhow::Result<()> {
    let session = shared_session.read().await;
    let Err(e) = session.reacquire_lock() else {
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
) -> anyhow::Result<auth::AuthResult> {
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
            send_two_factor_event(config, notifier);
            Err(error)
        }
        result => result,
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
            return Err(error);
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
/// wait for a 2FA code, so a stop request ends it; returns `false` then.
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
        ) => result.map(|()| true),
    }
}

/// The runner's entry to [`reacquire_session`] after a watch-mode wait.
/// Re-validation can wait for a 2FA code, so a stop request ends it;
/// returns `false` then.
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
) -> anyhow::Result<()> {
    *reauth_attempts += 1;
    if *reauth_attempts >= MAX_REAUTH_ATTEMPTS {
        anyhow::bail!(
            "Your iCloud session expired and kei could not refresh it after {MAX_REAUTH_ATTEMPTS} attempts. Run `{}` and try again.",
            crate::cli::command_for_config("login", config.runtime.config_path.as_deref())
        );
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
mod tests {
    use crate::auth;
    use crate::startup::session::should_wait_for_2fa;
    use crate::startup::session::{
        AuthErrorClass, classify_auth_error, clear_validation_cache_for_reauth,
        reacquire_session_lock_after_idle, should_retry_session_init, take_pending_auth,
    };

    async fn make_shared_session_for_run_cycle() -> (tempfile::TempDir, auth::SharedSession) {
        let dir = tempfile::tempdir().expect("session tempdir");
        let session = auth::session::Session::new(
            dir.path(),
            "test@example.com",
            "https://example.com",
            None,
        )
        .await
        .expect("test session");
        (dir, std::sync::Arc::new(tokio::sync::RwLock::new(session)))
    }

    fn make_run_cycle_config() -> crate::config::Config {
        let data_dir = tempfile::tempdir().expect("config data dir");
        let globals = crate::config::GlobalArgs {
            config_source: Default::default(),
            username: Some("test@example.com".to_string()),
            domain: None,
            data_dir: Some(data_dir.path().to_string_lossy().into_owned()),
        };
        crate::config::Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            crate::cli::SyncArgs::default(),
            None,
        )
        .expect("test config")
    }

    /// Open (or create) the account's sync state the way `kei sync` does.
    async fn core_state(
        directory: &std::path::Path,
        username: &str,
        owner: &crate::state::db::account::AccountOwner,
    ) -> crate::sync_core::State {
        let location = crate::sync_core::access::Location::resolve(directory, username, "com")
            .await
            .unwrap();
        match crate::sync_core::access::open(&location, owner, None)
            .await
            .unwrap()
        {
            Some(state) => state,
            None => crate::sync_core::access::create(&location, owner)
                .await
                .unwrap(),
        }
    }

    #[tokio::test]
    async fn watch_principal_change_stops_before_state_work_and_same_principal_reopens() {
        let (directory, shared) = make_shared_session_for_run_cycle().await;
        let username = "test@example.com";
        let data: auth::AccountLoginResponse =
            serde_json::from_value(serde_json::json!({"dsInfo":{"dsid":"synthetic-principal-a"}}))
                .unwrap();
        {
            let mut session = shared.write().await;
            session.bind_principal(&data, None).unwrap();
            session
                .session_data
                .insert("session_token".into(), "synthetic-session".into());
        }
        let owner =
            crate::state::db::account::AccountOwner::authenticated(username, "com", &data).unwrap();
        let db = core_state(directory.path(), username, &owner).await;
        db.set_kv("sync_token:PrimarySync", "retained-cursor")
            .await
            .unwrap();
        db.set_kv("pending_sync_token:epoch:PrimarySync", "retained-debt")
            .await
            .unwrap();
        let media = directory.path().join("historical.jpg");
        std::fs::write(&media, b"synthetic preserved media").unwrap();
        let mut config = make_run_cycle_config();
        config.auth.cookie_directory = directory.path().to_path_buf();
        let provider: crate::password::PasswordProvider =
            std::sync::Arc::new(|| panic!("fresh cache must avoid network/password lookup"));
        let cache = auth::validation_cache_file_path(directory.path(), username, "com");
        for dsid in ["synthetic-principal-a", "synthetic-principal-b", ""] {
            std::fs::write(&cache, serde_json::to_vec(&serde_json::json!({"validated_at":crate::dates::now_unix_seconds(),"account_data":{"dsInfo":{"dsid":dsid}}})).unwrap()).unwrap();
            let result = super::reacquire_session(
                &shared,
                &config,
                &provider,
                &crate::notifications::Notifier::new(None),
                crate::InputMode::NoInput,
            )
            .await;
            if dsid == "synthetic-principal-a" {
                result.unwrap();
            } else {
                assert!(
                    result
                        .unwrap_err()
                        .downcast_ref::<auth::error::AuthError>()
                        .is_some_and(auth::error::AuthError::is_account_identity_changed)
                );
            }
            assert_eq!(
                db.get_kv("sync_token:PrimarySync")
                    .await
                    .unwrap()
                    .as_deref(),
                Some("retained-cursor")
            );
            assert_eq!(
                db.get_kv("pending_sync_token:epoch:PrimarySync")
                    .await
                    .unwrap()
                    .as_deref(),
                Some("retained-debt")
            );
            assert_eq!(std::fs::read(&media).unwrap(), b"synthetic preserved media");
        }
        drop(shared);
        drop(db);
        let reopened = core_state(directory.path(), username, &owner).await;
        let mut restarted =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .unwrap();
        restarted.bind_principal(&data, None).unwrap();
        restarted
            .session_data
            .insert("session_token".into(), "synthetic-session".into());
        std::fs::write(&cache, serde_json::to_vec(&serde_json::json!({"validated_at":crate::dates::now_unix_seconds(),"account_data":data})).unwrap()).unwrap();
        let restarted = std::sync::Arc::new(tokio::sync::RwLock::new(restarted));
        super::reacquire_session(
            &restarted,
            &config,
            &provider,
            &crate::notifications::Notifier::new(None),
            crate::InputMode::NoInput,
        )
        .await
        .unwrap();
        assert_eq!(
            reopened
                .get_kv("pending_sync_token:epoch:PrimarySync")
                .await
                .unwrap()
                .as_deref(),
            Some("retained-debt")
        );
    }

    #[tokio::test]
    async fn initialization_retry_checks_retained_principal_before_service_queries() {
        let directory = tempfile::tempdir().unwrap();
        let data: auth::AccountLoginResponse =
            serde_json::from_value(serde_json::json!({"dsInfo":{"dsid":"synthetic-principal-a"}}))
                .unwrap();
        let mut session = auth::session::Session::new(
            directory.path(),
            "retry@example.invalid",
            "https://www.icloud.com",
            None,
        )
        .await
        .unwrap();
        session.bind_principal(&data, None).unwrap();
        let expected = session.principal().unwrap().to_owned();
        let mut initial = Some(auth::AuthResult {
            session,
            data,
            requires_2fa: false,
        });
        drop(super::take_scoped_pending_auth(&mut initial, Some(&expected)).unwrap());
        for payload in [
            serde_json::json!({"dsInfo":{"dsid":"synthetic-principal-b"}}),
            serde_json::json!({}),
        ] {
            let session = auth::session::Session::new(
                directory.path(),
                "retry@example.invalid",
                "https://www.icloud.com",
                None,
            )
            .await
            .unwrap();
            let mut pending = Some(auth::AuthResult {
                session,
                data: serde_json::from_value(payload).unwrap(),
                requires_2fa: false,
            });
            let error = super::take_scoped_pending_auth(&mut pending, Some(&expected)).unwrap_err();
            assert!(
                error
                    .downcast_ref::<auth::error::AuthError>()
                    .is_some_and(auth::error::AuthError::is_account_identity_changed)
            );
            assert!(pending.is_none());
        }
    }

    #[tokio::test]
    async fn watch_reacquire_lock_failure_stops_before_next_cycle() {
        let (dir, shared_session) = make_shared_session_for_run_cycle().await;
        shared_session.read().await.release_lock().unwrap();
        let _holder = auth::session::Session::new(
            dir.path(),
            "test@example.com",
            "https://example.com",
            None,
        )
        .await
        .expect("second session should acquire released lock");

        let result = reacquire_session_lock_after_idle(&shared_session).await;

        assert!(
            result.is_err(),
            "watch mode must not start another sync cycle after lock contention"
        );
        let err = result.expect_err("lock contention should stop watch mode");
        assert!(
            err.downcast_ref::<auth::error::AuthError>()
                .is_some_and(auth::error::AuthError::is_lock_contention),
            "expected LockContention, got: {err:#}"
        );
        assert!(
            format!("{err:#}")
                .contains("kei stopped so that two kei processes do not use the same session"),
            "error should explain why watch mode stopped: {err:#}"
        );
    }

    #[tokio::test]
    async fn watch_lock_release_still_allows_reacquire_success() {
        let (dir, shared_session) = make_shared_session_for_run_cycle().await;
        shared_session.read().await.release_lock().unwrap();

        reacquire_session_lock_after_idle(&shared_session)
            .await
            .expect("watch mode should reacquire an uncontended session lock");

        let result = auth::session::Session::new(
            dir.path(),
            "test@example.com",
            "https://example.com",
            None,
        )
        .await;
        match result {
            Ok(_) => panic!("reacquired watch lock should block a second session"),
            Err(err) => assert!(
                err.downcast_ref::<auth::error::AuthError>()
                    .is_some_and(auth::error::AuthError::is_lock_contention),
                "watch mode should hold the session lock after reacquire: {err:#}"
            ),
        }
    }

    fn classify_auth_error_for(err: auth::error::AuthError) -> AuthErrorClass {
        let err = anyhow::Error::new(err);
        classify_auth_error(&err)
    }

    #[test]
    fn classify_auth_error_detects_two_factor_required() {
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::TwoFactorRequired),
            AuthErrorClass::TwoFactorRequired
        );
    }

    #[test]
    fn classify_auth_error_detects_lock_contention() {
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::LockContention(
                "session.lock".into()
            )),
            AuthErrorClass::LockContention
        );
    }

    #[test]
    fn classify_auth_error_detects_session_reset() {
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::SessionReset),
            AuthErrorClass::SessionReset
        );
    }

    #[test]
    fn classify_auth_error_treats_failed_login_and_plain_anyhow_as_other() {
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::FailedLogin("bad password".into())),
            AuthErrorClass::Other
        );

        let err = anyhow::anyhow!("plain failure");
        assert_eq!(classify_auth_error(&err), AuthErrorClass::Other);
    }

    #[test]
    fn classify_auth_error_detects_errors_another_sign_in_cannot_fix() {
        for code in ["-20101", "-20209"] {
            assert_eq!(
                classify_auth_error_for(auth::error::AuthError::TerminalAppleAuth {
                    code: code.into(),
                    message: "rejected".into(),
                }),
                AuthErrorClass::NeedsUser,
                "{code}"
            );
        }
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::FidoNotSupported { key_names: vec![] }),
            AuthErrorClass::NeedsUser
        );
        for busy in [
            auth::error::AuthError::ApiError {
                code: 429,
                message: "slow down".into(),
            },
            auth::error::AuthError::ServiceError {
                code: "http_503".into(),
                message: "unavailable".into(),
            },
        ] {
            assert_eq!(classify_auth_error_for(busy), AuthErrorClass::AppleBusy);
        }
        let wrapped = anyhow::Error::new(auth::error::AuthError::ApiError {
            code: 503,
            message: "unavailable".into(),
        })
        .context("Apple's sign-in service is busy or down");
        assert_eq!(classify_auth_error(&wrapped), AuthErrorClass::AppleBusy);
        // A 421 means the wrong server, not a busy one: recovery may still
        // strip routing state and sign in again.
        assert_eq!(
            classify_auth_error_for(auth::error::AuthError::ServiceError {
                code: "http_421".into(),
                message: "wrong server".into(),
            }),
            AuthErrorClass::Other
        );
    }

    #[test]
    fn classify_auth_error_detects_context_wrapped_auth_errors() {
        let two_factor =
            anyhow::Error::new(auth::error::AuthError::TwoFactorRequired).context("initial auth");
        assert_eq!(
            classify_auth_error(&two_factor),
            AuthErrorClass::TwoFactorRequired
        );

        let lock = anyhow::Error::new(auth::error::AuthError::LockContention(
            "session.lock".into(),
        ))
        .context("watch idle reacquire");
        assert_eq!(classify_auth_error(&lock), AuthErrorClass::LockContention);
    }

    // ── should_retry_session_init ──────────────────────────────────────
    //
    // The init retry guard allows exactly one SRP re-auth on a session-error,
    // then bails. This prevents infinite loops under Docker restart policies.

    #[test]
    fn should_retry_session_init_true_on_first_421() {
        let err: anyhow::Error = crate::icloud::error::ICloudError::MisdirectedRequest.into();
        assert!(should_retry_session_init(&err, false));
    }

    #[test]
    fn should_retry_session_init_false_on_second_421() {
        let err: anyhow::Error = crate::icloud::error::ICloudError::MisdirectedRequest.into();
        assert!(!should_retry_session_init(&err, true));
    }

    #[test]
    fn should_retry_session_init_false_for_non_session_error() {
        let err: anyhow::Error =
            crate::icloud::error::ICloudError::Connection("timeout".into()).into();
        assert!(!should_retry_session_init(&err, false));
    }

    #[test]
    fn should_retry_session_init_true_for_first_401() {
        let err: anyhow::Error =
            crate::icloud::error::ICloudError::SessionExpired { status: 401 }.into();
        assert!(should_retry_session_init(&err, false));
    }

    /// Startup and the cycle use one classifier, so a raw CloudKit status
    /// from discovery is handled the same way as the typed errors.
    #[test]
    fn should_retry_session_init_agrees_with_the_cycle_on_raw_statuses() {
        for status in [401, 403, 421, 429, 500, 503] {
            let err = anyhow::Error::new(crate::icloud::photos::session::HttpStatusError {
                status,
                url: "https://example.invalid/zones/list".into(),
                retry_after: None,
                body: None,
            });
            assert_eq!(
                should_retry_session_init(&err, false),
                matches!(status, 401 | 403 | 421),
                "HTTP {status}"
            );
            assert!(!should_retry_session_init(&err, true), "HTTP {status}");
        }
    }

    #[tokio::test]
    async fn clear_validation_cache_for_reauth_preserves_routing_state() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        let username = "reauth@example.com";
        let session_path = auth::session_file_path(tempdir.path(), username, "com");
        let session_json = br#"{
  "session_token": "tok_abc",
  "trust_token": "trust_xyz",
  "client_id": "client-1",
  "ckdatabasews_url": "https://old.example.test"
}"#;
        tokio::fs::write(&session_path, session_json)
            .await
            .expect("write session metadata");
        let cache_path = auth::validation_cache_file_path(tempdir.path(), username, "com");
        tokio::fs::write(&cache_path, br#"{"validated_at":1}"#)
            .await
            .expect("write validation cache");

        clear_validation_cache_for_reauth(tempdir.path(), username, "com").await;

        assert!(
            !cache_path.exists(),
            "stale validation cache must be removed before retrying auth"
        );
        let session_after = tokio::fs::read(&session_path)
            .await
            .expect("session metadata should remain readable");
        assert_eq!(
            session_after, session_json,
            "lenient recovery must preserve session_token so accountLogin can run before SRP"
        );
    }

    #[test]
    fn session_error_reauth_tries_persisted_session_before_stripping() {
        let source = include_str!("session.rs");
        let (_, tail) = source
            .split_once("async fn reauthenticate(")
            .expect("reauth helper should exist");
        let (body, _) = tail
            .split_once("async fn after_two_factor_required")
            .expect("next helper should delimit reauth helper body");

        let clear_cache = body
            .find("clear_validation_cache_for_reauth")
            .expect("session-error reauth must clear cache before retrying auth");
        let lenient_auth = body
            .find("match authenticate_sync_session(")
            .expect("session-error reauth must try persisted-session auth");
        let strip = body
            .find("auth::strip_session_routing_state")
            .expect("session-error reauth must keep forced-SRP fallback");

        assert!(
            clear_cache < lenient_auth && lenient_auth < strip,
            "session-error recovery must try accountLogin-capable auth before stripping session_token"
        );
    }

    #[test]
    fn take_pending_auth_returns_value_once() {
        let mut pending = Some("auth");

        assert_eq!(take_pending_auth(&mut pending).unwrap(), "auth");
        assert!(pending.is_none());
    }

    #[test]
    fn take_pending_auth_empty_state_returns_error() {
        let mut pending: Option<&str> = None;

        let err = take_pending_auth(&mut pending).unwrap_err();

        assert!(
            err.to_string()
                .contains("internal auth retry state missing before attempt"),
            "unexpected error: {err}"
        );
    }

    // `should_wait_for_2fa` decides whether the reauth-time 2FA
    // branch parks the loop on a code prompt or surfaces the error. In
    // one-shot mode there is no operator at the keyboard; the error MUST
    // bubble up so cron / systemd / CI exits non-zero.

    /// A 2FA-required error in one-shot (`is_watch_mode = false`)
    /// MUST NOT cause the helper to return `true`. The caller will then
    /// surface the error to the user instead of blocking forever on a
    /// 2FA prompt that no one is watching.
    #[test]
    fn run_sync_2fa_required_in_one_shot_returns_error() {
        let err: anyhow::Error = auth::error::AuthError::TwoFactorRequired.into();
        assert!(
            !should_wait_for_2fa(false, &err),
            "one-shot + 2FA-required must surface the error, not park on a prompt"
        );
    }

    /// In watch mode the same error is recoverable;
    /// the helper returns `true` so the loop can park.
    #[test]
    fn run_sync_2fa_required_in_watch_mode_waits() {
        let err: anyhow::Error = auth::error::AuthError::TwoFactorRequired.into();
        assert!(
            should_wait_for_2fa(true, &err),
            "watch + 2FA-required must wait on a code"
        );
    }

    /// Negative control: any non-2FA error MUST surface in both modes.
    /// Otherwise the loop could silently swallow a real failure (e.g.
    /// `FailedLogin`) by treating it as "wait for a code that won't come".
    #[test]
    fn run_sync_non_2fa_error_never_waits() {
        let err: anyhow::Error = auth::error::AuthError::FailedLogin("bad password".into()).into();
        assert!(
            !should_wait_for_2fa(false, &err),
            "one-shot + non-2FA must surface"
        );
        assert!(
            !should_wait_for_2fa(true, &err),
            "watch + non-2FA must surface; do not park on a code that will never arrive"
        );
    }

    /// Negative control: a non-AuthError (e.g. an arbitrary anyhow error
    /// with no downcast target) MUST NOT be treated as 2FA. Without this
    /// guard the predicate could mis-park on transport errors.
    #[test]
    fn run_sync_non_auth_error_never_waits() {
        let err: anyhow::Error = anyhow::anyhow!("network unreachable");
        assert!(!should_wait_for_2fa(false, &err));
        assert!(!should_wait_for_2fa(true, &err));
    }

    #[tokio::test]
    async fn reauth_cycle_limit_stops_before_authentication_and_keeps_session_lock() {
        let (dir, shared_session) = make_shared_session_for_run_cycle().await;
        let mut config = make_run_cycle_config();
        config.auth.cookie_directory = dir.path().to_path_buf();
        let password_provider: crate::password::PasswordProvider =
            std::sync::Arc::new(|| panic!("reauth limit must stop before password resolution"));
        let notifier = crate::notifications::Notifier::new(None);
        let mut attempts = super::MAX_REAUTH_ATTEMPTS - 1;

        let error = super::recover_expired_cycle(
            &shared_session,
            &config,
            &password_provider,
            &notifier,
            &mut attempts,
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("exhausted recovery budget must stop the sync loop");

        assert_eq!(attempts, super::MAX_REAUTH_ATTEMPTS);
        assert_eq!(
            error.to_string(),
            format!(
                "Your iCloud session expired and kei could not refresh it after {} attempts. Run `kei login` and try again.",
                super::MAX_REAUTH_ATTEMPTS
            )
        );
        let lock_error = auth::session::Session::new(
            dir.path(),
            "test@example.com",
            "https://example.com",
            None,
        )
        .await
        .expect_err("stopping at the limit must retain the existing session lock");
        assert!(
            lock_error
                .downcast_ref::<auth::error::AuthError>()
                .is_some_and(auth::error::AuthError::is_lock_contention)
        );
    }

    fn synthetic_cloudkit_auth_account(base_url: &str, dsid: &str) -> auth::AccountLoginResponse {
        serde_json::from_value(serde_json::json!({
            "dsInfo": {"dsid": dsid},
            "webservices": {"ckdatabasews": {"url": base_url}},
            "hsaChallengeRequired": false,
            "hsaTrustedBrowser": true,
            "hasError": false,
            "serviceErrors": [],
            "iCDPEnabled": false,
        }))
        .expect("synthetic account data")
    }

    #[tokio::test]
    async fn unknown_indexing_state_does_not_hold_up_discovery() {
        use wiremock::matchers::path_regex;
        use wiremock::{Mock, ResponseTemplate};

        let server =
            crate::start_wiremock_or_skip!("unknown_indexing_state_does_not_hold_up_discovery");
        let directory = tempfile::tempdir().unwrap();
        let base = server.uri();
        let username = "startup@example.invalid";
        let data = synthetic_cloudkit_auth_account(&base, "fixture");
        tokio::fs::write(
            auth::session_file_path(directory.path(), username, "com"),
            br#"{"session_token":"fixture"}"#,
        )
        .await
        .unwrap();
        let session =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .unwrap();
        session.save_validation_cache(&data).await;
        // Every readiness probe gets a state kei does not know. Discovery
        // still finishes in one pass; each cycle decides what waits.
        Mock::given(path_regex("/private/records/query$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"records":[{"fields":{"state":{"value":"UNKNOWN"}}}]}),
            ))
            .mount(&server)
            .await;
        Mock::given(path_regex("/private/zones/list$")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"zones":[{"zoneID":{"zoneName":"PrimarySync","ownerRecordName":"_defaultOwner"}}]}))).expect(1).mount(&server).await;
        Mock::given(path_regex("/shared/zones/list$"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"zones":[]})))
            .expect(1)
            .mount(&server)
            .await;
        let mut config = make_run_cycle_config();
        config.auth.username = username.to_owned();
        config.auth.cookie_directory = directory.path().to_owned();
        config.watch.interval = None;
        let password_provider: crate::password::PasswordProvider =
            std::sync::Arc::new(|| panic!("indexing must not invalidate credentials"));
        let notifier = crate::notifications::Notifier::new(None);
        let initialize = crate::auth::endpoints::with_test_endpoint(
            &base,
            Box::pin(super::initialize_libraries(
                auth::AuthResult {
                    session,
                    data: data.clone(),
                    requires_2fa: false,
                },
                crate::retry::RetryConfig::default(),
                &config,
                &password_provider,
                &notifier,
                crate::InputMode::NoInput,
            )),
        );
        let (_, mut service, selected) = initialize.await.unwrap();
        assert_eq!(selected.len(), 1);
        assert!(selected[0].is_qualified_private_primary());
        let libraries = service.all_libraries().await.unwrap();
        let [primary] = libraries.as_slice() else {
            panic!("expected a single published library");
        };
        assert!(primary.is_qualified_private_primary());
        server.verify().await;
    }

    #[tokio::test]
    async fn no_auth_method_found_recovers_once_then_terminates_without_acceptance_or_reset() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!(
            "no_auth_method_found_recovers_once_then_terminates_without_acceptance_or_reset"
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let username = "cloudkit-auth-recovery@example.invalid";
        let mock_base = server.uri();
        let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");

        let session_path = auth::session_file_path(directory.path(), username, "com");
        tokio::fs::write(
            &session_path,
            serde_json::to_vec(&serde_json::json!({
                "session_token": "synthetic-session-token",
                "trust_token": "synthetic-trust-token",
                "client_id": "synthetic-client",
            }))
            .expect("session json"),
        )
        .await
        .expect("persisted session");

        // A fresh cache would let persisted authentication skip accountLogin.
        // Recovery must clear it, then replace it with the validated account.
        let stale_cache = auth::responses::ValidationCache {
            validated_at: crate::dates::now_unix_seconds(),
            account_data: synthetic_cloudkit_auth_account(&mock_base, "stale-cache-principal"),
        };
        let cache_path = auth::validation_cache_file_path(directory.path(), username, "com");
        tokio::fs::write(
            &cache_path,
            serde_json::to_vec(&stale_cache).expect("cache json"),
        )
        .await
        .expect("stale validation cache");

        let owner =
            crate::state::db::account::AccountOwner::authenticated(username, "com", &account_data)
                .expect("account owner");
        let db = core_state(directory.path(), username, &owner).await;
        db.set_kv("sync_token:PrimarySync", "seeded-cursor")
            .await
            .expect("seed cursor");
        db.set_kv("pending_sync_token:epoch:PrimarySync", "seeded-debt")
            .await
            .expect("seed debt");
        drop(db);
        let media = directory.path().join("seeded.jpg");
        tokio::fs::write(&media, b"synthetic seeded media")
            .await
            .expect("seed media");

        let mut session =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .expect("initial session");

        let mut config = make_run_cycle_config();
        config.download.directory = directory.path().to_path_buf();
        config.auth.cookie_directory = directory.path().to_path_buf();
        config.auth.username = username.to_string();
        config.auth.domain = crate::types::Domain::Com;
        config.runtime.dry_run = false;
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(|| {
            panic!("persisted-session recovery must not request a password")
        });
        let notifier = crate::notifications::Notifier::new(None);

        let login_body = serde_json::to_value(&account_data).expect("login body");
        let unauthorized = serde_json::json!({
            "serverErrorCode": "AUTHENTICATION_FAILED",
            "reason": "no auth method found",
        });
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/accountLogin"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&login_body))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(
                "/database/1/com.apple.photos.cloud/production/private/records/query",
            ))
            .respond_with(ResponseTemplate::new(401).set_body_json(&unauthorized))
            .mount(&server)
            .await;

        let initial_data = auth::twofa::authenticate_with_token(
            &mut session,
            &auth::endpoints::Endpoints::for_test_base(&mock_base),
        )
        .await
        .expect("initial account login");
        let result = Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::initialize_libraries(
                auth::AuthResult {
                    session,
                    data: initial_data,
                    requires_2fa: false,
                },
                crate::retry::RetryConfig {
                    max_retries: 0,
                    base_delay_secs: 0,
                    max_delay_secs: 0,
                },
                &config,
                &password_provider,
                &notifier,
                crate::InputMode::NoInput,
            ),
        ))
        .await;

        let error = result.expect_err("a second CloudKit 401 must terminate initialization");
        assert!(
            error
                .downcast_ref::<crate::icloud::error::ICloudError>()
                .is_some_and(|error| matches!(
                    error,
                    crate::icloud::error::ICloudError::SessionExpired { status: 401 }
                )),
            "expected terminal SessionExpired(401), got: {error:#}"
        );

        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        let cloudkit_init = "/database/1/com.apple.photos.cloud/production/private/records/query";
        assert_eq!(
            paths,
            [
                "/setup/ws/1/accountLogin",
                cloudkit_init,
                "/setup/ws/1/validate",
                "/setup/ws/1/accountLogin",
                cloudkit_init,
            ],
            "expected exactly one recovery and no agreement request"
        );
        for request in &requests {
            let body = String::from_utf8_lossy(&request.body).to_ascii_lowercase();
            assert!(
                !body.contains("terms") && !body.contains("agreement") && !body.contains("accept"),
                "recovery must not send an agreement acceptance request"
            );
        }

        let recovered_cache: auth::responses::ValidationCache = serde_json::from_slice(
            &tokio::fs::read(&cache_path)
                .await
                .expect("recovered validation cache"),
        )
        .expect("cache json");
        assert!(
            recovered_cache.validated_at >= stale_cache.validated_at,
            "the recovered validation cache must not predate the stale cache"
        );
        assert_eq!(
            recovered_cache
                .account_data
                .ds_info
                .as_ref()
                .and_then(|info| info.dsid.as_deref()),
            Some("synthetic-principal-a"),
            "the successful persisted login must replace the stale cache"
        );

        let reopened = core_state(directory.path(), username, &owner).await;
        assert_eq!(
            reopened
                .get_kv("sync_token:PrimarySync")
                .await
                .expect("cursor")
                .as_deref(),
            Some("seeded-cursor")
        );
        assert_eq!(
            reopened
                .get_kv("pending_sync_token:epoch:PrimarySync")
                .await
                .expect("debt")
                .as_deref(),
            Some("seeded-debt")
        );
        assert_eq!(
            tokio::fs::read(&media).await.expect("media"),
            b"synthetic seeded media"
        );
    }

    /// Mid-cycle expiry goes through the same `reauthenticate` path as the
    /// startup test above: the stale validation cache is dropped, Apple
    /// checks the saved session (`/validate`, then `/accountLogin`), no
    /// password is read, and saved positions, owed work and media stay as
    /// they were. The new session replaces the old one in place and holds
    /// the account lock.
    #[tokio::test]
    async fn mid_cycle_expiry_recovers_through_the_startup_path_without_resetting_state() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!(
            "mid_cycle_expiry_recovers_through_the_startup_path_without_resetting_state"
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let username = "mid-cycle-recovery@example.invalid";
        let mock_base = server.uri();
        let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");

        tokio::fs::write(
            auth::session_file_path(directory.path(), username, "com"),
            serde_json::to_vec(&serde_json::json!({
                "session_token": "synthetic-session-token",
                "trust_token": "synthetic-trust-token",
                "client_id": "synthetic-client",
            }))
            .expect("session json"),
        )
        .await
        .expect("persisted session");
        let stale_cache = auth::responses::ValidationCache {
            validated_at: crate::dates::now_unix_seconds(),
            account_data: synthetic_cloudkit_auth_account(&mock_base, "stale-cache-principal"),
        };
        let cache_path = auth::validation_cache_file_path(directory.path(), username, "com");
        tokio::fs::write(
            &cache_path,
            serde_json::to_vec(&stale_cache).expect("cache json"),
        )
        .await
        .expect("stale validation cache");

        let owner =
            crate::state::db::account::AccountOwner::authenticated(username, "com", &account_data)
                .expect("account owner");
        let db = core_state(directory.path(), username, &owner).await;
        db.set_kv("sync_token:PrimarySync", "seeded-cursor")
            .await
            .expect("seed cursor");
        db.set_kv("pending_sync_token:epoch:PrimarySync", "seeded-debt")
            .await
            .expect("seed debt");
        drop(db);
        let media = directory.path().join("seeded.jpg");
        tokio::fs::write(&media, b"synthetic seeded media")
            .await
            .expect("seed media");

        let mut session =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .expect("cycle session");
        session.bind_principal(&account_data, None).unwrap();
        let principal = session.principal().map(str::to_owned);
        let generation = session.generation();
        let shared_session: auth::SharedSession =
            std::sync::Arc::new(tokio::sync::RwLock::new(session));

        let mut config = make_run_cycle_config();
        config.download.directory = directory.path().to_path_buf();
        config.auth.cookie_directory = directory.path().to_path_buf();
        config.auth.username = username.to_string();
        config.auth.domain = crate::types::Domain::Com;
        config.runtime.dry_run = false;
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(|| {
            panic!("persisted-session recovery must not request a password")
        });
        let notifier = crate::notifications::Notifier::new(None);

        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/accountLogin"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::to_value(&account_data).expect("login body")),
            )
            .mount(&server)
            .await;

        let mut attempts = 0;
        Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::recover_expired_cycle(
                &shared_session,
                &config,
                &password_provider,
                &notifier,
                &mut attempts,
                crate::InputMode::NoInput,
            ),
        ))
        .await
        .expect("mid-cycle recovery");
        assert_eq!(attempts, 1);

        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(
            paths,
            ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"],
            "mid-cycle recovery must take the same persisted-session path as startup"
        );
        let recovered_cache: auth::responses::ValidationCache = serde_json::from_slice(
            &tokio::fs::read(&cache_path)
                .await
                .expect("recovered validation cache"),
        )
        .expect("cache json");
        assert_eq!(
            recovered_cache
                .account_data
                .ds_info
                .as_ref()
                .and_then(|info| info.dsid.as_deref()),
            Some("synthetic-principal-a"),
        );

        let recovered = shared_session.read().await;
        assert_eq!(recovered.principal(), principal.as_deref());
        assert_eq!(recovered.generation(), generation);
        let lock_error =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .expect_err("the recovered session must hold the account lock");
        assert!(
            lock_error
                .downcast_ref::<auth::error::AuthError>()
                .is_some_and(auth::error::AuthError::is_lock_contention)
        );
        drop(recovered);

        let reopened = core_state(directory.path(), username, &owner).await;
        assert_eq!(
            reopened
                .get_kv("sync_token:PrimarySync")
                .await
                .expect("cursor")
                .as_deref(),
            Some("seeded-cursor")
        );
        assert_eq!(
            reopened
                .get_kv("pending_sync_token:epoch:PrimarySync")
                .await
                .expect("debt")
                .as_deref(),
            Some("seeded-debt")
        );
        assert_eq!(
            tokio::fs::read(&media).await.expect("media"),
            b"synthetic seeded media"
        );
    }

    /// When the saved session also fails mid-cycle, recovery strips the
    /// session's routing state (keeping the trust token, so 2FA is usually
    /// skipped) and signs in with the password, as startup does.
    #[tokio::test]
    async fn mid_cycle_expiry_falls_back_to_srp_after_stripping_routing_state() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!(
            "mid_cycle_expiry_falls_back_to_srp_after_stripping_routing_state"
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let username = "mid-cycle-srp@example.invalid";
        let mock_base = server.uri();
        let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");
        let session_path = auth::session_file_path(directory.path(), username, "com");
        tokio::fs::write(
            &session_path,
            serde_json::to_vec(&serde_json::json!({
                "session_token": "synthetic-session-token",
                "trust_token": "synthetic-trust-token",
                "client_id": "synthetic-client",
            }))
            .expect("session json"),
        )
        .await
        .expect("persisted session");

        let mut session =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .expect("cycle session");
        session.bind_principal(&account_data, None).unwrap();
        let shared_session: auth::SharedSession =
            std::sync::Arc::new(tokio::sync::RwLock::new(session));

        let mut config = make_run_cycle_config();
        config.auth.cookie_directory = directory.path().to_path_buf();
        config.auth.username = username.to_string();
        config.auth.domain = crate::types::Domain::Com;
        config.runtime.dry_run = false;
        let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&password_requests);
        // No password: SRP stops before any network request, which is
        // enough to show recovery reached it.
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            None
        });
        let notifier = crate::notifications::Notifier::new(None);

        for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
            Mock::given(method("POST"))
                .and(path(endpoint))
                .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
                .mount(&server)
                .await;
        }

        let mut attempts = 0;
        let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::recover_expired_cycle(
                &shared_session,
                &config,
                &password_provider,
                &notifier,
                &mut attempts,
                crate::InputMode::NoInput,
            ),
        ))
        .await
        .expect_err("recovery without a password must fail");
        assert!(
            error
                .downcast_ref::<auth::error::AuthError>()
                .is_some_and(|error| matches!(error, auth::error::AuthError::FailedLogin(_))),
            "expected FailedLogin, got: {error:#}"
        );

        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(
            paths,
            ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"],
            "after stripping, the session token is gone, so only SRP remains"
        );
        assert_eq!(
            password_requests.load(Ordering::SeqCst),
            2,
            "the saved-session attempt and the attempt after stripping both reach SRP"
        );
        let stripped: std::collections::HashMap<String, String> =
            serde_json::from_slice(&tokio::fs::read(&session_path).await.expect("session"))
                .expect("session json");
        assert!(!stripped.contains_key("session_token"));
        assert_eq!(
            stripped.get("trust_token").map(String::as_str),
            Some("synthetic-trust-token")
        );
    }

    /// #1262: when the saved-session attempt already discarded the session
    /// and signed in again from a clean state, its error stands. Sync must not
    /// strip with the generation from before, which reported "reset while
    /// idle", nor try the password a third time.
    #[tokio::test]
    async fn mid_cycle_reauth_after_a_clean_retry_reports_its_error() {
        use base64::Engine;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::matchers::{body_string_contains, method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!(
            "mid_cycle_reauth_after_a_clean_retry_reports_its_error"
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let username = "mid-cycle-clean@example.invalid";
        let mock_base = server.uri();
        let account_data = synthetic_cloudkit_auth_account(&mock_base, "synthetic-principal-a");
        tokio::fs::write(
            auth::session_file_path(directory.path(), username, "com"),
            serde_json::to_vec(&serde_json::json!({
                "session_token": "synthetic-session-token",
                "trust_token": "synthetic-trust-token",
                "client_id": "synthetic-client",
            }))
            .expect("session json"),
        )
        .await
        .expect("persisted session");

        let mut session =
            auth::session::Session::new(directory.path(), username, "https://www.icloud.com", None)
                .await
                .expect("cycle session");
        session.bind_principal(&account_data, None).unwrap();
        let shared_session: auth::SharedSession =
            std::sync::Arc::new(tokio::sync::RwLock::new(session));

        let mut config = make_run_cycle_config();
        config.auth.cookie_directory = directory.path().to_path_buf();
        config.auth.username = username.to_string();
        config.auth.domain = crate::types::Domain::Com;
        config.runtime.dry_run = false;
        let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&password_requests);
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(secrecy::SecretString::from("wrong-password"))
        });
        let notifier = crate::notifications::Notifier::new(None);

        for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
            Mock::given(method("POST"))
                .and(path(endpoint))
                .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
                .mount(&server)
                .await;
        }
        let b64 = base64::engine::general_purpose::STANDARD;
        Mock::given(method("POST"))
            .and(path("/appleauth/auth/signin/init"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "salt": b64.encode(b"salt1234"),
                "b": b64.encode([2u8]),
                "c": "challenge-token",
                "iteration": 1,
                "protocol": "s2k"
            })))
            .mount(&server)
            .await;
        // The saved trust token draws -20283; without it, the password is wrong.
        Mock::given(method("POST"))
            .and(path("/appleauth/auth/signin/complete"))
            .and(body_string_contains("synthetic-trust-token"))
            .respond_with(ResponseTemplate::new(401).set_body_string(
                r#"{"serviceErrors":[{"code":"-20283","message":"Check the account information you entered and try again."}]}"#,
            ))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/appleauth/auth/signin/complete"))
            .respond_with(ResponseTemplate::new(401).set_body_string(
                r#"{"serviceErrors":[{"code":"-20101","message":"Your Apple Account or password was incorrect."}]}"#,
            ))
            .mount(&server)
            .await;

        let mut attempts = 0;
        let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::recover_expired_cycle(
                &shared_session,
                &config,
                &password_provider,
                &notifier,
                &mut attempts,
                crate::InputMode::NoInput,
            ),
        ))
        .await
        .expect_err("a wrong password must fail");

        assert!(
            matches!(
                error.downcast_ref::<auth::error::AuthError>(),
                Some(auth::error::AuthError::TerminalAppleAuth { .. })
            ),
            "expected the wrong-password error, got: {error:#}"
        );
        let requests = server.received_requests().await.expect("requests");
        let completes = requests
            .iter()
            .filter(|request| request.url.path() == "/appleauth/auth/signin/complete")
            .count();
        assert_eq!(
            completes, 2,
            "the stale attempt and one clean retry, no third"
        );
        assert_eq!(password_requests.load(Ordering::SeqCst), 1);
    }

    /// Writes a saved session with a session token and trust token, and
    /// returns the cycle's shared session and a config pointing at it.
    async fn saved_session_for_recovery(
        directory: &std::path::Path,
        username: &str,
        mock_base: &str,
    ) -> (
        auth::SharedSession,
        crate::config::Config,
        std::path::PathBuf,
    ) {
        let account_data = synthetic_cloudkit_auth_account(mock_base, "synthetic-principal-a");
        let session_path = auth::session_file_path(directory, username, "com");
        tokio::fs::write(
            &session_path,
            serde_json::to_vec(&serde_json::json!({
                "session_token": "synthetic-session-token",
                "trust_token": "synthetic-trust-token",
                "client_id": "synthetic-client",
            }))
            .expect("session json"),
        )
        .await
        .expect("persisted session");
        let mut session =
            auth::session::Session::new(directory, username, "https://www.icloud.com", None)
                .await
                .expect("cycle session");
        session.bind_principal(&account_data, None).unwrap();
        let shared_session: auth::SharedSession =
            std::sync::Arc::new(tokio::sync::RwLock::new(session));
        let mut config = make_run_cycle_config();
        config.auth.cookie_directory = directory.to_path_buf();
        config.auth.username = username.to_string();
        config.auth.domain = crate::types::Domain::Com;
        config.runtime.dry_run = false;
        (shared_session, config, session_path)
    }

    fn saved_session_token(session_path: &std::path::Path) -> Option<String> {
        let saved: std::collections::HashMap<String, String> =
            serde_json::from_slice(&std::fs::read(session_path).expect("session"))
                .expect("session json");
        saved.get("session_token").cloned()
    }

    /// When Apple is busy at the check between watch-mode syncs, kei says
    /// the check failed, not that a sign-in failed, and runs the sync with
    /// the saved session.
    #[tokio::test]
    async fn watch_check_while_apple_is_busy_keeps_the_session_without_signing_in() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!(
            "watch_check_while_apple_is_busy_keeps_the_session_without_signing_in"
        );
        let directory = tempfile::tempdir().expect("tempdir");
        let mock_base = server.uri();
        let (shared_session, config, session_path) =
            saved_session_for_recovery(directory.path(), "watch-busy@example.invalid", &mock_base)
                .await;
        let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&password_requests);
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(secrecy::SecretString::from("password"))
        });
        let notifier = crate::notifications::Notifier::new(None);
        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(503).set_body_string("{}"))
            .mount(&server)
            .await;
        let (capture, _guard) = crate::test_helpers::TracingCapture::install();

        Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::reacquire_session(
                &shared_session,
                &config,
                &password_provider,
                &notifier,
                crate::InputMode::NoInput,
            ),
        ))
        .await
        .expect("a busy Apple does not stop watch mode");

        assert!(
            capture.contains_event(|event| event.level == tracing::Level::WARN
                && event.message().is_some_and(
                    |message| message.starts_with("Could not check the saved iCloud session")
                )
                && event
                    .field("error")
                    .is_some_and(|error| error.contains("busy"))),
            "{:?}",
            capture.events()
        );
        assert!(
            !capture.contains_event(|event| event
                .message()
                .is_some_and(|message| message.contains("Could not sign in again"))),
            "{:?}",
            capture.events()
        );
        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(paths, ["/setup/ws/1/validate"]);
        assert_eq!(password_requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            saved_session_token(&session_path).as_deref(),
            Some("synthetic-session-token")
        );
    }

    /// A wrong password is rejected the same way on a second try, and each
    /// try counts toward Apple's lockout. Recovery must send it once.
    #[tokio::test]
    async fn mid_cycle_reauth_sends_a_rejected_password_once() {
        use base64::Engine;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server =
            crate::start_wiremock_or_skip!("mid_cycle_reauth_sends_a_rejected_password_once");
        let directory = tempfile::tempdir().expect("tempdir");
        let mock_base = server.uri();
        let (shared_session, config, session_path) = saved_session_for_recovery(
            directory.path(),
            "rejected-password@example.invalid",
            &mock_base,
        )
        .await;
        let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&password_requests);
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(secrecy::SecretString::from("old-password"))
        });
        let notifier = crate::notifications::Notifier::new(None);

        for endpoint in ["/setup/ws/1/validate", "/setup/ws/1/accountLogin"] {
            Mock::given(method("POST"))
                .and(path(endpoint))
                .respond_with(ResponseTemplate::new(401).set_body_string("{}"))
                .mount(&server)
                .await;
        }
        let b64 = base64::engine::general_purpose::STANDARD;
        Mock::given(method("POST"))
            .and(path("/appleauth/auth/signin/init"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "salt": b64.encode(b"salt1234"),
                "b": b64.encode([2u8]),
                "c": "challenge-token",
                "iteration": 1,
                "protocol": "s2k"
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/appleauth/auth/signin/complete"))
            .respond_with(ResponseTemplate::new(401).set_body_string(
                r#"{"serviceErrors":[{"code":"-20101","message":"Your Apple Account or password was incorrect."}]}"#,
            ))
            .mount(&server)
            .await;

        let mut attempts = 0;
        let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::recover_expired_cycle(
                &shared_session,
                &config,
                &password_provider,
                &notifier,
                &mut attempts,
                crate::InputMode::NoInput,
            ),
        ))
        .await
        .expect_err("a wrong password must fail");

        assert!(
            matches!(
                error.downcast_ref::<auth::error::AuthError>(),
                Some(auth::error::AuthError::TerminalAppleAuth { .. })
            ),
            "expected the wrong-password error, got: {error:#}"
        );
        let requests = server.received_requests().await.expect("requests");
        let completes = requests
            .iter()
            .filter(|request| request.url.path() == "/appleauth/auth/signin/complete")
            .count();
        assert_eq!(completes, 1, "the rejected password is sent once");
        assert_eq!(password_requests.load(Ordering::SeqCst), 1);
        assert_eq!(
            saved_session_token(&session_path).as_deref(),
            Some("synthetic-session-token"),
            "the saved session is not stripped for a wrong password"
        );
    }

    /// When Apple's sign-in service is busy, recovery stops instead of
    /// stripping the saved session and signing in with the password.
    #[tokio::test]
    async fn mid_cycle_reauth_stops_while_apple_is_busy() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let server = crate::start_wiremock_or_skip!("mid_cycle_reauth_stops_while_apple_is_busy");
        let directory = tempfile::tempdir().expect("tempdir");
        let mock_base = server.uri();
        let (shared_session, config, session_path) =
            saved_session_for_recovery(directory.path(), "busy@example.invalid", &mock_base).await;
        let password_requests = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&password_requests);
        let password_provider: crate::password::PasswordProvider = std::sync::Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Some(secrecy::SecretString::from("password"))
        });
        let notifier = crate::notifications::Notifier::new(None);

        Mock::given(method("POST"))
            .and(path("/setup/ws/1/validate"))
            .respond_with(ResponseTemplate::new(503).set_body_string("{}"))
            .mount(&server)
            .await;

        let mut attempts = 0;
        let error = Box::pin(crate::auth::endpoints::with_test_endpoint(
            &mock_base,
            super::recover_expired_cycle(
                &shared_session,
                &config,
                &password_provider,
                &notifier,
                &mut attempts,
                crate::InputMode::NoInput,
            ),
        ))
        .await
        .expect_err("a busy Apple must fail recovery");

        assert_eq!(
            classify_auth_error(&error),
            AuthErrorClass::AppleBusy,
            "got: {error:#}"
        );
        let requests = server.received_requests().await.expect("requests");
        let paths: Vec<_> = requests.iter().map(|request| request.url.path()).collect();
        assert_eq!(paths, ["/setup/ws/1/validate"], "no password sign-in");
        assert_eq!(password_requests.load(Ordering::SeqCst), 0);
        assert_eq!(
            saved_session_token(&session_path).as_deref(),
            Some("synthetic-session-token"),
            "the saved session is kept for the next attempt"
        );
    }
}
