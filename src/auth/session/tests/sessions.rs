#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Opening sessions and naming their files.

use super::*;

#[tokio::test]
async fn read_only_session_keeps_response_updates_in_memory() {
    let server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .respond_with(
            wiremock::ResponseTemplate::new(200)
                .insert_header("x-apple-session-token", "preview-token"),
        )
        .mount(&server)
        .await;
    let temp = tempfile::tempdir().unwrap();
    let absent = temp.path().join("absent");
    let mut session =
        Session::new_read_only(&absent, "preview@example.invalid", &server.uri(), None)
            .await
            .unwrap();
    session.get(&server.uri(), None).await.unwrap();
    assert_eq!(
        session
            .session_data
            .get("session_token")
            .map(String::as_str),
        Some("preview-token")
    );
    let account: responses::AccountLoginResponse =
        serde_json::from_value(serde_json::json!({"dsInfo":{"dsid":"preview"}})).unwrap();
    session.save_validation_cache(&account).await;
    assert!(!absent.exists());
    assert!(session.discard_persisted_auth().await.is_err());

    let files = persisted_auth_files(temp.path(), "preview@example.invalid", "com");
    std::fs::write(&files[0], b"invalid cookies").unwrap();
    std::fs::write(&files[2], b"retained cache").unwrap();
    let before: Vec<_> = files
        .iter()
        .filter(|path| path.exists())
        .map(|path| {
            (
                path.clone(),
                std::fs::read(path).unwrap(),
                std::fs::metadata(path).unwrap().modified().unwrap(),
            )
        })
        .collect();
    let session =
        Session::new_read_only(temp.path(), "preview@example.invalid", &server.uri(), None)
            .await
            .unwrap();
    assert!(session.load_validation_cache(i64::MAX).await.is_none());
    session.save_validation_cache(&account).await;
    for (path, bytes, modified) in before {
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
    }
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn failed_reset_still_invalidates_a_released_session() {
    let (_td, dir) = test_dir("failed_reset_while_released");
    let username = "user@test.com";
    let files = persisted_auth_files(&dir, username, "com");
    std::fs::create_dir(&files[0]).unwrap();
    std::fs::write(&files[1], b"stale").unwrap();
    let session = Session::new(&dir, username, "https://example.com", None)
        .await
        .unwrap();
    session.release_lock().unwrap();

    let reset = SessionStateGuard::acquire(&dir, username, "com")
        .await
        .unwrap();
    reset
        .discard()
        .await
        .expect_err("directory cannot be removed as an auth file");
    assert!(
        !files[1].exists(),
        "later auth files must still be removed after an earlier failure"
    );
    drop(reset);

    let err = session
        .reacquire_lock()
        .expect_err("failed reset must still invalidate released sessions");
    assert!(matches!(
        err.downcast_ref::<crate::auth::error::AuthError>(),
        Some(crate::auth::error::AuthError::SessionReset)
    ));
}

#[test]
fn test_sanitize_username() {
    assert_eq!(sanitize_username("user@example.com"), "userexamplecom");
    assert_eq!(sanitize_username("hello_world"), "hello_world");
    assert_eq!(sanitize_username("a.b-c@d"), "abcd");
}

#[test]
fn test_sanitize_username_unicode() {
    assert_eq!(sanitize_username("用户@example.com"), "用户examplecom");
}

#[test]
fn test_sanitize_username_empty() {
    assert_eq!(sanitize_username(""), "");
}

#[test]
fn test_sanitize_username_long_truncated() {
    let long_name = "a".repeat(500);
    let sanitized = sanitize_username(&long_name);
    assert!(
        sanitized.len() <= MAX_SANITIZED_USERNAME_LEN,
        "sanitized length {} exceeds max {}",
        sanitized.len(),
        MAX_SANITIZED_USERNAME_LEN
    );
}

#[test]
fn test_sanitize_username_long_is_deterministic() {
    let long_name = "a".repeat(500);
    assert_eq!(sanitize_username(&long_name), sanitize_username(&long_name));
}

#[test]
fn test_sanitize_username_different_long_names_differ() {
    let name1 = "a".repeat(500);
    let name2 = "b".repeat(500);
    assert_ne!(sanitize_username(&name1), sanitize_username(&name2));
}

#[test]
fn test_sanitize_username_at_boundary_not_truncated() {
    let name = "a".repeat(MAX_SANITIZED_USERNAME_LEN);
    assert_eq!(sanitize_username(&name), name);
}

#[test]
fn test_sanitize_username_all_special() {
    assert_eq!(sanitize_username("@.+-!"), "");
}
