//! A full data folder. When the volume holding kei's data folder runs out of
//! space, SQLite refuses the next state write with its own text, which does
//! not say which folder is full or what to do. This module recognizes that
//! failure and replaces it with one plain message.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::ErrorCode;

use super::error::StateError;

/// kei stopped because its data folder has no space left. The state database
/// is left as it was before the failed write.
#[derive(Debug, thiserror::Error)]
#[error(
    "kei's data folder {} is full, so kei could not use its saved progress. Free some space there. Saved progress is kept, and the next sync continues from it.",
    folder.display()
)]
pub(crate) struct DataFolderFull {
    pub(crate) folder: PathBuf,
}

/// `Ok` with [`DataFolderFull`] when `folder`, the folder holding the state
/// database, being full explains `error`; otherwise `Err(error)`, unchanged.
/// SQLite's own text is then logged at DEBUG.
///
/// SQLite reports a write that hit a full volume as `SQLITE_FULL`. Growing
/// its other files on a full volume, or a write past the user's quota, fails
/// with an `SQLITE_IOERR` code instead, such as `SQLITE_IOERR_SHMSIZE` (4874),
/// which reads like failing hardware. For those, a small write in `folder`
/// must also fail for lack of space; it runs on the blocking pool.
pub(crate) async fn check(
    error: anyhow::Error,
    folder: Option<&Path>,
) -> Result<DataFolderFull, anyhow::Error> {
    let (Some(code), Some(folder)) = (classify_state_full_error(&error), folder) else {
        return Err(error);
    };
    let folder = folder.to_path_buf();
    let full = code == ErrorCode::DiskFull || {
        let probed = folder.clone();
        crate::fs_util::run_blocking(move || out_of_space(&probed))
            .await
            .unwrap_or(false)
    };
    if !full {
        return Err(error);
    }
    tracing::debug!(
        error = %format!("{error:#}"),
        folder = %folder.display(),
        "A state database write failed because the data folder is full"
    );
    Ok(DataFolderFull { folder })
}

/// The SQLite failure in `error`'s causes that a full volume can cause:
/// `SQLITE_FULL` or any `SQLITE_IOERR`. `None` when an error with its own
/// recovery steps is among the causes, because those steps matter more.
fn classify_state_full_error(error: &anyhow::Error) -> Option<ErrorCode> {
    let mut found = None;
    for cause in error.chain() {
        if matches!(
            cause.downcast_ref::<StateError>(),
            Some(StateError::AccountRollbackRecoveryRequired(_))
        ) {
            return None;
        }
        if let Some(rusqlite::Error::SqliteFailure(failure, _)) =
            cause.downcast_ref::<rusqlite::Error>()
            && matches!(
                failure.code,
                ErrorCode::DiskFull | ErrorCode::SystemIoFailure
            )
        {
            found.get_or_insert(failure.code);
        }
    }
    found
}

/// Whether a small write in `folder` fails because its volume, or the user's
/// quota on it, has no space left (ENOSPC or EDQUOT). The probe file is new
/// and removed afterwards; no existing file is touched. Its name ends in
/// `.kei-tmp`, like kei's other temporary files.
fn out_of_space(folder: &Path) -> bool {
    use crate::fs_util::is_storage_full;

    /// More than one block on any filesystem, and twice the 32 KiB SQLite
    /// adds to its shared-memory file at a time.
    const PROBE_BYTES: usize = 64 * 1024;
    let path = crate::fs_util::unique_temp_name(folder, ".kei-space-probe-", ".kei-tmp");
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) => return is_storage_full(&error),
    };
    // Delayed allocation can report a full volume only at the flush.
    let written = file
        .write_all(&[0; PROBE_BYTES])
        .and_then(|()| file.sync_all());
    drop(file);
    crate::fs_util::log_remove(&path);
    written.is_err_and(|error| is_storage_full(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sqlite_error(extended_code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(extended_code), None)
    }

    /// A real `SQLITE_FULL`, from a database capped at its current size.
    fn database_full() -> anyhow::Error {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE t (v BLOB); PRAGMA max_page_count = 2;")
            .unwrap();
        let error = conn
            .execute("INSERT INTO t VALUES (zeroblob(100000))", [])
            .unwrap_err();
        anyhow::Error::from(error).context("Could not record the saved copy")
    }

    #[tokio::test]
    async fn sqlite_full_names_the_data_folder_and_says_what_to_do() {
        let folder = tempfile::tempdir().unwrap();
        let full = check(database_full(), Some(folder.path())).await.unwrap();

        assert_eq!(full.folder, folder.path());
        assert_eq!(
            full.to_string(),
            format!(
                "kei's data folder {} is full, so kei could not use its saved progress. Free some space there. Saved progress is kept, and the next sync continues from it.",
                folder.path().display()
            )
        );
    }

    /// The probe needs a full volume, so the storage-fault test covers the
    /// other side. A folder with space keeps SQLite's own error, and the
    /// probe leaves nothing behind.
    #[tokio::test]
    async fn io_error_with_space_left_keeps_the_original_error() {
        let folder = tempfile::tempdir().unwrap();
        // SQLITE_IOERR_SHMSIZE
        let error = anyhow::Error::from(sqlite_error(4874)).context("Could not open");
        assert_eq!(
            classify_state_full_error(&error),
            Some(ErrorCode::SystemIoFailure)
        );

        let error = check(error, Some(folder.path())).await.unwrap_err();

        assert!(error.downcast_ref::<rusqlite::Error>().is_some());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    /// A missing folder, or none known, as for a state database in memory,
    /// keeps the original error.
    #[tokio::test]
    async fn an_unknown_or_missing_folder_keeps_the_original_error() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing");
        let io_error = anyhow::Error::from(sqlite_error(4874));
        assert!(check(io_error, Some(&missing)).await.is_err());
        assert!(check(database_full(), None).await.is_err());
    }

    #[tokio::test]
    async fn other_errors_are_not_examined() {
        let folder = tempfile::tempdir().unwrap();
        for error in [
            anyhow::Error::from(sqlite_error(5)),  // SQLITE_BUSY
            anyhow::Error::from(sqlite_error(11)), // SQLITE_CORRUPT
            anyhow::anyhow!("database or disk is full"),
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull)),
        ] {
            assert_eq!(classify_state_full_error(&error), None, "{error:#}");
            assert!(check(error, Some(folder.path())).await.is_err());
        }
    }

    /// A state file with an unfinished write keeps its own steps, which say
    /// to keep the SQLite files together.
    #[tokio::test]
    async fn rollback_recovery_keeps_its_own_message() {
        let folder = tempfile::tempdir().unwrap();
        let error = anyhow::Error::from(StateError::AccountRollbackRecoveryRequired(sqlite_error(
            13,
        )));
        assert_eq!(classify_state_full_error(&error), None);

        let error = check(error, Some(folder.path())).await.unwrap_err();

        assert!(matches!(
            error.downcast_ref::<StateError>(),
            Some(StateError::AccountRollbackRecoveryRequired(_))
        ));
    }
}
