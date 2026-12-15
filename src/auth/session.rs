use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use fs4::fs_std::FileExt;
use reqwest::header::{HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use reqwest::{Client, Response};

use super::error::{AuthError, SignInError};
use serde_json::Value;
use tokio::fs;

mod cookies;
mod files;

use self::cookies::{CookieEntry, broad_cookie_domain, is_cookie_expired};
use self::files::{
    any_exists, atomic_write, read_lock_generation, read_present, write_lock_generation,
};
pub(crate) use self::files::{
    persisted_auth_files, saved_session_generation, strip_session_routing_state,
};

/// Apple's auth APIs return session state in custom HTTP headers.
/// We capture these after every request to maintain session continuity.
const HEADER_DATA: &[(&str, &str)] = &[
    ("X-Apple-ID-Account-Country", "account_country"),
    ("X-Apple-ID-Session-Id", "session_id"),
    ("X-Apple-Session-Token", "session_token"),
    ("X-Apple-TwoSV-Trust-Token", "trust_token"),
    ("X-Apple-TwoSV-Trust-Eligible", "trust_eligible"),
    ("X-Apple-I-Rscd", "apple_rscd"),
    ("X-Apple-I-Ercd", "apple_ercd"),
    ("scnt", "scnt"),
];

const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/138.0.0.0 Safari/537.36";

/// Why a request to Apple's sign-in service failed before kei had a reply to
/// read. The sign-in retries match on it.
///
/// It converts into the `anyhow::Error` of the error it holds, so messages
/// and error reports see the same error as before it existed.
pub(crate) enum RequestError {
    /// The request or its reply did not arrive.
    Transport(reqwest::Error),
    /// kei could not save the session state Apple sent back. Only reported.
    Other(anyhow::Error),
}

impl From<reqwest::Error> for RequestError {
    fn from(error: reqwest::Error) -> Self {
        Self::Transport(error)
    }
}

impl From<RequestError> for anyhow::Error {
    fn from(error: RequestError) -> Self {
        match error {
            RequestError::Transport(error) => error.into(),
            RequestError::Other(error) => error,
        }
    }
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(error) => crate::error_chain::fmt_chain(f, &[], error),
            Self::Other(error) => crate::error_chain::fmt_anyhow(f, error),
        }
    }
}

/// Shows the variant and the message chain, as the `anyhow::Error` this
/// stands for would, and no request details.
impl std::fmt::Debug for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let variant = match self {
            Self::Transport(_) => "Transport",
            Self::Other(_) => "Other",
        };
        write!(f, "{variant}({self:#})")
    }
}

/// Thread-safe shared session handle for use across the download layer.
/// The `Arc` enables cheap cloning; the `RwLock` allows concurrent reads
/// (HTTP requests) with exclusive writes (session refresh / re-auth).
pub type SharedSession = Arc<tokio::sync::RwLock<Session>>;

fn realm_for_home(home: &str) -> Result<&'static str> {
    match home {
        "https://www.icloud.com" => Ok("com"),
        "https://www.icloud.com.cn" => Ok("cn"),
        // Local test servers represent the international realm.
        #[cfg(test)]
        _ => Ok("com"),
        #[cfg(not(test))]
        _ => anyhow::bail!("Unsupported authentication provider realm"),
    }
}

/// Maximum length for sanitized usernames used in file paths.
/// Long usernames are truncated and suffixed with a hash to stay under OS limits.
const MAX_SANITIZED_USERNAME_LEN: usize = 64;

/// Sanitize a username by keeping only word characters (alphanumeric + underscore).
/// Equivalent to Python's `re.match(r"\w", c)` filter.
///
/// Truncates to [`MAX_SANITIZED_USERNAME_LEN`] with a hash suffix if too long,
/// preventing OS "File name too long" errors.
#[expect(
    clippy::string_slice,
    reason = "indices from char_indices() are always valid char boundaries"
)]
pub fn sanitize_username(username: &str) -> String {
    let mut sanitized = String::with_capacity(username.len());
    sanitized.extend(
        username
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_'),
    );
    if sanitized.len() <= MAX_SANITIZED_USERNAME_LEN {
        sanitized
    } else {
        // Use a simple hash (FNV-like) to keep uniqueness in truncated names
        let hash = sanitized.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        let prefix_len = MAX_SANITIZED_USERNAME_LEN - 17; // room for "_" + 16 hex digits
        // Find the last char boundary at or before prefix_len to avoid
        // panicking on multi-byte UTF-8 (e.g. CJK usernames).
        let prefix_end = sanitized[..prefix_len]
            .char_indices()
            .last()
            .map_or(prefix_len, |(i, c)| i + c.len_utf8());
        format!("{}_{:016x}", &sanitized[..prefix_end], hash)
    }
}

/// Per-account lock plus a generation that invalidates sessions released for watch sleep.
#[derive(Debug)]
pub(crate) struct SessionStateGuard {
    cookie_dir: PathBuf,
    sanitized_username: String,
    lock_file: std::fs::File,
    generation: AtomicU64,
    locked: AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionGeneration(u64);

impl SessionStateGuard {
    pub(crate) async fn acquire(
        cookie_dir: &Path,
        username: &str,
        realm: &str,
    ) -> Result<Arc<Self>, SignInError> {
        Self::acquire_with_generation(cookie_dir, username, realm, None).await
    }

    async fn acquire_with_generation(
        cookie_dir: &Path,
        username: &str,
        realm: &str,
        expected_generation: Option<SessionGeneration>,
    ) -> Result<Arc<Self>, SignInError> {
        let cookie_dir = cookie_dir.to_path_buf();
        fs::create_dir_all(&cookie_dir)
            .await
            .with_context(|| {
                format!(
                    "Could not create kei's data folder {}",
                    cookie_dir.display()
                )
            })
            .map_err(SignInError::other)?;
        let sanitized_username = crate::account::namespace(username, realm);
        let lock_path = cookie_dir.join(format!("{sanitized_username}.lock"));
        tokio::task::spawn_blocking(move || {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)
                .with_context(|| {
                    format!("Could not create session lock file {}", lock_path.display())
                })
                .map_err(SignInError::other)?;
            let acquired = file
                .try_lock_exclusive()
                .with_context(|| format!("Could not acquire session lock {}", lock_path.display()))
                .map_err(SignInError::other)?;
            if !acquired {
                return Err(AuthError::LockContention(format!(
                    "Another kei instance is running for this account (lock: {}). If running in Docker, check for orphaned containers with `docker ps` and stop them with `docker stop <name>`.",
                    lock_path.display()
                ))
                .into());
            }
            // Own the acquired lock before fallible generation validation so
            // rejected construction also explicitly unlocks inherited descriptors.
            let guard = Self {
                cookie_dir,
                sanitized_username,
                lock_file: file,
                generation: AtomicU64::new(0),
                locked: AtomicBool::new(true),
            };
            let generation = read_lock_generation(&guard.lock_file).map_err(SignInError::other)?;
            if expected_generation.is_some_and(|expected| expected.0 != generation) {
                return Err(AuthError::SessionReset.into());
            }
            guard.generation.store(generation, Ordering::Release);
            Ok::<_, SignInError>(Arc::new(guard))
        })
        .await
        .map_err(SignInError::other)?
    }

    pub(crate) fn files(&self) -> [PathBuf; 3] {
        [
            self.cookie_dir.join(&self.sanitized_username),
            self.cookie_dir
                .join(format!("{}.session", self.sanitized_username)),
            self.cookie_dir
                .join(format!("{}.cache", self.sanitized_username)),
        ]
    }

    async fn has_replayable_auth(&self) -> std::io::Result<bool> {
        let [cookies, session, _] = self.files();
        any_exists(vec![cookies, session]).await
    }

    fn generation(&self) -> SessionGeneration {
        SessionGeneration(self.generation.load(Ordering::Acquire))
    }

    pub(crate) async fn discard(self: &Arc<Self>) -> Result<Vec<PathBuf>> {
        anyhow::ensure!(
            self.locked.load(Ordering::Acquire),
            "Cannot discard iCloud authentication state without the account lock"
        );
        let generation = self
            .generation
            .load(Ordering::Acquire)
            .checked_add(1)
            .context("Session lock generation overflow")?;
        // A canceled caller must not unlock while this noncancelable writer
        // still modifies the generation. Retain the owner, not just its file.
        let guard = Arc::clone(self);
        tokio::task::spawn_blocking(move || write_lock_generation(&guard.lock_file, generation))
            .await??;
        self.generation.store(generation, Ordering::Release);

        let mut removed = Vec::new();
        let mut first_error = None;
        for path in self.files() {
            match fs::remove_file(&path).await {
                Ok(()) => removed.push(path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) if first_error.is_none() => {
                    first_error = Some(
                        anyhow::Error::new(e)
                            .context(format!("Could not remove {}", path.display())),
                    );
                }
                Err(_) => {}
            }
        }
        match first_error {
            Some(error) => Err(error),
            None => Ok(removed),
        }
    }

    fn release(&self) -> Result<()> {
        if !self.locked.load(Ordering::Acquire) {
            return Ok(());
        }
        FileExt::unlock(&self.lock_file).context("Could not release the session lock file")?;
        self.locked.store(false, Ordering::Release);
        Ok(())
    }

    fn reacquire(&self) -> Result<(), SignInError> {
        if self.locked.load(Ordering::Acquire) {
            return Ok(());
        }
        let acquired = self
            .lock_file
            .try_lock_exclusive()
            .context("Could not reacquire the session lock")
            .map_err(SignInError::other)?;
        if !acquired {
            return Err(AuthError::LockContention(
                "Another kei command started using the saved iCloud session while this one was waiting."
                    .into(),
            )
            .into());
        }
        let generation = match read_lock_generation(&self.lock_file) {
            Ok(generation) => generation,
            Err(error) => {
                let _ = FileExt::unlock(&self.lock_file);
                return Err(SignInError::other(error));
            }
        };
        if generation != self.generation.load(Ordering::Acquire) {
            FileExt::unlock(&self.lock_file).map_err(SignInError::other)?;
            return Err(AuthError::SessionReset.into());
        }
        self.locked.store(true, Ordering::Release);
        Ok(())
    }
}

impl Drop for SessionStateGuard {
    fn drop(&mut self) {
        // Closing our descriptor alone can leave a forked child's copy holding
        // the shared open-file-description lock until exec or exit.
        if let Err(error) = self.release() {
            tracing::warn!(
                %error,
                "Could not release the session lock; it is released when kei exits"
            );
        }
    }
}

/// Build the API and download HTTP clients for a session.
///
/// Both share the same cookie jar. The API client uses a total-request timeout;
/// the download client uses connect + read timeouts without a total cap so
/// large file transfers aren't killed mid-stream.
fn build_clients(
    cookie_jar: &Arc<reqwest::cookie::Jar>,
    home_endpoint: &str,
    api_timeout: Duration,
) -> Result<(Client, Client)> {
    let mut default_headers = HeaderMap::new();
    default_headers.insert(ORIGIN, HeaderValue::from_str(home_endpoint)?);
    default_headers.insert(
        REFERER,
        HeaderValue::from_str(&format!("{home_endpoint}/"))?,
    );
    default_headers.insert(USER_AGENT, HeaderValue::from_static(DEFAULT_USER_AGENT));

    let client = Client::builder()
        .cookie_provider(cookie_jar.clone())
        .default_headers(default_headers.clone())
        .timeout(api_timeout)
        .build()?;

    let download_client = Client::builder()
        .cookie_provider(cookie_jar.clone())
        .default_headers(default_headers)
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(20)
        .pool_idle_timeout(Duration::from_secs(90))
        .build()?;

    Ok((client, download_client))
}

/// HTTP session wrapper that persists cookies and session data to disk,
/// allowing authentication to survive across process restarts.
pub struct Session {
    client: Client,
    download_client: Client,
    /// Cookie jar shared with `reqwest::Client`. Queried by
    /// `persist_jar_cookies` to save session cookies to disk, and kept alive
    /// so the client's internal weak reference remains valid.
    cookie_jar: Arc<reqwest::cookie::Jar>,
    pub(crate) session_data: HashMap<String, String>,
    cookie_dir: PathBuf,
    sanitized_username: String,
    home_endpoint: String,
    /// API client timeout (preserved for `reset_http_clients`).
    api_timeout: Duration,
    state_guard: Option<Arc<SessionStateGuard>>,
    loaded_persisted_auth: bool,
    validation_cache_usable: bool,
    principal: Option<String>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("cookie_dir", &self.cookie_dir)
            .field("sanitized_username", &self.sanitized_username)
            .field("home_endpoint", &self.home_endpoint)
            .field("session_data", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Create a new session, loading existing cookies and session data from disk.
    pub async fn new(
        cookie_dir: &Path,
        username: &str,
        home_endpoint: &str,
        timeout_secs: Option<u64>,
    ) -> Result<Self, SignInError> {
        Self::new_with_generation(cookie_dir, username, home_endpoint, timeout_secs, None).await
    }

    /// Start an explicit adoption login from empty auth state while retaining
    /// the account lock. Only new-namespace auth artifacts are discarded.
    pub(crate) async fn new_fresh(
        cookie_dir: &Path,
        username: &str,
        home_endpoint: &str,
    ) -> Result<Self, SignInError> {
        let realm = realm_for_home(home_endpoint).map_err(SignInError::other)?;
        let guard = SessionStateGuard::acquire(cookie_dir, username, realm).await?;
        guard.discard().await.map_err(SignInError::other)?;
        Self::build(
            cookie_dir.to_path_buf(),
            &crate::account::namespace(username, realm),
            home_endpoint,
            None,
            Some(guard),
            false,
        )
        .await
        .map_err(SignInError::other)
    }

    pub(crate) async fn new_after_release(
        cookie_dir: &Path,
        username: &str,
        home_endpoint: &str,
        timeout_secs: Option<u64>,
        generation: SessionGeneration,
    ) -> Result<Self, SignInError> {
        Self::new_with_generation(
            cookie_dir,
            username,
            home_endpoint,
            timeout_secs,
            Some(generation),
        )
        .await
    }

    async fn new_with_generation(
        cookie_dir: &Path,
        username: &str,
        home_endpoint: &str,
        timeout_secs: Option<u64>,
        expected_generation: Option<SessionGeneration>,
    ) -> Result<Self, SignInError> {
        let realm = realm_for_home(home_endpoint).map_err(SignInError::other)?;
        let sanitized = crate::account::namespace(username, realm);
        let cookie_dir = cookie_dir.to_path_buf();

        let state_guard = SessionStateGuard::acquire_with_generation(
            &cookie_dir,
            username,
            realm,
            expected_generation,
        )
        .await?;
        let loaded_persisted_auth = state_guard
            .has_replayable_auth()
            .await
            .map_err(SignInError::other)?;

        Self::build(
            cookie_dir,
            &sanitized,
            home_endpoint,
            timeout_secs,
            Some(state_guard),
            loaded_persisted_auth,
        )
        .await
        .map_err(SignInError::other)
    }

    /// Load authentication for a preview without acquiring a writable lock or persisting responses.
    pub(crate) async fn new_read_only(
        cookie_dir: &Path,
        username: &str,
        home_endpoint: &str,
        timeout_secs: Option<u64>,
    ) -> Result<Self, SignInError> {
        let realm = realm_for_home(home_endpoint).map_err(SignInError::other)?;
        let sanitized = crate::account::namespace(username, realm);
        let [cookies, session, _] = persisted_auth_files(cookie_dir, username, realm);
        let loaded = any_exists(vec![cookies, session])
            .await
            .map_err(SignInError::other)?;
        Self::build(
            cookie_dir.to_path_buf(),
            &sanitized,
            home_endpoint,
            timeout_secs,
            None,
            loaded,
        )
        .await
        .map_err(SignInError::other)
    }

    /// Shared constructor body: loads cookies/session from disk, builds HTTP
    /// clients, and assembles the `Session`. Only writable callers supply an account guard.
    async fn build(
        cookie_dir: PathBuf,
        sanitized: &str,
        home_endpoint: &str,
        timeout_secs: Option<u64>,
        state_guard: Option<Arc<SessionStateGuard>>,
        loaded_persisted_auth: bool,
    ) -> Result<Self> {
        let timeout = Duration::from_secs(timeout_secs.unwrap_or(30));
        let cookie_jar = Arc::new(reqwest::cookie::Jar::default());
        let mut validation_cache_usable = true;

        let cookiejar_path = cookie_dir.join(sanitized);
        if let Some(read) = read_present(&cookiejar_path, std::fs::Metadata::is_file).await {
            match read {
                Ok(contents) => match serde_json::from_str::<Vec<CookieEntry>>(&contents) {
                    Ok(entries) => {
                        let now = crate::dates::now();
                        for entry in entries {
                            if is_cookie_expired(&entry.cookie, &now) {
                                tracing::debug!(host = %crate::redact::host(&entry.url), "Pruning expired cookie");
                                continue;
                            }
                            if let Ok(url) = entry.url.parse::<url::Url>() {
                                let cookie_with_domain =
                                    if let Some(domain) = broad_cookie_domain(url.host_str()) {
                                        format!("{}; Domain={domain}", entry.cookie)
                                    } else {
                                        entry.cookie.clone()
                                    };
                                cookie_jar.add_cookie_str(&cookie_with_domain, &url);
                            }
                        }
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            if state_guard.is_some()
                                && let Err(e) = fs::set_permissions(
                                    &cookiejar_path,
                                    std::fs::Permissions::from_mode(0o600),
                                )
                                .await
                            {
                                tracing::warn!(
                                    error = %e,
                                    "Could not limit access to the saved cookie file to your user"
                                );
                            }
                        }
                        tracing::debug!(path = %cookiejar_path.display(), "Read cookies");
                    }
                    Err(e) => {
                        validation_cache_usable = false;
                        tracing::warn!(
                            path = %cookiejar_path.display(),
                            error = %e,
                            "The saved cookie file is damaged; ignoring it"
                        );
                        if state_guard.is_some() {
                            crate::fs_util::log_remove_async(&cookiejar_path).await;
                            let cache_path = cookie_dir.join(format!("{sanitized}.cache"));
                            crate::fs_util::log_remove_async(&cache_path).await;
                        }
                    }
                },
                Err(e) => {
                    tracing::warn!(
                        path = %cookiejar_path.display(),
                        error = %e,
                        "Could not read the saved cookie file; continuing without it"
                    );
                }
            }
        }

        let (client, download_client) = build_clients(&cookie_jar, home_endpoint, timeout)?;

        let session_path = cookie_dir.join(format!("{sanitized}.session"));
        let session_data = if let Some(read) = read_present(&session_path, |_| true).await {
            match read {
                Ok(contents) => match serde_json::from_str::<HashMap<String, Value>>(&contents) {
                    Ok(map) => {
                        tracing::debug!(path = %session_path.display(), "Loaded session data");
                        map.into_iter()
                            .map(|(k, v)| match v {
                                Value::String(s) => (k, s),
                                other => (k, other.to_string()),
                            })
                            .collect()
                    }
                    Err(e) => {
                        tracing::warn!(path = %session_path.display(), error = %e, "The saved session file is damaged; signing in again from scratch");
                        HashMap::new()
                    }
                },
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    tracing::warn!(
                        path = %session_path.display(),
                        error = %e,
                        "kei cannot read the saved session file; signing in again from scratch. Check the file's permissions (PUID/PGID in Docker)."
                    );
                    HashMap::new()
                }
                Err(e) => {
                    tracing::warn!(path = %session_path.display(), error = %e, "Could not read the saved session file; signing in again from scratch");
                    HashMap::new()
                }
            }
        } else {
            tracing::debug!("Session file does not exist");
            HashMap::new()
        };

        tracing::debug!(path = %session_path.display(), "Using session file");

        Ok(Self {
            client,
            download_client,
            cookie_jar,
            session_data,
            cookie_dir,
            sanitized_username: sanitized.to_owned(),
            home_endpoint: home_endpoint.to_string(),
            api_timeout: timeout,
            state_guard,
            loaded_persisted_auth,
            validation_cache_usable,
            principal: None,
        })
    }

    /// Pin the authenticated principal in memory. No raw provider ID is
    /// persisted here, and missing identity cannot replace an existing pin.
    pub(crate) fn bind_principal(
        &mut self,
        data: &super::AccountLoginResponse,
        expected: Option<&str>,
    ) -> Result<(), SignInError> {
        let realm = realm_for_home(&self.home_endpoint).map_err(SignInError::other)?;
        let observed = data
            .ds_info
            .as_ref()
            .and_then(|info| info.dsid.as_deref())
            .filter(|dsid| !dsid.trim().is_empty())
            .map(|dsid| crate::account::provider_fingerprint(realm, dsid));
        if expected.is_some_and(|pin| observed.as_deref() != Some(pin))
            || self
                .principal
                .as_ref()
                .is_some_and(|pin| observed.as_ref() != Some(pin))
        {
            return Err(AuthError::AccountIdentityChanged.into());
        }
        self.principal = observed;
        Ok(())
    }

    pub(crate) fn principal(&self) -> Option<&str> {
        self.principal.as_deref()
    }

    pub(crate) fn cookiejar_path(&self) -> PathBuf {
        self.cookie_dir.join(&self.sanitized_username)
    }

    pub fn session_path(&self) -> PathBuf {
        self.cookie_dir
            .join(format!("{}.session", self.sanitized_username))
    }

    /// Path to the validation cache file.
    fn cache_path(&self) -> PathBuf {
        self.cookie_dir
            .join(format!("{}.cache", self.sanitized_username))
    }

    /// Load cached validation data if it exists and is within the grace period.
    pub(crate) async fn load_validation_cache(
        &self,
        grace_secs: i64,
    ) -> Option<super::responses::AccountLoginResponse> {
        if !self.validation_cache_usable {
            return None;
        }
        let path = self.cache_path();
        let contents = fs::read_to_string(&path).await.ok()?;
        let cache: super::responses::ValidationCache = serde_json::from_str(&contents).ok()?;
        let now = crate::dates::now_unix_seconds();
        if now - cache.validated_at > grace_secs {
            tracing::debug!(
                age_secs = now - cache.validated_at,
                grace_secs,
                "Validation cache expired"
            );
            return None;
        }
        tracing::debug!(
            age_secs = now - cache.validated_at,
            "Using cached validation data"
        );
        Some(cache.account_data)
    }

    /// Save validation data to the cache file.
    pub(crate) async fn save_validation_cache(
        &self,
        data: &super::responses::AccountLoginResponse,
    ) {
        if self.state_guard.is_none() {
            return;
        }
        let cache = super::responses::ValidationCache {
            validated_at: crate::dates::now_unix_seconds(),
            account_data: data.clone(),
        };
        let Ok(json) = serde_json::to_string_pretty(&cache) else {
            return;
        };
        if let Err(e) = atomic_write(&self.cache_path(), json.as_bytes()).await {
            tracing::debug!(error = %e, "Failed to write validation cache");
        }
    }

    /// Replace both HTTP clients with fresh ones, dropping the old connection
    /// pools. The existing cookie jar and session data are preserved so no
    /// re-authentication is needed. Used for 421 recovery where the issue is
    /// stale HTTP/2 connection routing, not invalid auth state.
    pub(crate) fn reset_http_clients(&mut self) -> Result<()> {
        let (client, download_client) =
            build_clients(&self.cookie_jar, &self.home_endpoint, self.api_timeout)?;
        self.client = client;
        self.download_client = download_client;
        Ok(())
    }

    /// Release the exclusive file lock without dropping the Session.
    /// This allows a new Session to acquire the lock (e.g. during re-authentication).
    pub(crate) fn release_lock(&self) -> Result<()> {
        self.state_guard
            .as_ref()
            .map_or(Ok(()), |guard| guard.release())
    }

    /// Re-acquire the exclusive file lock after a prior `release_lock()`.
    ///
    /// Returns `Err(AuthError::LockContention)` if another process acquired
    /// the lock in the interim (e.g. a concurrent `get-code` or `submit-code`).
    pub(crate) fn reacquire_lock(&self) -> Result<(), SignInError> {
        self.state_guard
            .as_ref()
            .map_or(Ok(()), |guard| guard.reacquire())
    }

    /// Whether this session holds the account lock, so its saved files can be
    /// discarded. A read-only preview session cannot.
    pub(crate) fn can_discard_persisted_auth(&self) -> bool {
        self.state_guard.is_some()
    }

    pub(crate) fn loaded_persisted_auth(&self) -> bool {
        self.loaded_persisted_auth
    }

    pub(crate) fn generation(&self) -> SessionGeneration {
        self.state_guard
            .as_ref()
            .map_or(SessionGeneration(0), |guard| guard.generation())
    }

    pub(crate) async fn discard_persisted_auth(&self) -> Result<Vec<PathBuf>> {
        self.state_guard
            .as_ref()
            .context(
                "kei does not reset the saved session during --dry-run. Run without --dry-run to sign in again.",
            )?
            .discard()
            .await
    }

    pub fn client_id(&self) -> Option<&str> {
        self.session_data.get("client_id").map(String::as_str)
    }

    pub fn set_client_id(&mut self, client_id: &str) {
        self.session_data
            .insert("client_id".to_string(), client_id.to_string());
    }

    pub async fn post(
        &mut self,
        url: &str,
        body: Option<&str>,
        extra_headers: Option<HeaderMap>,
    ) -> Result<Response, RequestError> {
        let mut builder = self.client.post(url);
        if let Some(h) = extra_headers {
            builder = builder.headers(h);
        }
        if let Some(b) = body {
            builder = builder
                .header("Content-Type", "application/json")
                .body(b.to_owned());
        }

        tracing::debug!(endpoint = %crate::redact::endpoint(url), "POST");
        let response = builder.send().await.map_err(reqwest::Error::without_url)?;
        self.extract_and_save(&response)
            .await
            .map_err(RequestError::Other)?;
        Ok(response)
    }

    pub async fn put(
        &mut self,
        url: &str,
        extra_headers: Option<HeaderMap>,
    ) -> Result<Response, RequestError> {
        let mut builder = self.client.put(url);
        if let Some(h) = extra_headers {
            builder = builder.headers(h);
        }

        tracing::debug!(endpoint = %crate::redact::endpoint(url), "PUT");
        let response = builder.send().await.map_err(reqwest::Error::without_url)?;
        self.extract_and_save(&response)
            .await
            .map_err(RequestError::Other)?;
        Ok(response)
    }

    pub async fn get(
        &mut self,
        url: &str,
        extra_headers: Option<HeaderMap>,
    ) -> Result<Response, RequestError> {
        let mut builder = self.client.get(url);
        if let Some(h) = extra_headers {
            builder = builder.headers(h);
        }

        tracing::debug!(endpoint = %crate::redact::endpoint(url), "GET");
        let response = builder.send().await.map_err(reqwest::Error::without_url)?;
        self.extract_and_save(&response)
            .await
            .map_err(RequestError::Other)?;
        Ok(response)
    }

    pub fn home_endpoint(&self) -> &str {
        &self.home_endpoint
    }

    /// Return a reference to the underlying HTTP client (with cookie jar
    /// attached).
    ///
    /// `reqwest::Client` is `Arc`-backed, so callers that need a handle
    /// to move into a spawned task should `.clone()` — making the refcount
    /// bump visible at the call site instead of hiding it behind the accessor.
    pub(crate) fn http_client(&self) -> &Client {
        &self.client
    }

    /// Return a reference to the download-specific HTTP client.
    ///
    /// Unlike `http_client()`, this client has no total request timeout so
    /// large file transfers aren't killed mid-stream. It uses a 30s connect
    /// timeout and 120s read timeout for stall detection.
    ///
    /// `reqwest::Client` is `Arc`-backed, so callers that need to move a
    /// handle into a spawned task should `.clone()` — making the refcount
    /// bump visible at the call site instead of hiding it behind the accessor.
    pub(crate) fn download_client(&self) -> &Client {
        &self.download_client
    }
}

// Linux fork fixture: only async-signal-safe syscalls run in the child.
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod lock_inheritance;

#[cfg(test)]
mod tests;
