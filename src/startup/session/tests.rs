#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

use crate::auth;
use crate::startup::session::should_wait_for_2fa;
use crate::startup::session::{
    AuthErrorClass, classify_auth_error, clear_validation_cache_for_reauth,
    reacquire_session_lock_after_idle, should_retry_session_init, take_pending_auth,
};

mod errors;
mod mid_cycle;
mod recovery;
mod watch_lock;

async fn make_shared_session_for_run_cycle() -> (tempfile::TempDir, auth::SharedSession) {
    let dir = tempfile::tempdir().expect("session tempdir");
    let session =
        auth::session::Session::new(dir.path(), "test@example.com", "https://example.com", None)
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
