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
    "kei's data folder {} is full, so kei could not save its progress. Free some space there, then run kei again. Saved progress is kept.",
    folder.display()
)]
pub(crate) struct DataFolderFull {
    pub(crate) folder: PathBuf,
}

/// A state database failure that a full volume can cause.
///
/// SQLite reports a write that hit a full volume as `SQLITE_FULL`. Growing
/// its other files on a full volume, or a write past the user's quota, fails
/// with an `SQLITE_IOERR` code instead, such as `SQLITE_IOERR_SHMSIZE` (4874),
/// which reads like failing hardware.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Suspect(ErrorCode);

impl Suspect {
    /// The failure among `error`'s causes, if any. Reads only `error`, so
    /// callers can skip the folder lookup and probe for every other error.
    pub(crate) fn find(error: &anyhow::Error) -> Option<Self> {
        classify_state_full_error(error).map(Self)
    }

    /// Whether `folder` being full explains the failure. `SQLITE_FULL` says
    /// so itself; for an `SQLITE_IOERR`, a small write in `folder` must also
    /// fail for lack of space.
    ///
    /// Blocking: call through the blocking pool from async code.
    pub(crate) fn confirm(self, folder: &Path) -> bool {
        self.0 == ErrorCode::DiskFull || out_of_space(folder)
    }
}

/// [`DataFolderFull`] for `folder`, in place of SQLite's `error`, which is
/// logged at DEBUG.
pub(crate) fn replace(error: &anyhow::Error, folder: PathBuf) -> anyhow::Error {
    log_sqlite_text(error, &folder);
    DataFolderFull { folder }.into()
}

/// An error as a log line or report shows it.
#[derive(Debug)]
pub(crate) struct Described {
    pub(crate) text: String,
    /// The data folder, when its being full explains the error.
    pub(crate) full: Option<PathBuf>,
}

/// Show `error` in a log line or report: the plain [`DataFolderFull`]
/// message when `folder`, the folder holding the state database, is full
/// and explains it; otherwise the error with its causes. SQLite's own text
/// is then logged at DEBUG.
pub(crate) async fn describe(error: &anyhow::Error, folder: Option<&Path>) -> Described {
    let full = match (Suspect::find(error), folder) {
        (Some(suspect), Some(folder)) => {
            let folder = folder.to_path_buf();
            crate::fs_util::run_blocking(move || suspect.confirm(&folder).then_some(folder))
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    match full {
        Some(folder) => {
            log_sqlite_text(error, &folder);
            Described {
                text: DataFolderFull {
                    folder: folder.clone(),
                }
                .to_string(),
                full: Some(folder),
            }
        }
        None => Described {
            text: format!("{error:#}"),
            full: None,
        },
    }
}

fn log_sqlite_text(error: &anyhow::Error, folder: &Path) {
    tracing::debug!(
        error = %format!("{error:#}"),
        folder = %folder.display(),
        "A state database write failed because the data folder is full"
    );
}

/// Replace `error` with [`DataFolderFull`] when a state database write failed
/// because `folder`'s volume is out of space. Any other error is returned
/// unchanged.
///
/// Blocking: call through the blocking pool from async code.
#[cfg(test)]
pub(crate) fn explain(error: anyhow::Error, folder: &Path) -> anyhow::Error {
    match Suspect::find(&error) {
        Some(suspect) if suspect.confirm(folder) => replace(&error, folder.to_path_buf()),
        _ => error,
    }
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
/// and removed afterwards; no existing file is touched.
fn out_of_space(folder: &Path) -> bool {
    /// More than one block on any filesystem, and twice the 32 KiB SQLite
    /// adds to its shared-memory file at a time.
    const PROBE_BYTES: usize = 64 * 1024;
    let path = folder.join(format!(".kei-space-probe-{}", std::process::id()));
    let mut file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) => return is_full(&error),
    };
    // Delayed allocation can report a full volume only at the flush.
    let written = file
        .write_all(&[0; PROBE_BYTES])
        .and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = std::fs::remove_file(&path) {
        tracing::debug!(
            path = %path.display(),
            %error,
            "Could not remove the free-space probe file"
        );
    }
    written.is_err_and(|error| is_full(&error))
}

fn is_full(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded
    )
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

    /// Log lines and reports show the plain message and record the folder,
    /// and keep the error's own text when it is not about a full folder or
    /// the folder is unknown, as for a state database in memory.
    #[tokio::test]
    async fn describe_shows_the_plain_message_only_for_a_full_data_folder() {
        let folder = tempfile::tempdir().unwrap();
        let full = describe(&database_full(), Some(folder.path())).await;
        assert_eq!(full.full.as_deref(), Some(folder.path()));
        assert_eq!(
            full.text,
            DataFolderFull {
                folder: folder.path().to_path_buf()
            }
            .to_string()
        );

        let error = database_full();
        let unknown = describe(&error, None).await;
        assert_eq!((unknown.text, unknown.full), (format!("{error:#}"), None));

        let error = anyhow::anyhow!("iCloud sent an unreadable list of library changes");
        let other = describe(&error, Some(folder.path())).await;
        assert_eq!((other.text, other.full), (format!("{error:#}"), None));
    }

    #[test]
    fn sqlite_full_names_the_data_folder_and_says_what_to_do() {
        let folder = tempfile::tempdir().unwrap();
        let error = explain(database_full(), folder.path());

        let full = error.downcast_ref::<DataFolderFull>().unwrap();
        assert_eq!(full.folder, folder.path());
        assert_eq!(
            format!("{error:#}"),
            format!(
                "kei's data folder {} is full, so kei could not save its progress. Free some space there, then run kei again. Saved progress is kept.",
                folder.path().display()
            )
        );
    }

    /// The probe needs a full volume, so the storage-fault test covers the
    /// other side. A folder with space keeps SQLite's own error, and the
    /// probe leaves nothing behind.
    #[test]
    fn io_error_with_space_left_keeps_the_original_error() {
        let folder = tempfile::tempdir().unwrap();
        // SQLITE_IOERR_SHMSIZE
        let error = anyhow::Error::from(sqlite_error(4874)).context("Could not open");

        assert!(Suspect::find(&error).is_some());
        let error = explain(error, folder.path());

        assert!(error.downcast_ref::<DataFolderFull>().is_none());
        assert!(error.downcast_ref::<rusqlite::Error>().is_some());
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
    }

    #[test]
    fn io_error_in_a_missing_folder_keeps_the_original_error() {
        let folder = tempfile::tempdir().unwrap();
        let error = anyhow::Error::from(sqlite_error(4874));

        let error = explain(error, &folder.path().join("missing"));

        assert!(error.downcast_ref::<DataFolderFull>().is_none());
    }

    #[test]
    fn other_errors_are_not_examined() {
        let folder = tempfile::tempdir().unwrap();
        for error in [
            anyhow::Error::from(sqlite_error(5)),  // SQLITE_BUSY
            anyhow::Error::from(sqlite_error(11)), // SQLITE_CORRUPT
            anyhow::anyhow!("database or disk is full"),
            anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull)),
        ] {
            assert!(Suspect::find(&error).is_none(), "{error:#}");
            let error = explain(error, folder.path());
            assert!(error.downcast_ref::<DataFolderFull>().is_none());
        }
    }

    /// A state file with an unfinished write keeps its own steps, which say
    /// to keep the SQLite files together.
    #[test]
    fn rollback_recovery_keeps_its_own_message() {
        let folder = tempfile::tempdir().unwrap();
        let error = anyhow::Error::from(StateError::AccountRollbackRecoveryRequired(sqlite_error(
            13,
        )));

        assert!(Suspect::find(&error).is_none());
        let error = explain(error, folder.path());

        assert!(matches!(
            error.downcast_ref::<StateError>(),
            Some(StateError::AccountRollbackRecoveryRequired(_))
        ));
    }
}
