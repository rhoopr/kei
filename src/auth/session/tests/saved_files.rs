#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! The saved session files: which count as saved sign-in state, atomic writes,
//! stripping routing state and the validation cache.

use super::*;

#[test]
fn persisted_auth_files_cover_only_session_artifacts() {
    let dir = Path::new("/data");
    let files = persisted_auth_files(dir, "user@test.com", "com");
    let names: Vec<String> = files
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    let sanitized = crate::account::namespace("user@test.com", "com");
    assert_eq!(
        names,
        vec![
            sanitized.clone(),
            format!("{sanitized}.session"),
            format!("{sanitized}.cache"),
        ]
    );
}

#[tokio::test]
async fn collision_and_realm_isolation_preserve_legacy_auth_and_force_fresh_adoption() {
    let directory = tempfile::tempdir().unwrap();
    let a = "first.last@example.invalid";
    let b = "firstlast@example.invalid";
    let legacy = directory
        .path()
        .join(format!("{}.session", sanitize_username(a)));
    std::fs::write(&legacy, br#"{"session_token":"legacy-synthetic"}"#).unwrap();
    let mut session = Session::new(directory.path(), a, "https://www.icloud.com", None)
        .await
        .unwrap();
    assert!(!session.loaded_persisted_auth());
    session
        .session_data
        .insert("session_token".into(), "new-synthetic".into());
    std::fs::write(
        session.session_path(),
        serde_json::to_vec(&session.session_data).unwrap(),
    )
    .unwrap();
    let path_a = session.session_path();
    // Colliding old slug and same login in another realm hold distinct locks.
    let other = Session::new(directory.path(), b, "https://www.icloud.com", None)
        .await
        .unwrap();
    let china = Session::new(directory.path(), a, "https://www.icloud.com.cn", None)
        .await
        .unwrap();
    assert_ne!(path_a, other.session_path());
    assert_ne!(path_a, china.session_path());
    assert!(!other.loaded_persisted_auth());
    assert!(!china.loaded_persisted_auth());
    drop(session);
    let fresh = Session::new_fresh(directory.path(), a, "https://www.icloud.com")
        .await
        .unwrap();
    assert!(!fresh.loaded_persisted_auth());
    assert!(!fresh.session_data.contains_key("session_token"));
    assert!(!path_a.exists());
    assert_eq!(
        std::fs::read(legacy).unwrap(),
        br#"{"session_token":"legacy-synthetic"}"#
    );
}

#[tokio::test]
async fn validation_cache_alone_is_not_replayable_auth_state() {
    let dir = tempfile::tempdir().unwrap();
    let files = persisted_auth_files(dir.path(), "user@test.com", "com");
    std::fs::write(&files[2], b"cache").unwrap();

    let guard = SessionStateGuard::acquire(dir.path(), "user@test.com", "com")
        .await
        .unwrap();
    assert!(!guard.has_replayable_auth().await.unwrap());
}

#[tokio::test]
async fn discard_persisted_auth_removes_only_session_artifacts() {
    let dir = tempfile::tempdir().unwrap();
    let username = "user@test.com";
    let files = persisted_auth_files(dir.path(), username, "com");
    for path in &files {
        std::fs::write(path, b"auth").unwrap();
    }
    let credential = dir
        .path()
        .join(format!("{}.credential", sanitize_username(username)));
    let db = dir
        .path()
        .join(format!("{}.db", sanitize_username(username)));
    std::fs::write(&credential, b"credential").unwrap();
    std::fs::write(&db, b"database").unwrap();

    let guard = SessionStateGuard::acquire(dir.path(), username, "com")
        .await
        .unwrap();
    let removed = guard.discard().await.unwrap();

    assert_eq!(removed, files);
    assert!(files.iter().all(|path| !path.exists()));
    assert!(credential.exists());
    assert!(db.exists());
}

#[tokio::test]
async fn test_corrupt_session_file_recovers() {
    let (_td, dir) = test_dir("corrupt_session");
    let sanitized = crate::account::namespace("user@test.com", "com");
    let session_path = dir.join(format!("{sanitized}.session"));

    std::fs::write(&session_path, "not valid json {{{{").unwrap();

    let session = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .expect("Should recover from corrupt session file");

    assert!(session.session_data.is_empty());
}

#[tokio::test]
async fn missing_auth_files_start_fresh_without_replayable_auth() {
    let (_td, dir) = test_dir("missing_auth_files");
    let session = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();
    assert!(!session.loaded_persisted_auth());
    assert!(session.session_data.is_empty());
    assert!(!session.cookiejar_path().exists());
    drop(session);

    let preview = Session::new_read_only(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();
    assert!(!preview.loaded_persisted_auth());
    assert!(preview.session_data.is_empty());
}

#[tokio::test]
async fn present_session_file_loads_and_counts_as_replayable_auth() {
    let (_td, dir) = test_dir("present_session");
    let files = persisted_auth_files(&dir, "user@test.com", "com");
    std::fs::write(&files[1], r#"{"session_token":"token","count":3}"#).unwrap();

    let session = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();
    assert!(session.loaded_persisted_auth());
    assert_eq!(
        session
            .session_data
            .get("session_token")
            .map(String::as_str),
        Some("token")
    );
    assert_eq!(
        session.session_data.get("count").map(String::as_str),
        Some("3")
    );
    drop(session);

    let preview = Session::new_read_only(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();
    assert!(preview.loaded_persisted_auth());
    assert_eq!(
        preview
            .session_data
            .get("session_token")
            .map(String::as_str),
        Some("token")
    );
}

#[tokio::test]
async fn session_path_directory_starts_fresh() {
    let (_td, dir) = test_dir("session_dir");
    let files = persisted_auth_files(&dir, "user@test.com", "com");
    std::fs::create_dir(&files[1]).unwrap();

    let session = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .expect("an unreadable session path starts a fresh session");
    assert!(session.session_data.is_empty());
    assert!(files[1].is_dir(), "the directory is left in place");
}

#[tokio::test]
async fn test_atomic_write_no_partial_file_on_success() {
    let (_td, dir) = test_dir("atomic_write");
    let path = dir.join("test_file");

    atomic_write(&path, b"hello world").await.unwrap();

    assert!(path.exists());
    assert!(!dir.join("test_file.tmp").exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello world");
}

#[tokio::test]
async fn test_atomic_write_preserves_existing_on_overwrite() {
    let (_td, dir) = test_dir("atomic_overwrite");
    let path = dir.join("data");

    std::fs::write(&path, "original").unwrap();
    atomic_write(&path, b"updated").await.unwrap();

    assert_eq!(std::fs::read_to_string(&path).unwrap(), "updated");
    assert!(!dir.join("data.tmp").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn test_atomic_write_sets_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let (_td, dir) = test_dir("atomic_perms");
    let path = dir.join("secret");

    atomic_write(&path, b"sensitive data").await.unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "File should be owner-only, got {:o}", mode);
}

#[tokio::test]
async fn strip_session_preserves_trust_token_and_client_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.session");
    let data = serde_json::json!({
        "session_token": "tok_abc",
        "session_id": "sid_123",
        "scnt": "scnt_val",
        "trust_token": "trust_xyz",
        "client_id": "auth-1234",
        "account_country": "USA"
    });
    std::fs::write(&path, data.to_string()).unwrap();

    strip_session_routing_state_file(&path).await;

    let contents = std::fs::read_to_string(&path).unwrap();
    let map: HashMap<String, String> = serde_json::from_str(&contents).unwrap();
    assert_eq!(map.len(), 2);
    assert_eq!(map["trust_token"], "trust_xyz");
    assert_eq!(map["client_id"], "auth-1234");
    assert!(!map.contains_key("session_token"));
    assert!(!map.contains_key("session_id"));
    assert!(!map.contains_key("scnt"));
}

#[tokio::test]
async fn strip_session_corrupt_file_gets_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("corrupt.session");
    std::fs::write(&path, "not valid json {{{").unwrap();

    strip_session_routing_state_file(&path).await;

    assert!(!path.exists());
}

#[tokio::test]
async fn strip_session_missing_file_is_noop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nonexistent.session");

    strip_session_routing_state_file(&path).await;

    assert!(!path.exists());
}

#[tokio::test]
#[cfg(unix)]
async fn strip_session_permission_denied_keeps_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("locked.session");
    let data = serde_json::json!({ "session_token": "tok_abc", "trust_token": "trust_xyz" });
    std::fs::write(&path, data.to_string()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

    strip_session_routing_state_file(&path).await;

    // restore so tempdir cleanup doesn't fail
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(path.exists());
    let contents = std::fs::read_to_string(&path).unwrap();
    assert_eq!(contents, data.to_string());
}

#[tokio::test]
async fn strip_session_no_trust_token_leaves_empty_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("no_trust.session");
    let data = serde_json::json!({
        "session_token": "tok_abc",
        "session_id": "sid_123",
        "scnt": "scnt_val"
    });
    std::fs::write(&path, data.to_string()).unwrap();

    strip_session_routing_state_file(&path).await;

    let contents = std::fs::read_to_string(&path).unwrap();
    let map: HashMap<String, String> = serde_json::from_str(&contents).unwrap();
    assert!(map.is_empty());
}

#[tokio::test]
async fn validation_cache_round_trip() {
    let (_td, dir) = test_dir("cache_rt");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    let data = responses::AccountLoginResponse {
        ds_info: None,
        webservices: Some(responses::Webservices {
            ckdatabasews: Some(responses::WebserviceEndpoint {
                url: "https://p60-ckdatabasews.icloud.com".into(),
            }),
        }),
        hsa_challenge_required: false,
        hsa_trusted_browser: true,
        domain_to_use: None,
        has_error: false,
        service_errors: vec![],
        i_cdp_enabled: false,
    };

    session.save_validation_cache(&data).await;
    assert!(session.cache_path().exists());

    let loaded = session.load_validation_cache(600).await;
    assert!(loaded.is_some());
    let loaded = loaded.unwrap();
    let ws = loaded.webservices.unwrap();
    assert_eq!(
        ws.ckdatabasews.unwrap().url,
        "https://p60-ckdatabasews.icloud.com"
    );
    assert!(loaded.hsa_trusted_browser);
    assert!(!loaded.i_cdp_enabled);
}

#[tokio::test]
async fn validation_cache_expired() {
    let (_td, dir) = test_dir("cache_exp");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    // Write a cache with an old timestamp
    let cache = responses::ValidationCache {
        validated_at: crate::dates::now_unix_seconds() - 3600,
        account_data: responses::AccountLoginResponse {
            ds_info: None,
            webservices: None,
            hsa_challenge_required: false,
            hsa_trusted_browser: false,
            domain_to_use: None,
            has_error: false,
            service_errors: vec![],
            i_cdp_enabled: false,
        },
    };
    let json = serde_json::to_string_pretty(&cache).unwrap();
    std::fs::write(session.cache_path(), json).unwrap();

    let loaded = session.load_validation_cache(600).await;
    assert!(loaded.is_none(), "Expired cache should return None");
}

#[tokio::test]
async fn validation_cache_missing_file() {
    let (_td, dir) = test_dir("cache_miss");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    let loaded = session.load_validation_cache(600).await;
    assert!(loaded.is_none());
}

#[tokio::test]
async fn validation_cache_corrupt_file() {
    let (_td, dir) = test_dir("cache_corrupt");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    std::fs::write(session.cache_path(), "not valid json {{{").unwrap();

    let loaded = session.load_validation_cache(600).await;
    assert!(loaded.is_none());
}

#[tokio::test]
async fn validation_cache_no_time_limit_returns_stale_data() {
    // When 421 fallback uses i64::MAX, even very old cached data should load
    let (_td, dir) = test_dir("cache_no_limit");
    let session = Session::new(&dir, "user@test.com", "https://www.icloud.com", None)
        .await
        .unwrap();

    // Write a cache with a very old timestamp (1 week ago)
    let cache = responses::ValidationCache {
        validated_at: crate::dates::now_unix_seconds() - 604_800,
        account_data: responses::AccountLoginResponse {
            ds_info: None,
            webservices: Some(responses::Webservices {
                ckdatabasews: Some(responses::WebserviceEndpoint {
                    url: "https://p60-ckdatabasews.icloud.com".to_string(),
                }),
            }),
            hsa_challenge_required: false,
            hsa_trusted_browser: true,
            domain_to_use: None,
            has_error: false,
            service_errors: vec![],
            i_cdp_enabled: false,
        },
    };
    let json = serde_json::to_string_pretty(&cache).unwrap();
    std::fs::write(session.cache_path(), json).unwrap();

    // With normal grace (600s), should be expired
    let loaded = session.load_validation_cache(600).await;
    assert!(loaded.is_none(), "Should be expired with 600s grace");

    // With i64::MAX grace (421 fallback), should load
    let loaded = session.load_validation_cache(i64::MAX).await;
    assert!(
        loaded.is_some(),
        "Should load with i64::MAX grace (421 fallback)"
    );
    let loaded = loaded.unwrap();
    assert!(loaded.hsa_trusted_browser);
    let ws = loaded.webservices.unwrap();
    assert_eq!(
        ws.ckdatabasews.unwrap().url,
        "https://p60-ckdatabasews.icloud.com"
    );
}

#[tokio::test]
async fn strip_session_invalidates_cache() {
    let dir = tempfile::tempdir().unwrap();
    let session_path = dir.path().join("test.session");
    let cache_path = dir.path().join("test.cache");

    let data = serde_json::json!({
        "session_token": "tok_abc",
        "trust_token": "trust_xyz",
        "client_id": "auth-1234"
    });
    std::fs::write(&session_path, data.to_string()).unwrap();
    std::fs::write(&cache_path, r#"{"validated_at":1,"account_data":{}}"#).unwrap();
    assert!(cache_path.exists());

    strip_session_routing_state_file(&session_path).await;

    assert!(
        !cache_path.exists(),
        "Cache should be deleted on session strip"
    );
}
