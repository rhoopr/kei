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
            e.auth_error()
                .is_some_and(crate::auth::error::AuthError::is_lock_contention),
            "Expected LockContention, got: {e}",
        ),
    }
}

/// `kei status` checks the lock without creating its file or keeping it.
#[tokio::test]
async fn checking_the_lock_leaves_it_as_it_was() {
    let (_td, dir) = test_dir("lock_check");
    let held = || session_lock_held(&dir, "user@test.com", "com");
    assert!(!held().await.unwrap());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);

    let session = Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .unwrap();
    assert!(held().await.unwrap());
    drop(session);
    assert!(!held().await.unwrap());
    Session::new(&dir, "user@test.com", "https://example.com", None)
        .await
        .expect("the check let the lock go");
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
            e.auth_error()
                .is_some_and(crate::auth::error::AuthError::is_lock_contention),
            "Expected LockContention, got: {e}",
        ),
    }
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
        err.auth_error(),
        Some(crate::auth::error::AuthError::SessionReset)
    ));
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
        err.auth_error()
            .is_some_and(crate::auth::error::AuthError::is_lock_contention),
        "Expected LockContention, got: {err:#}",
    );
    assert!(
        err.to_string().contains("Another kei command"),
        "Lock contention error should tell the user another process has the lock: {err:#}"
    );
}

/// A child process kei is starting, such as the notification script, holds a
/// copy of the lock file's handle until it runs its program. Dropping the
/// session lets the lock go without waiting for that (#1484).
#[cfg(unix)]
#[tokio::test]
async fn dropping_a_session_releases_the_lock_while_a_starting_child_holds_its_file() {
    let (_td, dir) = test_dir("lock_drop_with_copy");
    let guard = SessionStateGuard::acquire(&dir, "user@test.com", "com")
        .await
        .unwrap();
    let child_copy = guard.lock_file.try_clone().unwrap();
    drop(guard);
    assert!(
        !session_lock_held(&dir, "user@test.com", "com")
            .await
            .unwrap()
    );
    drop(child_copy);
}
