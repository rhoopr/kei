#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.
//! The session lock: one process per account, its generation, and release across a reset.

use super::*;

#[tokio::test]
async fn test_lock_file_prevents_concurrent_sessions() {
    let (_td, dir) = test_dir("lock_concurrent");
    let _s1 = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .expect("First session should succeed");

    let result = Session::new(&dir, "user@test.com", "https://example.com", None).await;
    match result {
        Ok(_) => panic!("Second session should have failed"),
        Err(e) => assert!(
            e.downcast_ref::<crate::auth::error::AuthError>()
                .is_some_and(crate::auth::error::AuthError::is_lock_contention),
            "Expected LockContention, got: {e}",
        ),
    }
}

#[tokio::test]
async fn test_lock_file_different_users_allowed() {
    let (_td, dir) = test_dir("lock_different_users");
    let _s1 = Session::new(&dir, "alice@test.com", "https://example.com", None)
        .await
        .unwrap();
    let _s2 = Session::new(&dir, "bob@test.com", "https://example.com", None)
        .await
        .expect("Different users should not conflict");
}

#[tokio::test]
async fn test_lock_released_on_drop() {
    let (_td, dir) = test_dir("lock_release");
    {
        let _s = Session::new(&dir, "user@test.com", "https://example.com", None)
            .await
            .unwrap();
    } // _s dropped here, lock released
    let _s2 = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .expect("Lock should be released after drop");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn inherited_session_lock_drop_releases_while_child_lives() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::new(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
        None,
    )
    .await
    .unwrap();
    let mut child = lock_inheritance::Holder::fork(&session);
    assert!(
        !child.probe(),
        "independent child open must contend while owned"
    );
    drop(session);
    assert!(
        child.probe(),
        "drop must unlock despite the inherited descriptor"
    );
    let _next = Session::new(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
        None,
    )
    .await
    .unwrap();
    assert!(
        !child.probe(),
        "a fresh production session must exclude the child"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn inherited_session_lock_release_reacquire_and_released_drop() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::new(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
        None,
    )
    .await
    .unwrap();
    let mut child = lock_inheritance::Holder::fork(&session);
    session.release_lock().unwrap();
    session.release_lock().unwrap();
    assert!(child.probe());
    session.reacquire_lock().unwrap();
    assert!(!child.probe());
    session.release_lock().unwrap();
    child.lock_in_child();
    drop(session);
    assert!(
        !child.probe(),
        "released guard drop must not unlock the child's later lock"
    );
    drop(child);
    let _next = Session::new(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
        None,
    )
    .await
    .unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn inherited_session_lock_reset_preserves_generation_invalidation() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::new(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
        None,
    )
    .await
    .unwrap();
    let generation = session.generation();
    session.release_lock().unwrap();
    let reset = Session::new_fresh(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
    )
    .await
    .unwrap();
    let mut child = lock_inheritance::Holder::fork(&reset);
    assert!(!child.probe());
    drop(reset);
    assert!(child.probe());
    let error = session.reacquire_lock().unwrap_err();
    assert!(matches!(
        error.downcast_ref::<auth::error::AuthError>(),
        Some(auth::error::AuthError::SessionReset)
    ));
    let error = Session::new_after_release(
        directory.path(),
        "synthetic@example.invalid",
        "https://www.icloud.com",
        None,
        generation,
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<auth::error::AuthError>(),
        Some(auth::error::AuthError::SessionReset)
    ));
    assert!(
        child.probe(),
        "generation rejection must leave the lock available"
    );
}

#[test]
fn canceled_session_generation_write_retains_lock_until_completion() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    let directory = tempfile::tempdir().unwrap();
    let lock_path = directory.path().join(format!(
        "{}.lock",
        crate::account::namespace("synthetic@example.invalid", "com")
    ));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let guard =
            SessionStateGuard::acquire(directory.path(), "synthetic@example.invalid", "com")
                .await
                .unwrap();
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx.await.unwrap();
        // Queue the production writer behind the synchronized blocker,
        // then cancel its caller before it can write the generation.
        let mut discard = Box::pin(guard.discard());
        poll_fn(|cx| {
            assert!(discard.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drop(discard);
        drop(guard);
        let contender = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        assert!(
            !contender.try_lock_exclusive().unwrap(),
            "cancellation must retain exclusion for the queued writer"
        );
        release_tx.send(()).unwrap();
        blocker.await.unwrap();
    });
    // Runtime shutdown waits for the noncancelable blocking writer.
    drop(runtime);
    let contender = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    assert!(contender.try_lock_exclusive().unwrap());
    assert_eq!(read_lock_generation(&contender).unwrap(), 1);
    FileExt::unlock(&contender).unwrap();
}

#[tokio::test]
async fn test_release_and_reacquire_lock() {
    let (_td, dir) = test_dir("lock_reacquire");
    let s1 = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();

    // Release the lock — another session should now succeed
    s1.release_lock().unwrap();
    let s2 = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .expect("Should acquire lock after release");
    drop(s2);

    // Re-acquire the lock on the original session
    s1.reacquire_lock()
        .expect("Should re-acquire after other session dropped");

    // Now a new session should be blocked again
    let result = Session::new(&dir, "user@test.com", "https://example.com", None).await;
    match result {
        Ok(_) => panic!("Lock should be held after reacquire"),
        Err(e) => assert!(
            e.downcast_ref::<crate::auth::error::AuthError>()
                .is_some_and(crate::auth::error::AuthError::is_lock_contention),
            "Expected LockContention, got: {e}",
        ),
    }
}

#[tokio::test]
async fn session_reset_invalidates_a_released_session() {
    let (_td, dir) = test_dir("reset_while_released");
    let username = "user@test.com";
    let files = persisted_auth_files(&dir, username, "com");
    for path in &files {
        std::fs::write(path, b"stale").unwrap();
    }
    let session = Session::new(&dir, username, "https://example.com", None)
        .await
        .unwrap();
    session.release_lock().unwrap();

    let reset = SessionStateGuard::acquire(&dir, username, "com")
        .await
        .unwrap();
    reset.discard().await.unwrap();
    drop(reset);

    let err = session
        .reacquire_lock()
        .expect_err("released session must observe the reset");
    assert!(matches!(
        err.downcast_ref::<crate::auth::error::AuthError>(),
        Some(crate::auth::error::AuthError::SessionReset)
    ));
    let _replacement = Session::new(&dir, username, "https://example.com", None)
        .await
        .expect("reset generation should allow a fresh session");
}

#[tokio::test]
async fn session_reset_invalidates_a_replacement_session() {
    let (_td, dir) = test_dir("reset_during_replacement");
    let username = "user@test.com";
    let session = Session::new(&dir, username, "https://example.com", None)
        .await
        .unwrap();
    let generation = session.generation();
    session.release_lock().unwrap();
    drop(session);

    let reset = SessionStateGuard::acquire(&dir, username, "com")
        .await
        .unwrap();
    reset.discard().await.unwrap();
    drop(reset);

    let err = Session::new_after_release(&dir, username, "https://example.com", None, generation)
        .await
        .expect_err("replacement must not adopt a reset generation");
    assert!(matches!(
        err.downcast_ref::<crate::auth::error::AuthError>(),
        Some(crate::auth::error::AuthError::SessionReset)
    ));
}

#[tokio::test]
async fn generation_overflow_preserves_auth_files() {
    let (_td, dir) = test_dir("generation_overflow");
    let username = "user@test.com";
    let files = persisted_auth_files(&dir, username, "com");
    std::fs::write(&files[0], b"cookie").unwrap();
    let lock_path = dir.join(format!(
        "{}.lock",
        crate::account::namespace(username, "com")
    ));
    std::fs::write(&lock_path, u64::MAX.to_string()).unwrap();
    let guard = SessionStateGuard::acquire(&dir, username, "com")
        .await
        .unwrap();

    guard.discard().await.expect_err("generation must not wrap");

    assert!(files[0].exists());
}

#[tokio::test]
async fn session_reacquire_lock_contention_error_is_actionable() {
    let (_td, dir) = test_dir("lock_reacquire_contention");
    let s1 = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();
    s1.release_lock().unwrap();

    // Another session holds the lock
    let _s2 = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();

    // Reacquire should fail because s2 holds the lock
    let result = s1.reacquire_lock();
    let err = result.expect_err("Should fail to reacquire while held");
    assert!(
        err.downcast_ref::<crate::auth::error::AuthError>()
            .is_some_and(crate::auth::error::AuthError::is_lock_contention),
        "Expected LockContention, got: {err:#}",
    );
    assert!(
        err.to_string().contains("Another kei command"),
        "Lock contention error should tell the user another process has the lock: {err:#}"
    );
}

#[tokio::test]
async fn discard_persisted_auth_refuses_lock_contention() {
    let dir = tempfile::tempdir().unwrap();
    let username = "user@test.com";
    let session = Session::new(dir.path(), username, "https://example.com", None)
        .await
        .unwrap();
    let files = persisted_auth_files(dir.path(), username, "com");
    std::fs::write(&files[0], b"cookie").unwrap();

    let err = SessionStateGuard::acquire(dir.path(), username, "com")
        .await
        .unwrap_err();

    assert!(
        err.downcast_ref::<crate::auth::error::AuthError>()
            .is_some_and(crate::auth::error::AuthError::is_lock_contention)
    );
    assert!(files[0].exists());
    drop(session);
}
