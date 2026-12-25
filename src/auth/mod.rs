//! iCloud authentication via Apple's SRP-6a variant with optional 2FA.
//!
//! The flow mirrors `icloudpd`'s `PyiCloudService` authentication:
//! session token validation → SRP login → 2FA challenge → session trust.

pub mod endpoints;
pub mod error;
pub mod responses;
pub mod session;
pub mod srp;
pub mod twofa;

use crate::retry::RetryConfig;
use std::future::Future;

/// Retry budget for Apple's auth endpoints (SRP init/complete, 2FA push,
/// 2FA submit). The flow is user-blocking, so we keep this short: three
/// tries total, short backoffs, capped by `Retry-After`.
pub(crate) const AUTH_RETRY_CONFIG: RetryConfig = RetryConfig {
    max_retries: 2,
    base_delay_secs: 2,
    max_delay_secs: 30,
};

use std::path::{Path, PathBuf};

use anyhow::Result;
use secrecy::ExposeSecret;
use uuid::Uuid;

use self::endpoints::Endpoints;
use self::error::{AuthError, RetryWithCleanAuth, SignInError, SignInFailure};
pub use self::responses::AccountLoginResponse;
use self::session::Session;
pub use self::session::SharedSession;
pub(crate) use self::session::{saved_session_generation, strip_session_routing_state};

/// Path to the session data file for a given user, without needing a `Session`.
pub fn session_file_path(cookie_dir: &Path, apple_id: &str, realm: &str) -> PathBuf {
    auth_file_path(cookie_dir, apple_id, ".session", realm)
}

/// Path to the validation cache file for a given user.
pub(crate) fn validation_cache_file_path(
    cookie_dir: &Path,
    apple_id: &str,
    realm: &str,
) -> PathBuf {
    auth_file_path(cookie_dir, apple_id, ".cache", realm)
}

/// Path to the persisted cookie jar for a given user.
pub(crate) fn cookiejar_file_path(cookie_dir: &Path, apple_id: &str, realm: &str) -> PathBuf {
    auth_file_path(cookie_dir, apple_id, "", realm)
}

fn auth_file_path(cookie_dir: &Path, apple_id: &str, suffix: &str, realm: &str) -> PathBuf {
    let mut filename = crate::account::namespace(apple_id, realm);
    filename.push_str(suffix);
    cookie_dir.join(filename)
}

/// Result of a successful authentication, including the account data payload.
pub struct AuthResult {
    pub session: Session,
    pub data: AccountLoginResponse,
    /// Whether 2FA was required (and performed) during this authentication.
    pub requires_2fa: bool,
}

impl std::fmt::Debug for AuthResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthResult")
            .field("session", &"<redacted>")
            .field("data", &"<...>")
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthFlowErrorClass {
    TransientAppleFailure,
    MisdirectedRequest,
    TwoFactorAtGeneration(session::SessionGeneration),
    PushForbidden,
    /// Apple refused a sign-in in a way saved session state can cause.
    StaleSessionState,
    RetryWithCleanAuth {
        removed_files: usize,
        generation: session::SessionGeneration,
    },
    Other,
}

pub(crate) fn two_factor_generation(error: &SignInError) -> Option<session::SessionGeneration> {
    match classify_auth_flow_error(error) {
        AuthFlowErrorClass::TwoFactorAtGeneration(generation) => Some(generation),
        _ => None,
    }
}

fn is_forbidden(error: &SignInError) -> bool {
    classify_auth_flow_error(error) == AuthFlowErrorClass::PushForbidden
}

/// Context for a sign-in that Apple refused with a rate limit or server error
/// after retries. The `AuthError` below it in the chain shows the HTTP status.
const APPLE_SIGN_IN_BUSY: &str =
    "Apple's sign-in service is busy or down. Wait a few minutes, then try again";

async fn map_push_error(session: &Session, error: SignInError) -> Result<SignInError, SignInError> {
    if session.loaded_persisted_auth() && is_forbidden(&error) {
        let removed_files = session
            .discard_persisted_auth()
            .await
            .map_err(|error| {
                SignInError::other(error.context("Could not remove the old saved iCloud session"))
            })?
            .len();
        return Ok(RetryWithCleanAuth {
            removed_files,
            generation: session.generation(),
        }
        .into());
    }
    Ok(error)
}

/// A password sign-in that fails after kei loaded a saved session may have
/// been refused because of that session's old cookies, session headers or
/// trust token, not the password (#1262). Discard the saved session so the
/// caller signs in once more from a clean state.
async fn map_srp_error(session: &Session, error: SignInError) -> Result<SignInError, SignInError> {
    let stale = classify_auth_flow_error(&error) == AuthFlowErrorClass::StaleSessionState;
    if stale && session.loaded_persisted_auth() && session.can_discard_persisted_auth() {
        tracing::debug!(error = %error, "Password sign-in failed after a saved session was loaded");
        let removed_files = session
            .discard_persisted_auth()
            .await
            .map_err(|error| {
                SignInError::other(error.context("Could not remove the old saved iCloud session"))
            })?
            .len();
        return Ok(RetryWithCleanAuth {
            removed_files,
            generation: session.generation(),
        }
        .into());
    }
    Ok(error)
}

/// A password provider that asks `provider` at most once and then gives the
/// same answer, so the one retry from a clean state does not prompt again.
/// Its copy of the password is dropped, and zeroed, with the last handle.
fn ask_password_once(
    provider: &crate::password::PasswordProvider,
) -> crate::password::PasswordProvider {
    let provider = std::sync::Arc::clone(provider);
    let answer: std::sync::Arc<std::sync::Mutex<Option<secrecy::SecretString>>> =
        std::sync::Arc::default();
    std::sync::Arc::new(move || {
        let mut answer = answer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(password) = answer.as_ref() {
            return Some(password.clone());
        }
        let password = provider()?;
        *answer = Some(password.clone());
        Some(password)
    })
}

async fn retry_once_after_stale_auth<T, F, Fut>(
    initial_generation: Option<session::SessionGeneration>,
    mut attempt: F,
) -> Result<T, SignInError>
where
    F: FnMut(Option<session::SessionGeneration>) -> Fut,
    Fut: Future<Output = Result<T, SignInError>>,
{
    match attempt(initial_generation).await {
        Err(error) => match classify_auth_flow_error(&error) {
            AuthFlowErrorClass::RetryWithCleanAuth {
                removed_files,
                generation,
            } => {
                tracing::warn!(
                    removed_files,
                    "iCloud rejected the saved session; signing in again from scratch"
                );
                attempt(Some(generation)).await
            }
            _ => Err(error),
        },
        result => result,
    }
}

/// Classify errors that change auth orchestration behavior.
///
/// Callers still return the original error; this only owns local branch
/// decisions for transient auth guidance and bounded 421 HTTP-pool recovery.
fn classify_auth_flow_error(err: &SignInError) -> AuthFlowErrorClass {
    match err.failure() {
        SignInFailure::RetryWithCleanAuth(error) => AuthFlowErrorClass::RetryWithCleanAuth {
            removed_files: error.removed_files,
            generation: error.generation,
        },
        SignInFailure::Auth(AuthError::TwoFactorRequiredAt(generation)) => {
            AuthFlowErrorClass::TwoFactorAtGeneration(*generation)
        }
        SignInFailure::Auth(error) if error.is_transient_apple_failure() => {
            AuthFlowErrorClass::TransientAppleFailure
        }
        SignInFailure::Auth(error) if error.is_misdirected_request() => {
            AuthFlowErrorClass::MisdirectedRequest
        }
        SignInFailure::Auth(AuthError::ApiError { code: 403, .. }) => {
            AuthFlowErrorClass::PushForbidden
        }
        SignInFailure::Auth(error) if error.may_come_from_stale_session() => {
            AuthFlowErrorClass::StaleSessionState
        }
        SignInFailure::Auth(_) | SignInFailure::Other(_) => AuthFlowErrorClass::Other,
    }
}

/// Top-level authentication orchestrator, using the process input mode
/// captured at startup.
///
/// 1. Tries to validate the existing session token.
/// 2. If invalid, obtains a password and performs SRP authentication.
/// 3. Authenticates with the resulting token.
/// 4. Checks if 2FA is required; if `code` is `Some`, submits it directly,
///    otherwise prompts the user interactively.
/// 5. Returns the authenticated session and account data.
///
/// When `code` is `None` and the captured input mode disallows prompts,
/// returns `AuthError::TwoFactorRequired` so the caller can handle it.
pub(crate) async fn authenticate_in_input_mode(
    cookie_dir: &Path,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    domain: &str,
    client_id: Option<String>,
    timeout_secs: Option<u64>,
    code: Option<&str>,
    input_mode: crate::InputMode,
) -> Result<AuthResult, SignInError> {
    authenticate_with_modes(
        cookie_dir,
        apple_id,
        password_provider,
        domain,
        client_id,
        timeout_secs,
        code,
        crate::personality::Mode::Off,
        input_mode,
        None,
        AuthPersistence::Writable,
    )
    .await
}

/// Explicit legacy adoption requires a fresh password/2FA exchange, even if a
/// valid session exists in the new namespace. Legacy artifacts are never read.
pub(crate) async fn authenticate_fresh_for_adoption(
    directory: &Path,
    username: &str,
    provider: &crate::password::PasswordProvider,
    domain: &str,
    code: Option<&str>,
    input_mode: crate::InputMode,
) -> Result<AuthResult, SignInError> {
    let endpoints = Endpoints::for_domain(domain).map_err(SignInError::other)?;
    let session = Session::new_fresh(directory, username, endpoints.home).await?;
    authenticate_inner(
        session,
        &endpoints,
        username,
        provider,
        domain,
        None,
        code,
        crate::personality::Mode::Off,
        input_mode,
    )
    .await
}

#[derive(Clone, Copy)]
pub(crate) enum AuthPersistence {
    Writable,
    ReadOnly,
}

/// Authenticate with caller-resolved output, input, and persistence policies.
#[allow(
    clippy::too_many_arguments,
    reason = "input and personality modes are independent startup policies"
)]
pub(crate) async fn authenticate_with_modes(
    cookie_dir: &Path,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    domain: &str,
    client_id: Option<String>,
    timeout_secs: Option<u64>,
    code: Option<&str>,
    mode: crate::personality::Mode,
    input_mode: crate::InputMode,
    expected_generation: Option<session::SessionGeneration>,
    persistence: AuthPersistence,
) -> Result<AuthResult, SignInError> {
    #[cfg(debug_assertions)]
    if std::env::var("KEI_UNSTABLE_FAKE_TWO_FACTOR_REQUIRED_FOR_TESTS").as_deref() == Ok("1") {
        tracing::warn!("Offline 2FA-required test seam enabled; skipping Apple authentication");
        return Err(AuthError::TwoFactorRequired.into());
    }

    let endpoints = Endpoints::for_domain(domain).map_err(SignInError::other)?;
    if matches!(persistence, AuthPersistence::ReadOnly) {
        let session =
            Session::new_read_only(cookie_dir, apple_id, endpoints.home, timeout_secs).await?;
        return authenticate_inner(
            session,
            &endpoints,
            apple_id,
            password_provider,
            domain,
            client_id,
            code,
            mode,
            input_mode,
        )
        .await;
    }
    let password_provider = &ask_password_once(password_provider);
    retry_once_after_stale_auth(expected_generation, |generation| {
        let client_id = client_id.clone();
        let endpoints = &endpoints;
        async move {
            let session = match generation {
                Some(generation) => {
                    Session::new_after_release(
                        cookie_dir,
                        apple_id,
                        endpoints.home,
                        timeout_secs,
                        generation,
                    )
                    .await?
                }
                None => Session::new(cookie_dir, apple_id, endpoints.home, timeout_secs).await?,
            };
            authenticate_inner(
                session,
                endpoints,
                apple_id,
                password_provider,
                domain,
                client_id,
                code,
                mode,
                input_mode,
            )
            .await
        }
    })
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "mode is a UX gate threaded through to the 2FA prompt narration"
)]
async fn authenticate_inner(
    mut session: Session,
    endpoints: &Endpoints,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    domain: &str,
    client_id: Option<String>,
    code: Option<&str>,
    mode: crate::personality::Mode,
    input_mode: crate::InputMode,
) -> Result<AuthResult, SignInError> {
    // Prefer persisted client_id to maintain session continuity across runs
    let client_id = session
        .client_id()
        .map(str::to_owned)
        .or(client_id)
        .unwrap_or_else(|| format!("auth-{}", Uuid::new_v4()));
    session.set_client_id(&client_id);

    // Fast path: if we validated recently, skip the Apple /validate call entirely.
    // The cookies and session token are still in the session file; if they've
    // actually gone stale, the first CloudKit call will 421 and trigger re-auth.
    if code.is_none()
        && let Some(cached) = cached_validation(&session).await
    {
        tracing::debug!("Session validated recently, skipping /validate call");
        return Ok(AuthResult {
            session,
            data: cached,
            requires_2fa: false,
        });
    }

    let (data, validated_existing_session) = sign_in(
        &mut session,
        endpoints,
        apple_id,
        password_provider,
        &client_id,
        domain,
    )
    .await?;

    let requires_2fa = !validated_existing_session && check_requires_2fa(&data);
    if requires_2fa {
        // Headless with no code: bail without any Apple API calls.
        // The user triggers the push manually via `get-code`.
        if code.is_none() && !input_mode.can_prompt() {
            return Err(AuthError::TwoFactorRequiredAt(session.generation()).into());
        }
        tracing::info!("iCloud needs a two-factor code to sign in");

        const MAX_WRONG_CODES: u32 = 3;
        let verified = if let Some(c) = code {
            // Headless: code provided directly (e.g. submit-code subcommand).
            // Do NOT trigger a push — it would invalidate the code being submitted.
            twofa::submit_2fa_code(&mut session, endpoints, &client_id, domain, c).await?
        } else {
            // Interactive: prompt on stdin (terminal confirmed above).
            // Always trigger an explicit push before prompting. SRP pushes
            // a code for some accounts but not all — the explicit push
            // ensures every account gets one. Apple deduplicates, so
            // accounts that already got a code from SRP won't see a second.
            if let Err(error) =
                twofa::trigger_push_notification(&mut session, endpoints, &client_id, domain).await
            {
                let error = map_push_error(&session, error).await?;
                if matches!(
                    classify_auth_flow_error(&error),
                    AuthFlowErrorClass::RetryWithCleanAuth { .. }
                        | AuthFlowErrorClass::PushForbidden
                ) {
                    return Err(error);
                }
                tracing::warn!(
                    error = %error,
                    "Could not ask Apple to send a two-factor code to your devices"
                );
            }

            let mut wrong_codes = 0u32;
            let mut verified = false;
            loop {
                let input = twofa::prompt_2fa_code(mode)
                    .await
                    .map_err(SignInError::other)?;
                if input.is_empty() {
                    // User didn't receive a code - trigger explicit push.
                    request_new_code(&mut session, endpoints, &client_id, domain).await;
                    continue;
                }
                if twofa::submit_2fa_code(&mut session, endpoints, &client_id, domain, &input)
                    .await?
                {
                    verified = true;
                    break;
                }
                wrong_codes += 1;
                if wrong_codes >= MAX_WRONG_CODES {
                    break;
                }
                tracing::warn!(
                    attempt = wrong_codes,
                    max = MAX_WRONG_CODES,
                    "That two-factor code did not work; try again"
                );
            }
            verified
        };

        if !verified {
            let reason = if code.is_some() {
                "the code was not accepted. Check the code and try again.".to_owned()
            } else {
                format!(
                    "the code was not accepted {MAX_WRONG_CODES} times. Run the command again to get a new code."
                )
            };
            return Err(AuthError::TwoFactorFailed(reason).into());
        }

        twofa::trust_session(&mut session, endpoints, &client_id, domain).await?;
        // Re-authenticate to get fresh account data with 2FA-elevated privileges
        let account_data = twofa::authenticate_with_token(&mut session, endpoints).await?;

        tracing::info!("Signed in to iCloud");
        session.save_validation_cache(&account_data).await;
        return Ok(AuthResult {
            session,
            data: account_data,
            requires_2fa: true,
        });
    }

    tracing::info!("Signed in to iCloud");
    session.save_validation_cache(&data).await;
    Ok(AuthResult {
        session,
        data,
        requires_2fa: false,
    })
}

/// Trigger a 2FA push notification to trusted devices.
///
/// Performs SRP authentication (if needed) to establish a valid session,
/// then sends the push notification via Apple's bridge endpoint. This is
/// the `get-code` command's backend.
pub async fn send_2fa_push(
    cookie_dir: &Path,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    domain: &str,
) -> Result<(), SignInError> {
    let endpoints = Endpoints::for_domain(domain).map_err(SignInError::other)?;
    let password_provider = &ask_password_once(password_provider);
    retry_once_after_stale_auth(None, |generation| {
        send_2fa_push_inner(
            cookie_dir,
            apple_id,
            password_provider,
            domain,
            &endpoints,
            generation,
        )
    })
    .await
}

async fn send_2fa_push_inner(
    cookie_dir: &Path,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    domain: &str,
    endpoints: &Endpoints,
    expected_generation: Option<session::SessionGeneration>,
) -> Result<(), SignInError> {
    let mut session = match expected_generation {
        Some(generation) => {
            Session::new_after_release(cookie_dir, apple_id, endpoints.home, None, generation)
                .await?
        }
        None => Session::new(cookie_dir, apple_id, endpoints.home, None).await?,
    };

    let client_id = session
        .client_id()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("auth-{}", Uuid::new_v4()));
    session.set_client_id(&client_id);

    if cached_validation(&session).await.is_some() {
        tracing::debug!("Session validated recently; no 2FA push is needed for cached session");
        return already_authenticated();
    }

    let (data, validated) = sign_in(
        &mut session,
        endpoints,
        apple_id,
        password_provider,
        &client_id,
        domain,
    )
    .await?;
    if validated {
        session.save_validation_cache(&data).await;
        tracing::debug!("Existing session token is valid; no 2FA push is needed");
        return already_authenticated();
    }

    if !check_requires_2fa(&data) {
        return already_authenticated();
    }

    match twofa::trigger_push_notification(&mut session, endpoints, &client_id, domain).await {
        Ok(()) => Ok(()),
        Err(error) => Err(map_push_error(&session, error).await?),
    }
}

/// Ask Apple to send a new two-factor code, and say whether that worked.
async fn request_new_code(
    session: &mut Session,
    endpoints: &Endpoints,
    client_id: &str,
    domain: &str,
) {
    match twofa::trigger_push_notification(session, endpoints, client_id, domain).await {
        Ok(()) => {
            tracing::info!(
                "Asked Apple for a new two-factor code. Check your trusted Apple devices."
            );
        }
        Err(e) => {
            tracing::warn!(
                error = %e,
                "Could not ask Apple to send a two-factor code to your devices"
            );
        }
    }
}

fn already_authenticated() -> Result<(), SignInError> {
    Err(SignInError::other(anyhow::anyhow!(
        "kei is already signed in to iCloud; no two-factor code is needed."
    )))
}

/// Check whether the saved session still works, without the password.
///
/// Returns `true` if `/validate` or `/accountLogin` accepts it, and `false`
/// if both refuse it, Apple wants a two-factor code, or iCloud moved the
/// account to another server. A busy Apple (HTTP 429 or 5xx) is an error:
/// the session may still be good.
pub async fn validate_session(session: &mut Session, domain: &str) -> Result<bool, SignInError> {
    let endpoints = Endpoints::for_domain(domain).map_err(SignInError::other)?;
    if let Some(cached) = cached_validation(session).await {
        session.bind_principal(&cached, None)?;
        tracing::debug!("Session validated recently, skipping idle re-validation");
        return Ok(true);
    }

    let data = match use_saved_session(session, &endpoints, false).await? {
        SavedSession::Validated(data) => {
            session.bind_principal(&data, None)?;
            session.save_validation_cache(&data).await;
            return Ok(true);
        }
        SavedSession::LoggedIn(data) => data,
        SavedSession::Refused => return Ok(false),
    };
    // `/accountLogin` accepted the session. It is valid only if Apple
    // still trusts it without a two-factor code.
    session.bind_principal(&data, None)?;
    if check_requires_2fa(&data) {
        return Ok(false);
    }
    // If Apple rerouted the account to a different CloudKit partition, the
    // stored ckdatabasews URL is stale. Return false to force full re-auth,
    // which rebuilds PhotosService with the new URL.
    let fresh_url = data
        .webservices
        .as_ref()
        .and_then(|ws| ws.ckdatabasews.as_ref())
        .map(|ep| ep.url.as_str());
    let stored_url = session.session_data.get("ckdatabasews_url");
    if let (Some(fresh), Some(stored)) = (fresh_url, stored_url)
        && fresh != stored
    {
        tracing::info!(
            old_endpoint = %crate::redact::endpoint(stored),
            new_endpoint = %crate::redact::endpoint(fresh),
            "iCloud moved this account to a different server; signing in again"
        );
        return Ok(false);
    }
    session.save_validation_cache(&data).await;
    Ok(true)
}

/// The one sign-in sequence: the saved session ([`use_saved_session`]), then
/// the password ([`sign_in_with_password`]) if Apple refused it.
///
/// Returns the account data, and whether `/validate` accepted the saved
/// session as it is. Only then can a two-factor check be skipped.
async fn sign_in(
    session: &mut Session,
    endpoints: &Endpoints,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    client_id: &str,
    domain: &str,
) -> Result<(AccountLoginResponse, bool), SignInError> {
    match use_saved_session(session, endpoints, true).await? {
        SavedSession::Validated(data) => Ok((data, true)),
        SavedSession::LoggedIn(data) => Ok((data, false)),
        SavedSession::Refused => {
            let data = sign_in_with_password(
                session,
                endpoints,
                apple_id,
                password_provider,
                client_id,
                domain,
            )
            .await?;
            Ok((data, false))
        }
    }
}

/// How the saved session fared in [`use_saved_session`].
enum SavedSession {
    /// `/validate` accepted the saved session as it is.
    Validated(AccountLoginResponse),
    /// `/validate` refused it, but `/accountLogin` accepted it.
    LoggedIn(AccountLoginResponse),
    /// There is no saved session, or Apple refused it. Signing in needs the
    /// password ([`sign_in_with_password`]).
    Refused,
}

/// The saved-session half of the one sign-in sequence: `/validate`, then
/// `/accountLogin`. A refusal goes on to [`sign_in_with_password`] where the
/// caller allows it; `password_follows` says whether it does, so 421
/// recovery only prepares a password sign-in that will happen.
///
/// `/validate` is strict and often refuses sessions that `/accountLogin`
/// accepts (for example trusted sessions loaded from disk), so a refusal
/// there is not final. Apple rate-limits password sign-ins to about 10 per
/// rolling window, so the password is the last resort, and a busy Apple
/// (HTTP 429 or 5xx) at either step stops the sign-in with an error.
///
/// The 421 recovery is bounded. Each branch takes at most one action and
/// then advances:
///   1. `/validate` 421 → reset the HTTP pool, go on to `/accountLogin`.
///   2. `/accountLogin` 421 after that reset → go on to the password, without
///      a second reset.
///   3. `/accountLogin` 421 without an earlier reset → reset the pool, go on
///      to the password.
///   4. After the password, `/accountLogin` once more; if that 421s, reset
///      the pool and retry it exactly once ([`sign_in_with_password`]).
///
/// No branch loops back to an earlier step, so the sequence ends.
async fn use_saved_session(
    session: &mut Session,
    endpoints: &Endpoints,
    password_follows: bool,
) -> Result<SavedSession, SignInError> {
    if !session.session_data.contains_key("session_token") {
        return Ok(SavedSession::Refused);
    }
    let mut pool_reset = false;
    tracing::debug!("Checking session token validity");
    match twofa::validate_token(session, endpoints).await {
        Ok(data) => {
            tracing::debug!("Existing session token is valid");
            return Ok(SavedSession::Validated(data));
        }
        Err(e) => match classify_auth_flow_error(&e) {
            AuthFlowErrorClass::TransientAppleFailure => {
                return Err(e.context(APPLE_SIGN_IN_BUSY));
            }
            AuthFlowErrorClass::MisdirectedRequest => {
                tracing::debug!(
                    error = %e,
                    "validate returned 421 Misdirected Request; resetting HTTP pool \
                     before accountLogin"
                );
                session.reset_http_clients().map_err(SignInError::other)?;
                pool_reset = true;
            }
            _ => {
                tracing::debug!(error = %e, "validate refused the session token");
            }
        },
    }

    tracing::debug!("Trying accountLogin with the session token");
    match twofa::authenticate_with_token(session, endpoints).await {
        Ok(data) => {
            tracing::debug!("accountLogin accepted the session token");
            Ok(SavedSession::LoggedIn(data))
        }
        Err(e) => {
            match classify_auth_flow_error(&e) {
                AuthFlowErrorClass::TransientAppleFailure => {
                    return Err(e.context(APPLE_SIGN_IN_BUSY));
                }
                AuthFlowErrorClass::MisdirectedRequest if pool_reset && password_follows => {
                    tracing::warn!(
                        error = %e,
                        "iCloud again sent the sign-in to the wrong server (HTTP 421); \
                         signing in with your password instead"
                    );
                    return Ok(SavedSession::Refused);
                }
                AuthFlowErrorClass::MisdirectedRequest if password_follows => {
                    tracing::debug!(
                        error = %e,
                        "accountLogin returned 421 Misdirected Request; resetting HTTP pool \
                         before SRP"
                    );
                    session.reset_http_clients().map_err(SignInError::other)?;
                }
                _ => {
                    tracing::debug!(error = %e, "accountLogin refused the session token");
                }
            }
            if password_follows {
                if matches!(e.failure(), SignInFailure::Auth(_)) {
                    tracing::info!(
                        "iCloud no longer accepts the saved session; signing in with your password"
                    );
                } else {
                    // No reply, or one kei cannot read, is not a refusal.
                    tracing::warn!(
                        error = %e,
                        "Could not check the saved session with iCloud; signing in with your \
                         password"
                    );
                }
            }
            Ok(SavedSession::Refused)
        }
    }
}

/// The password half of the one sign-in sequence: SRP, then `/accountLogin`.
async fn sign_in_with_password(
    session: &mut Session,
    endpoints: &Endpoints,
    apple_id: &str,
    password_provider: &crate::password::PasswordProvider,
    client_id: &str,
    domain: &str,
) -> Result<AccountLoginResponse, SignInError> {
    // SRP re-mints the session cookies. The trust token is kept across it
    // (see `strip_session_routing_state`), so 2FA is skipped in the common
    // case.
    let password = crate::password::invoke_password_provider(password_provider)
        .await
        .ok_or_else(|| {
            AuthError::FailedLogin(
                "No password was available. See the password error above.".into(),
            )
        })?;
    tracing::debug!("Authenticating");
    if let Err(error) = srp::authenticate_srp(
        session,
        endpoints,
        apple_id,
        password.expose_secret(),
        client_id,
        domain,
    )
    .await
    {
        return Err(map_srp_error(session, error).await?);
    }
    drop(password);

    // Post-SRP cookies are fresh, so a 421 here is narrow (HTTP/2 pool still
    // pinned to the wrong partition). Reset the pool once and retry so the
    // caller doesn't see an AuthError::ServiceError that the session
    // init-retry (which matches on ICloudError) would miss.
    let data = match twofa::authenticate_with_token(session, endpoints).await {
        Ok(data) => data,
        Err(e) if classify_auth_flow_error(&e) == AuthFlowErrorClass::MisdirectedRequest => {
            tracing::debug!(
                error = %e,
                "accountLogin returned 421 Misdirected Request after SRP; \
                 resetting HTTP pool and retrying once"
            );
            session.reset_http_clients().map_err(SignInError::other)?;
            twofa::authenticate_with_token(session, endpoints).await?
        }
        Err(e) => return Err(e),
    };
    Ok(data)
}

async fn cached_validation(session: &Session) -> Option<AccountLoginResponse> {
    if !session.session_data.contains_key("session_token") {
        return None;
    }
    session
        .load_validation_cache(responses::VALIDATION_CACHE_GRACE_SECS)
        .await
}

/// Apple's HSA2 (two-step verification v2) requires all three conditions:
/// the account uses `HSAv2`, the browser isn't trusted yet, and the account
/// has a device capable of receiving verification codes.
fn check_requires_2fa(data: &AccountLoginResponse) -> bool {
    let (hsa_version, has_qualifying_device) = match &data.ds_info {
        Some(ds) => (ds.hsa_version, ds.has_i_cloud_qualifying_device),
        None => (0, false),
    };

    hsa_version == 2
        && (data.hsa_challenge_required || !data.hsa_trusted_browser)
        && has_qualifying_device
}

#[cfg(test)]
mod tests;
