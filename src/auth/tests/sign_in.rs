#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Session file names, password prompts and the domain check before sign-in.

use super::*;

#[tokio::test]
async fn adoption_auth_calls_password_provider_instead_of_reusing_a_valid_cache() {
    let directory = tempfile::tempdir().unwrap();
    let username = "adoption@example.invalid";
    let session = session_file_path(directory.path(), username, "com");
    let cache = validation_cache_file_path(directory.path(), username, "com");
    std::fs::write(
        &session,
        br#"{"session_token":"synthetic-valid-cache-token"}"#,
    )
    .unwrap();
    std::fs::write(&cache, serde_json::to_vec(&serde_json::json!({"validated_at":crate::dates::now_unix_seconds(),"account_data":{"dsInfo":{"dsid":"synthetic-cached-provider"}}})).unwrap()).unwrap();
    let legacy = directory.path().join("adoptionexampleinvalid.session");
    std::fs::write(&legacy, b"synthetic legacy auth preserved").unwrap();
    let called = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&called);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        observed.store(true, Ordering::SeqCst);
        None
    });
    let error = authenticate_fresh_for_adoption(
        directory.path(),
        username,
        &provider,
        "com",
        None,
        crate::InputMode::NoInput,
    )
    .await
    .unwrap_err();
    assert!(called.load(Ordering::SeqCst));
    assert!(error.to_string().contains("No password was available"));
    assert!(!session.exists());
    assert!(!cache.exists());
    assert_eq!(
        std::fs::read(legacy).unwrap(),
        b"synthetic legacy auth preserved"
    );
}

#[tokio::test]
async fn authenticate_rejects_unsupported_domain_before_password_lookup() {
    let cookies = tempfile::tempdir().expect("tempdir");
    let called = Arc::new(AtomicBool::new(false));
    let called_for_provider = Arc::clone(&called);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        called_for_provider.store(true, Ordering::SeqCst);
        Some(SecretString::from("should-not-be-read"))
    });

    let err = authenticate_in_input_mode(
        cookies.path(),
        "user@example.com",
        &provider,
        "unsupported",
        None,
        None,
        None,
        crate::InputMode::NoInput,
    )
    .await
    .expect_err("unsupported domain should fail before session auth");

    assert!(
        err.to_string().contains("Unsupported iCloud domain"),
        "unexpected error: {err:#}"
    );
    assert!(
        !called.load(Ordering::SeqCst),
        "password provider must not run when endpoint resolution fails"
    );
}

#[test]
fn ask_password_once_reuses_the_first_answer() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let provider: crate::password::PasswordProvider = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        Some(SecretString::from("pw"))
    });
    let once = ask_password_once(&provider);
    assert_eq!(once().unwrap().expose_secret(), "pw");
    assert_eq!(once().unwrap().expose_secret(), "pw");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let none_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&none_calls);
    let empty: crate::password::PasswordProvider = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        None
    });
    let once = ask_password_once(&empty);
    assert!(once().is_none());
    assert!(once().is_none());
    assert_eq!(
        none_calls.load(Ordering::SeqCst),
        2,
        "no answer is not remembered"
    );
}
