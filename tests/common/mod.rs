// Shared test utilities -- not all functions are used by every test file.
#![allow(dead_code)]

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub mod live_selection;

/// Set when any test detects an Apple 503 rate-limit response.
static RATE_LIMITED: AtomicBool = AtomicBool::new(false);

const RATE_LIMIT_MARKER: &str = "503 Service Temporarily Unavailable";
const AUTH_FAILURE_MARKER: &str = "Invalid email/password combination";
const CLOUDKIT_STALE_SESSION_MARKER: &str = "HTTP 401 for https://";

/// Cached auth credentials for reactive session refresh mid-run.
static AUTH_CREDS: OnceLock<(String, String, PathBuf)> = OnceLock::new();

thread_local! {
    /// Keep every live test state directory alive for the lifetime of its test
    /// thread. A test may call `require_preauth` more than once; retaining all
    /// directories prevents a later call from deleting an earlier auth source.
    static ISOLATED_DATA_DIRS: RefCell<Vec<tempfile::TempDir>> = const { RefCell::new(Vec::new()) };
}

fn copy_auth_material(username: &str, source: &Path, destination: &Path) {
    for name in auth_file_names(username, ACCOUNT_REALM) {
        let source_path = source.join(&name);
        if source_path.is_file() {
            std::fs::copy(&source_path, destination.join(&name)).unwrap_or_else(|error| {
                panic!(
                    "copy live-test auth material {}: {error}",
                    source_path.display()
                )
            });
        }
    }
}

fn isolated_data_dir(username: &str, shared_cookie_dir: &Path) -> PathBuf {
    ISOLATED_DATA_DIRS.with(|dirs| {
        let dir = tempfile::Builder::new()
            .prefix("kei-live-state-")
            .tempdir()
            .expect("create isolated live-test data dir");
        copy_auth_material(username, shared_cookie_dir, dir.path());
        let path = dir.path().to_path_buf();
        dirs.borrow_mut().push(dir);
        path
    })
}

fn refresh_isolated_auth_material(username: &str, shared_cookie_dir: &Path) {
    ISOLATED_DATA_DIRS.with(|dirs| {
        for dir in dirs.borrow().iter() {
            copy_auth_material(username, shared_cookie_dir, dir.path());
        }
    });
}

const ACCOUNT_REALM: &str = "com";

fn fingerprint_input(kind: &str, values: &[&str]) -> Vec<u8> {
    let mut bytes = kind.as_bytes().to_vec();
    for value in values {
        bytes.extend_from_slice(value.len().to_string().as_bytes());
        bytes.push(b':');
        bytes.extend_from_slice(value.as_bytes());
    }
    bytes
}

pub fn fingerprint(kind: &str, values: &[&str]) -> String {
    use sha2::{Digest, Sha256};

    let mut hash = Sha256::new();
    hash.update(fingerprint_input(kind, values));
    format!("{:x}", hash.finalize())
}

pub fn account_namespace(username: &str, realm: &str) -> String {
    format!(
        "account-v1-{}",
        fingerprint("configured-account-v1", &[realm, username])
    )
}

fn auth_file_names(username: &str, realm: &str) -> [String; 3] {
    let namespace = account_namespace(username, realm);
    [
        namespace.clone(),
        format!("{namespace}.session"),
        format!("{namespace}.cache"),
    ]
}

fn write_auth_files(source: &Path, names: &[String; 3], prefix: &str) {
    for (index, name) in names.iter().enumerate() {
        std::fs::write(source.join(name.as_str()), format!("{prefix}-{index}"))
            .expect("write auth source");
    }
}

fn destination_file_names(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = walkdir(directory)
        .into_iter()
        .map(|path| {
            path.file_name()
                .expect("auth file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn repeated_isolated_data_dirs_remain_available() {
    let source = tempfile::tempdir().expect("create auth source");
    let names = auth_file_names("user@example.com", ACCOUNT_REALM);
    for name in &names {
        std::fs::write(source.path().join(name.as_str()), b"session").expect("write auth source");
    }

    let first = isolated_data_dir("user@example.com", source.path());
    let second = isolated_data_dir("user@example.com", source.path());

    assert_ne!(first, second);
    for name in &names {
        assert_eq!(
            std::fs::read(first.join(name.as_str())).expect("read first auth copy"),
            b"session"
        );
        assert_eq!(
            std::fs::read(second.join(name.as_str())).expect("read second auth copy"),
            b"session"
        );
    }
}

#[test]
fn copies_exactly_three_namespaced_auth_files() {
    let source = tempfile::tempdir().expect("create auth source");
    let destination = tempfile::tempdir().expect("create auth destination");
    let username = "user@example.com";
    let names = auth_file_names(username, ACCOUNT_REALM);
    write_auth_files(source.path(), &names, "auth");

    copy_auth_material(username, source.path(), destination.path());

    let mut expected = names.to_vec();
    expected.sort();
    assert_eq!(destination_file_names(destination.path()), expected);
    for (index, name) in names.iter().enumerate() {
        assert_eq!(
            std::fs::read(destination.path().join(name.as_str())).expect("read copied auth file"),
            format!("auth-{index}").into_bytes()
        );
    }
}

#[test]
fn copies_no_legacy_database_wal_shm_or_lock_files() {
    let source = tempfile::tempdir().expect("create auth source");
    let destination = tempfile::tempdir().expect("create auth destination");
    let username = "user@example.com";
    let names = auth_file_names(username, ACCOUNT_REALM);
    write_auth_files(source.path(), &names, "auth");

    let sanitized: String = username
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let legacy_names = [
        sanitized.clone(),
        format!("{sanitized}.session"),
        format!("{sanitized}.cache"),
    ];
    for name in &legacy_names {
        std::fs::write(source.path().join(name.as_str()), b"legacy")
            .expect("write legacy auth source");
    }
    let namespace = account_namespace(username, ACCOUNT_REALM);
    let excluded_names = [
        "state.db".to_string(),
        "state.db-wal".to_string(),
        "state.db-shm".to_string(),
        "state.lock".to_string(),
        format!("{namespace}.db"),
        format!("{namespace}.db-wal"),
        format!("{namespace}.db-shm"),
        format!("{namespace}.lock"),
        "unrelated.txt".to_string(),
    ];
    for name in &excluded_names {
        std::fs::write(source.path().join(name.as_str()), b"excluded")
            .expect("write excluded auth source");
    }

    copy_auth_material(username, source.path(), destination.path());

    let mut expected = names.to_vec();
    expected.sort();
    assert_eq!(destination_file_names(destination.path()), expected);
    for name in legacy_names.iter().chain(excluded_names.iter()) {
        assert!(
            !destination.path().join(name.as_str()).exists(),
            "unexpected copied file {name}"
        );
        assert!(
            source.path().join(name.as_str()).is_file(),
            "source file was removed: {name}"
        );
    }
}

#[test]
fn collision_usernames_get_distinct_namespaces() {
    let source = tempfile::tempdir().expect("create auth source");
    let first_username = "user@example.com";
    let second_username = "userexamplecom";
    let first_names = auth_file_names(first_username, ACCOUNT_REALM);
    let second_names = auth_file_names(second_username, ACCOUNT_REALM);
    assert_ne!(first_names, second_names);
    write_auth_files(source.path(), &first_names, "first");
    write_auth_files(source.path(), &second_names, "second");
    let sanitized: String = first_username
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let legacy_session = format!("{sanitized}.session");
    std::fs::write(source.path().join(&legacy_session), b"legacy")
        .expect("write legacy collision source");

    let first = isolated_data_dir(first_username, source.path());
    let second = isolated_data_dir(second_username, source.path());

    for (index, name) in first_names.iter().enumerate() {
        assert_eq!(
            std::fs::read(first.join(name.as_str())).expect("read first user auth"),
            format!("first-{index}").into_bytes()
        );
        assert!(!second.join(name.as_str()).exists());
    }
    for (index, name) in second_names.iter().enumerate() {
        assert_eq!(
            std::fs::read(second.join(name.as_str())).expect("read second user auth"),
            format!("second-{index}").into_bytes()
        );
        assert!(!first.join(name.as_str()).exists());
    }
    assert!(!first.join(legacy_session.as_str()).exists());
    assert!(!second.join(legacy_session.as_str()).exists());
}

#[test]
fn refresh_updates_all_isolated_dirs_for_same_account() {
    let source = tempfile::tempdir().expect("create auth source");
    let username = "user@example.com";
    let names = auth_file_names(username, ACCOUNT_REALM);
    write_auth_files(source.path(), &names, "initial");

    let first = isolated_data_dir(username, source.path());
    let second = isolated_data_dir(username, source.path());
    std::fs::write(first.join("sentinel"), b"keep").expect("write first sentinel");
    std::fs::write(second.join("sentinel"), b"keep").expect("write second sentinel");

    write_auth_files(source.path(), &names, "refreshed");
    refresh_isolated_auth_material(username, source.path());

    for directory in [&first, &second] {
        assert!(directory.is_dir(), "isolated data dir was removed");
        assert_eq!(
            std::fs::read(directory.join("sentinel")).expect("read sentinel"),
            b"keep"
        );
        for (index, name) in names.iter().enumerate() {
            assert_eq!(
                std::fs::read(directory.join(name.as_str())).expect("read refreshed auth"),
                format!("refreshed-{index}").into_bytes()
            );
        }
    }
}

#[test]
fn account_namespace_preserves_com_and_cn_realms() {
    let username = "first.last@example.invalid";
    let com = account_namespace(username, "com");
    let cn = account_namespace(username, "cn");
    assert_eq!(com, account_namespace(username, "com"));
    assert_eq!(cn, account_namespace(username, "cn"));
    assert_ne!(com, cn);
    assert!(com.starts_with("account-v1-"));
    assert!(cn.starts_with("account-v1-"));
    assert_eq!(com.len(), 75);
    assert_eq!(cn.len(), 75);
}

#[test]
fn account_namespace_matches_fixed_derivation_vector() {
    assert_eq!(
        fingerprint_input("configured-account-v1", &["com", "u"]),
        b"configured-account-v13:com1:u".to_vec()
    );
    assert_eq!(
        fingerprint("abc", &[]),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        account_namespace("u", "com"),
        "account-v1-94c1c6a7a5c5d32c5fa832d47ec730268f75a8a3089682138e4e649198875dc4"
    );
}

/// Load `.env` exactly once across all test functions.
fn init_env() {
    static INIT: OnceLock<()> = OnceLock::new();
    INIT.get_or_init(|| {
        let _ = dotenvy::from_filename(".env");
        install_rate_limit_hook();
    });
}

/// Install a panic hook that aborts the test suite on Apple 503 responses.
///
/// When `assert_cmd` assertions fail, the panic message includes the full
/// stderr output. If that output contains a 503 response, continuing is
/// pointless — every subsequent test will also 503 due to session
/// invalidation. We abort immediately to save time and rate-limit budget.
fn install_rate_limit_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<String>()
            .map(|s| s.as_str())
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("");

        if msg.contains(RATE_LIMIT_MARKER) {
            RATE_LIMITED.store(true, Ordering::SeqCst);
            eprintln!("\n*** ABORTING: Apple 503 rate limit detected ***");
            eprintln!("*** Wait 10-15 minutes before retrying.      ***\n");
            std::process::exit(1);
        }

        default(info);
    }));
}

/// Sleep between auth tests to reduce Apple API rate-limit risk.
///
/// With session reuse (accountLogin fallback), most invocations avoid SRP,
/// but spacing API calls is still polite. Default: 2 seconds. Override with
/// `TEST_THROTTLE_SECS` env var (0 to disable).
///
/// NOTE: this is the **one** intentional `thread::sleep` in the suite —
/// the test-review framework's "use `tokio::time::pause/advance` instead
/// of `thread::sleep`" rule applies to in-test synchronization (waiting
/// for a tokio task to make progress). Here the sleep is a wall-clock
/// rate-limit guard against Apple's auth endpoints, which see real
/// elapsed time and wouldn't be fooled by a paused tokio clock. Do not
/// migrate to `tokio::time::sleep` without a concrete plan to keep the
/// inter-test spacing visible to Apple.
fn throttle() {
    static FIRST: AtomicBool = AtomicBool::new(true);
    if FIRST.swap(false, Ordering::SeqCst) {
        return; // no delay before the very first test
    }
    let secs: u64 = std::env::var("TEST_THROTTLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    if secs > 0 {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }
}

/// Build an `assert_cmd::Command` for the kei binary.
///
/// Loads `.env` from the repo root (if present) so that `ICLOUD_USERNAME`
/// and `ICLOUD_PASSWORD` are available to the child process.
pub fn cmd() -> assert_cmd::Command {
    init_env();
    assert_cmd::cargo_bin_cmd!("kei")
}

/// Return credentials from the environment, panicking if not set.
///
/// All callers are `#[ignore]` tests — if someone explicitly opts in via
/// `--ignored` without configuring credentials, a loud failure is correct.
fn require_creds() -> (String, String) {
    init_env();
    let username = std::env::var("ICLOUD_USERNAME")
        .expect("ICLOUD_USERNAME must be set (see tests/README.md)");
    let password = std::env::var("ICLOUD_PASSWORD")
        .expect("ICLOUD_PASSWORD must be set (see tests/README.md)");
    assert!(!username.is_empty(), "ICLOUD_USERNAME must not be empty");
    assert!(!password.is_empty(), "ICLOUD_PASSWORD must not be empty");
    (username, password)
}

/// Path to the shared pre-authenticated cookie directory.
///
/// Reads `ICLOUD_TEST_COOKIE_DIR` from the environment, falling back to
/// `{repo_root}/.test-cookies/`.
#[allow(dead_code)]
pub fn cookie_dir() -> PathBuf {
    init_env();
    let dir = if let Ok(dir) = std::env::var("ICLOUD_TEST_COOKIE_DIR") {
        // Expand ~ since not all shells do it for env vars (e.g. fish)
        if let Some(rest) = dir.strip_prefix("~/") {
            dirs::home_dir()
                .expect("could not determine home directory")
                .join(rest)
        } else {
            PathBuf::from(dir)
        }
    } else {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        manifest.join(".test-cookies")
    };
    std::fs::create_dir_all(&dir).expect("create cookie dir");
    dir
}

/// Run `kei login` once to make sure the session cookies are fresh.
///
/// If the pre-existing session has expired, this re-authenticates and
/// refreshes the cookies. If authentication genuinely fails (wrong
/// password, rate-limited), aborts the suite early rather than failing
/// tests one by one.
fn ensure_session(username: &str, password: &str, cookie_dir: &Path) {
    static ENSURED: OnceLock<()> = OnceLock::new();
    ENSURED.get_or_init(|| {
        // Skip SRP if session file is fresh AND the cookie file contains
        // the WEBAUTH-TOKEN cookie (set only after 2FA trust is established).
        // Without this check, a session that lost trust (e.g., after a 421
        // storm) would be considered "fresh" but fail with 2FA required.
        let namespace = account_namespace(username, ACCOUNT_REALM);
        let session_file = cookie_dir.join(format!("{namespace}.session"));
        let cookie_file = cookie_dir.join(&namespace);
        let session_fresh = std::fs::metadata(&session_file)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(48 * 3600));
        let has_trust_cookie = std::fs::read_to_string(&cookie_file)
            .ok()
            .is_some_and(|c| c.contains("X-APPLE-WEBAUTH-TOKEN"));
        if session_fresh && has_trust_cookie {
            eprintln!("Session file is fresh and trusted, skipping SRP validation.");
            return;
        }
        if session_fresh && !has_trust_cookie {
            eprintln!("Session file is fresh but missing trust cookie, re-validating...");
        }

        eprintln!("Validating authentication session (login)...");
        let output = assert_cmd::cargo_bin_cmd!("kei")
            .env("ICLOUD_USERNAME", username)
            .env("KEI_DATA_DIR", cookie_dir)
            .args(["login", "--password-file", &password_file(password)])
            .timeout(std::time::Duration::from_secs(90))
            .output()
            .expect("failed to run login session validation");

        if output.status.success() {
            // Verify the login actually established trust (not just SRP success
            // without 2FA completion).
            let has_token = std::fs::read_to_string(&cookie_file)
                .ok()
                .is_some_and(|c| c.contains("X-APPLE-WEBAUTH-TOKEN"));
            if has_token {
                eprintln!("Session OK.");
                return;
            }
            eprintln!(
                "Login succeeded but session is not trusted (missing X-APPLE-WEBAUTH-TOKEN).\n\
                 Complete 2FA first: ICLOUD_USERNAME={username} KEI_DATA_DIR={} kei login get-code\n\
                 Or set ICLOUD_TEST_COOKIE_DIR to a directory with a trusted session.",
                cookie_dir.display()
            );
            std::process::exit(1);
        }

        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains(RATE_LIMIT_MARKER) {
            RATE_LIMITED.store(true, Ordering::SeqCst);
            eprintln!("\n*** ABORTING: Apple 503 rate limit during session validation ***");
            std::process::exit(1);
        }

        if stderr.contains("2FA") || stderr.contains("two-factor") || stderr.contains("Two-factor") {
            eprintln!(
                "\n*** ABORTING: 2FA required but not available in test mode ***\n\
                 Complete 2FA first: ICLOUD_USERNAME={username} KEI_DATA_DIR={} kei login get-code\n\
                 Or set ICLOUD_TEST_COOKIE_DIR to a directory with a trusted session.",
                cookie_dir.display()
            );
            std::process::exit(1);
        }

        panic!("Session validation (login) failed — credentials may be invalid.\nstderr: {stderr}");
    });
}

/// Refresh the authentication session by running `kei login`.
///
/// Called reactively when a test command fails with an authentication error
/// mid-run (stale session). Panics if the refresh itself fails.
fn refresh_auth() {
    let (username, password, cookie_dir) = AUTH_CREDS
        .get()
        .expect("refresh_auth called before require_preauth");

    eprintln!("Running login to refresh session...");
    let output = assert_cmd::cargo_bin_cmd!("kei")
        .env("ICLOUD_USERNAME", username)
        .env("KEI_DATA_DIR", cookie_dir)
        .args(["login", "--password-file", &password_file(password)])
        .timeout(std::time::Duration::from_secs(90))
        .output()
        .expect("failed to run login");

    if output.status.success() {
        refresh_isolated_auth_material(username, cookie_dir);
        eprintln!("Session refreshed OK.");
        return;
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains(RATE_LIMIT_MARKER) {
        RATE_LIMITED.store(true, Ordering::SeqCst);
        eprintln!("\n*** ABORTING: Apple 503 rate limit during auth refresh ***");
        std::process::exit(1);
    }

    panic!("Auth refresh (login) failed — aborting.\nstderr: {stderr}");
}

/// Run a test body with automatic auth retry on stale-session errors.
///
/// If the test panics with an "Invalid email/password combination" error,
/// refreshes the session via `kei login` and retries once. If the retry
/// also hits the same auth error, aborts the entire test suite.
///
/// Does **not** retry on 503 rate limits or other errors.
#[allow(dead_code)]
pub fn with_auth_retry(f: impl Fn()) {
    use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

    match catch_unwind(AssertUnwindSafe(&f)) {
        Ok(()) => {}
        Err(payload) => {
            let msg = payload
                .downcast_ref::<String>()
                .map(|s| s.as_str())
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("");

            if !is_retryable_auth_failure(msg) {
                resume_unwind(payload);
            }

            eprintln!("Auth failure detected in test, refreshing session...");
            refresh_auth();
            eprintln!("Retrying test after auth refresh...");

            match catch_unwind(AssertUnwindSafe(&f)) {
                Ok(()) => {}
                Err(retry_payload) => {
                    let retry_msg = retry_payload
                        .downcast_ref::<String>()
                        .map(|s| s.as_str())
                        .or_else(|| retry_payload.downcast_ref::<&str>().copied())
                        .unwrap_or("");

                    if is_retryable_auth_failure(retry_msg) {
                        eprintln!(
                            "\n*** ABORTING: Auth failure persists after session refresh ***"
                        );
                        std::process::exit(1);
                    }

                    resume_unwind(retry_payload);
                }
            }
        }
    }
}

/// Return true for stale-auth failures where a refreshed session plus a
/// whole-command retry is expected to recover.
#[allow(dead_code)]
pub(crate) fn is_retryable_auth_failure(msg: &str) -> bool {
    msg.contains(AUTH_FAILURE_MARKER) || msg.contains(CLOUDKIT_STALE_SESSION_MARKER)
}

/// Require a pre-authenticated session. Returns `(username, password, cookie_dir)`.
///
/// All tests share one pre-authenticated session source, then copy its auth
/// material into an isolated data directory so SQLite state does not leak
/// between tests. **Auth-requiring tests must run single-threaded:**
///
/// ```sh
/// cargo test --test sync -- --ignored --test-threads=1
/// ```
///
/// On the first call, runs `kei login` to validate (and refresh if needed)
/// the session cookies. This prevents stale-session failures mid-run.
///
/// Panics if credentials are not configured or session validation fails.
#[allow(dead_code)]
pub fn require_preauth() -> (String, String, PathBuf) {
    let (username, password, dir) = require_preauth_fresh();
    live_selection::copy_listed_state(&username, &dir);
    (username, password, dir)
}

/// Like [`require_preauth`], but the data directory holds no sync state, so
/// the first sync lists the whole library. Use it only for behavior that
/// depends on fresh state; that listing takes about six minutes on a
/// 40k-record account.
#[allow(dead_code)]
pub fn require_preauth_fresh() -> (String, String, PathBuf) {
    live_selection::require_fixed_date();
    if RATE_LIMITED.load(Ordering::SeqCst) {
        eprintln!("\n*** ABORTING: Apple 503 rate limit detected in earlier test ***");
        std::process::exit(1);
    }
    throttle();
    let (username, password) = require_creds();
    let dir = cookie_dir();
    AUTH_CREDS.get_or_init(|| (username.clone(), password.clone(), dir.clone()));
    ensure_session(&username, &password, &dir);
    live_selection::ensure_selection(&username, &password, &dir);
    let isolated_dir = isolated_data_dir(&username, &dir);
    (username, password, isolated_dir)
}

/// Another data directory with the session from `data_dir` and its own copy
/// of the listed state, for a second command that must not see the first
/// one's records.
#[allow(dead_code)]
pub fn listed_data_dir(username: &str, data_dir: &Path) -> PathBuf {
    let dir = isolated_data_dir(username, data_dir);
    live_selection::copy_listed_state(username, &dir);
    dir
}

/// Copy the listed state into `data_dir`, which holds no state yet.
#[allow(dead_code)]
pub fn seed_listed_state(username: &str, data_dir: &Path) {
    live_selection::copy_listed_state(username, data_dir);
}

/// File name of the account's sync state in a data directory.
#[allow(dead_code)]
pub fn state_file_name(username: &str) -> String {
    format!("{}.sync.db", account_namespace(username, ACCOUNT_REALM))
}

/// The sync state database in `data_dir`, if a command created one. A dry
/// run's scratch copy is not it.
#[allow(dead_code)]
pub fn state_db(data_dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(data_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".sync.db"))
        })
}

/// Saved copies the state in `data_dir` records: done and still selected.
#[allow(dead_code)]
pub fn saved_copies(data_dir: &Path) -> Vec<PathBuf> {
    let Some(db) = state_db(data_dir) else {
        return Vec::new();
    };
    let conn = rusqlite::Connection::open(db).expect("open sync state");
    let mut query = conn
        .prepare("SELECT path FROM files WHERE state = 'done' AND wanted = 1 ORDER BY path")
        .expect("query saved copies");
    query
        .query_map([], |row| row.get::<_, String>(0))
        .expect("read saved copies")
        .map(|path| PathBuf::from(path.expect("saved copy path")))
        .collect()
}

/// Sum `field` over the `Library synced` lines a sync logs, one per
/// library, such as `downloaded` or `pages`. `None` when no such line has
/// the field.
#[allow(dead_code)]
pub fn synced(stderr: &str, field: &str) -> Option<u64> {
    let prefix = format!("{field}=");
    let mut total = None;
    for line in strip_ansi(stderr)
        .lines()
        .filter(|line| line.contains("Library synced"))
    {
        if let Some(value) = line
            .split_whitespace()
            .find_map(|token| token.strip_prefix(prefix.as_str())?.parse::<u64>().ok())
        {
            *total.get_or_insert(0) += value;
        }
    }
    total
}

#[test]
fn synced_sums_a_field_over_library_lines() {
    // kei colors field names even when stderr is a pipe.
    let stderr = "INFO kei::sync_core::runner: Library synced zone=PrimarySync pages=3 \
                  \x1b[3mdownloaded\x1b[0m\x1b[2m=\x1b[0m2\n\
                  INFO kei::sync_core::drain: Saved copies downloaded=9\n\
                  INFO kei::sync_core::runner: Library synced zone=SharedSync-1 pages=1 downloaded=1\n";
    assert_eq!(synced(stderr, "downloaded"), Some(3));
    assert_eq!(synced(stderr, "pages"), Some(4));
    assert_eq!(synced(stderr, "adopted"), None);
    assert_eq!(synced("", "downloaded"), None);
}

/// Strip ANSI escape sequences from a string (for log assertions).
///
/// kei's `tracing_subscriber::fmt()` writer emits ANSI color codes even
/// when stderr is a pipe (not a TTY), which splits log fields like
/// `stage="scan_started"` with escape bytes around `=` and `"`. Stripping
/// before predicate evaluation is what makes `wait_for_stderr_line`'s
/// callers' substring checks robust.
#[allow(dead_code)]
pub fn strip_ansi(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut in_escape = false;
    for c in s.chars() {
        if c == '\x1b' {
            in_escape = true;
        } else if in_escape {
            if c.is_ascii_alphabetic() {
                in_escape = false;
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// Stream a child's piped stderr on a worker thread until `predicate(line)`
/// returns true or the deadline elapses. Returns `Some(())` on a hit,
/// `None` on timeout / EOF.
///
/// `predicate` is invoked on the ANSI-stripped form of each line, so callers
/// can write plain substring checks against the rendered field text without
/// worrying about color codes from kei's `tracing_subscriber::fmt()` writer.
///
/// Uses a worker thread + mpsc channel so the wall-clock deadline is honored
/// even if the child stops emitting lines mid-stream (a bare `BufReader::lines()`
/// loop on the test thread would block forever in that case).
///
/// `child.stderr` must have been spawned with `Stdio::piped()`. This call
/// `take()`s it, so callers wanting both this sync point and full-output
/// capture must split the stream themselves.
#[allow(dead_code)]
pub fn wait_for_stderr_line(
    child: &mut std::process::Child,
    predicate: impl Fn(&str) -> bool + Send + 'static,
    deadline: std::time::Duration,
) -> Option<()> {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    let stderr = child.stderr.take()?;
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        let mut buffered = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match buffered.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    if tx.send(line.clone()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let end = Instant::now() + deadline;
    while Instant::now() < end {
        let remaining = end.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                if predicate(&strip_ansi(&line)) {
                    return Some(());
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout | mpsc::RecvTimeoutError::Disconnected) => {
                return None;
            }
        }
    }
    None
}

/// Recursively collect all regular files under `dir`, sorted for deterministic ordering.
#[allow(dead_code)]
pub fn walkdir(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walkdir(&path));
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// A private file holding `password`, for `--password-file`. A password
/// passed as an argument appears in the command line `assert_cmd` prints
/// whenever a command fails; the file's path is safe to print.
#[allow(dead_code)]
pub fn password_file(password: &str) -> String {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static FILES: OnceLock<Mutex<(tempfile::TempDir, HashMap<String, String>)>> = OnceLock::new();
    let files = FILES.get_or_init(|| {
        Mutex::new((
            tempfile::tempdir().expect("password file directory"),
            HashMap::new(),
        ))
    });
    let mut guard = files
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (dir, paths) = &mut *guard;
    if let Some(path) = paths.get(password) {
        return path.clone();
    }
    let path = dir.path().join(format!("password-{}", paths.len()));
    std::fs::write(&path, password).expect("write password file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("restrict password file");
    }
    let path = path.to_string_lossy().into_owned();
    paths.insert(password.to_owned(), path.clone());
    path
}

/// Quote a string for the simple TOML snippets live tests write at runtime.
#[allow(dead_code)]
pub fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// Write a per-test TOML config next to the test data directory.
/// `body` contains settings below the current rendition-policy version marker.
///
/// Live tests run single-threaded, so a stable filename per process keeps the
/// command lines short without racing another test in the same target.
#[allow(dead_code)]
pub fn write_toml_config(dir: &Path, name: &str, body: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create config dir");
    let path = dir.join(format!(".kei-{name}-{}.toml", std::process::id()));
    write_versioned_config(&path, body).expect("write test TOML config");
    path
}

/// Write a current-policy config fixture. Migration-refusal fixtures write raw
/// bytes directly so this helper cannot hide an absent version marker.
#[allow(
    dead_code,
    reason = "shared integration helper compiled by independent test targets"
)]
pub fn write_versioned_config(path: &Path, body: impl AsRef<str>) -> std::io::Result<()> {
    std::fs::write(path, format!("config_version = 2\n{}", body.as_ref()))
}
