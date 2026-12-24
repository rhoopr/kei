#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! Watch mode: the session lock and the signed-in account between cycles.

use super::*;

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
    let owner = crate::account::AccountOwner::authenticated(username, "com", &data).unwrap();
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
        let result = super::super::reacquire_session(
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
    super::super::reacquire_session(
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
    drop(super::super::take_scoped_pending_auth(&mut initial, Some(&expected)).unwrap());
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
        let error =
            super::super::take_scoped_pending_auth(&mut pending, Some(&expected)).unwrap_err();
        assert!(
            error
                .downcast_ref::<auth::error::AuthError>()
                .is_some_and(auth::error::AuthError::is_account_identity_changed)
        );
        assert!(pending.is_none());
    }
}

/// A command that took the lock while kei waited, such as `kei reset
/// state`, and lets it go within the retries does not stop watch mode.
#[tokio::test(start_paused = true)]
async fn watch_reacquire_waits_for_a_command_that_lets_the_lock_go() {
    let (dir, shared_session) = make_shared_session_for_run_cycle().await;
    shared_session.read().await.release_lock().unwrap();
    let holder =
        auth::session::Session::new(dir.path(), "test@example.com", "https://example.com", None)
            .await
            .expect("second session should acquire released lock");
    let released = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        drop(holder);
    });

    reacquire_session_lock_after_idle(&shared_session)
        .await
        .expect("watch mode takes the lock back once the command lets it go");
    released.await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn watch_reacquire_lock_failure_stops_before_next_cycle() {
    let (dir, shared_session) = make_shared_session_for_run_cycle().await;
    shared_session.read().await.release_lock().unwrap();
    let _holder =
        auth::session::Session::new(dir.path(), "test@example.com", "https://example.com", None)
            .await
            .expect("second session should acquire released lock");

    let result = reacquire_session_lock_after_idle(&shared_session).await;

    assert!(
        result.is_err(),
        "watch mode must not start another sync cycle after lock contention"
    );
    let err = result.expect_err("lock contention should stop watch mode");
    assert!(
        err.auth_error()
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

    let result =
        auth::session::Session::new(dir.path(), "test@example.com", "https://example.com", None)
            .await;
    match result {
        Ok(_) => panic!("reacquired watch lock should block a second session"),
        Err(err) => assert!(
            err.auth_error()
                .is_some_and(auth::error::AuthError::is_lock_contention),
            "watch mode should hold the session lock after reacquire: {err:#}"
        ),
    }
}

/// A photo library with nothing in it.
struct EmptyLibrary;

#[async_trait::async_trait]
impl crate::icloud::photos::PhotosSession for EmptyLibrary {
    async fn post(
        &self,
        _url: &str,
        _body: String,
        _headers: &[(&str, &str)],
    ) -> Result<serde_json::Value, crate::icloud::photos::session::PhotosRequestError> {
        Ok(serde_json::json!({"zones": [{
            "zoneID": {"zoneName": "PrimarySync"},
            "syncToken": "listed",
            "moreComing": false,
            "records": [],
        }]}))
    }

    fn clone_box(&self) -> Box<dyn crate::icloud::photos::PhotosSession> {
        Box::new(Self)
    }
}

/// A stop request ends a watch-mode sync while it waits for its next cycle,
/// however long the interval is.
#[tokio::test]
async fn watch_sleep_exits_promptly_on_shutdown() {
    use crate::icloud::photos::PhotoLibrary;
    use std::time::Duration;

    let (directory, session) = make_shared_session_for_run_cycle().await;
    let data = synthetic_cloudkit_auth_account("https://example.com", "synthetic-principal-a");
    let mut config = make_run_cycle_config();
    let owner = crate::account::AccountOwner::authenticated(&config.auth.username, "com", &data)
        .expect("account owner");
    config.auth.cookie_directory = directory.path().to_path_buf();
    config.download.directory = directory.path().join("photos");
    std::fs::create_dir(&config.download.directory).unwrap();
    config.runtime.dry_run = false;
    config.watch.interval = Some(3600);
    let report = directory.path().join("report.json");
    config.report.json = Some(report.clone());
    let password: crate::password::PasswordProvider =
        std::sync::Arc::new(|| panic!("a waiting sync reads no password"));
    let notifier = crate::notifications::Notifier::new(None);
    let shutdown = tokio_util::sync::CancellationToken::new();

    let run = Box::pin(crate::sync_core::runner::run(
        crate::sync_core::runner::Run {
            config: &config,
            libraries: vec![PhotoLibrary::new_stub(Box::new(EmptyLibrary))],
            session,
            owner: &owner,
            retry: crate::retry::RetryConfig::default(),
            shutdown: &shutdown,
            notifier: &notifier,
            metrics: None,
            password: &password,
            input_mode: crate::InputMode::NoInput,
            systemd: crate::systemd::SystemdNotifier::new(false),
            service_mode: false,
        },
    ));
    let stop_after_the_first_cycle = async {
        while !report.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        shutdown.cancel();
    };
    let (ran, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(run, stop_after_the_first_cycle)
    })
    .await
    .expect("the sync stops without waiting for the interval");
    ran.expect("the watch stops cleanly");

    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    assert_eq!(report["status"], "success", "{report}");
}
