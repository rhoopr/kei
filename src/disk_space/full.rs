//! A full data folder. When the volume holding kei's data folder runs out of
//! space, SQLite refuses the next state write with its own text, which does
//! not say which folder is full or what to do. This module recognizes that
//! failure and replaces it with one plain message.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::ErrorCode;

use crate::account::error::StateError;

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
/// which reads like failing hardware. Either way, a small write in `folder`
/// must also fail for lack of space: `SQLITE_FULL` also comes from SQLite's
/// temporary files, which live in the temporary folder, often on another
/// volume. The write runs on the blocking pool.
pub(crate) async fn check(
    error: anyhow::Error,
    folder: Option<&Path>,
) -> Result<DataFolderFull, anyhow::Error> {
    let Some(folder) = folder.filter(|_| classify_state_full_error(&error)) else {
        return Err(error);
    };
    let folder = folder.to_path_buf();
    let probed = folder.clone();
    let full = crate::fs_util::run_blocking(move || out_of_space(&probed))
        .await
        .unwrap_or(false);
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

/// [`check`]'s answer as an error: [`DataFolderFull`], or `error` unchanged.
pub(crate) async fn explain(error: anyhow::Error, folder: Option<&Path>) -> anyhow::Error {
    check(error, folder)
        .await
        .map_or_else(|error| error, anyhow::Error::from)
}

/// Whether `error`'s causes hold an SQLite failure a full volume can cause:
/// `SQLITE_FULL` or any `SQLITE_IOERR`. Not when an error with its own
/// recovery steps is among the causes, because those steps matter more.
fn classify_state_full_error(error: &anyhow::Error) -> bool {
    let mut found = false;
    for cause in error.chain() {
        if matches!(
            cause.downcast_ref::<StateError>(),
            Some(StateError::AccountRollbackRecoveryRequired(_))
        ) {
            return false;
        }
        found |= matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(failure, _))
                if matches!(failure.code, ErrorCode::DiskFull | ErrorCode::SystemIoFailure)
        );
    }
    found
}

/// The probe file's name is `<PROBE_PREFIX><pid>-<nanos>-<n><PROBE_SUFFIX>`.
/// It ends in `.kei-tmp`, like kei's other temporary files.
const PROBE_PREFIX: &str = ".kei-space-probe-";
const PROBE_SUFFIX: &str = ".kei-tmp";
/// A probe file this old was left by a kei killed before removing it; a
/// probe takes milliseconds, or seconds on a slow network volume.
const STALE_PROBE: std::time::Duration = std::time::Duration::from_secs(3600);

/// Remove probe files that a kei killed mid-probe left in `folder`, the
/// data folder. Only regular files with a probe file's exact name, older
/// than [`STALE_PROBE`], go, so another kei's probe in progress stays.
/// Runs after each probe and when a sync starts.
pub(crate) fn remove_stale_probes(folder: &Path) {
    crate::fs_util::remove_stale_temps(folder, PROBE_PREFIX, PROBE_SUFFIX, STALE_PROBE);
}

/// Whether a small write in `folder` fails because its volume, or the user's
/// quota on it, has no space left (ENOSPC or EDQUOT). The probe file is new
/// and removed afterwards; no existing file is touched.
fn out_of_space(folder: &Path) -> bool {
    use crate::fs_util::is_storage_full;

    /// More than one block on any filesystem, and twice the 32 KiB SQLite
    /// adds to its shared-memory file at a time.
    const PROBE_BYTES: usize = 64 * 1024;
    let path = crate::fs_util::unique_temp_name(folder, PROBE_PREFIX, PROBE_SUFFIX);
    let opened = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path);
    // A leftover probe's space is freed only after probing, so the answer
    // describes the folder as SQLite found it. On a full folder that space
    // still matters for the next attempt.
    let mut file = match opened {
        Ok(file) => file,
        Err(error) => {
            remove_stale_probes(folder);
            return is_storage_full(&error);
        }
    };
    // Delayed allocation can report a full volume only at the flush. The
    // bytes are not zeros: with compression on, ZFS stores a block of zeros
    // as a hole, which needs no space, so a full volume would look free.
    let written = file
        .write_all(&[0x5A; PROBE_BYTES])
        .and_then(|()| file.sync_all());
    drop(file);
    crate::fs_util::log_remove(&path);
    remove_stale_probes(folder);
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

    #[test]
    fn the_message_names_the_data_folder_and_says_what_to_do() {
        let full = DataFolderFull {
            folder: PathBuf::from("/config"),
        };
        assert_eq!(
            full.to_string(),
            "kei's data folder /config is full, so kei could not use its saved progress. Free some space there. Saved progress is kept, and the next sync continues from it."
        );
    }

    /// Finding a full folder needs a full volume, so the storage-fault test
    /// covers that side. A folder with space keeps SQLite's own error, for
    /// `SQLITE_FULL` from a full temporary folder as for an I/O error, and
    /// the probe leaves nothing behind.
    #[tokio::test]
    async fn a_folder_with_space_left_keeps_the_original_error() {
        let folder = tempfile::tempdir().unwrap();
        // SQLITE_IOERR_SHMSIZE
        let io_error = anyhow::Error::from(sqlite_error(4874)).context("Could not open");
        for error in [database_full(), io_error] {
            assert!(classify_state_full_error(&error), "{error:#}");

            let error = check(error, Some(folder.path())).await.unwrap_err();

            assert!(error.downcast_ref::<rusqlite::Error>().is_some());
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        }
    }

    /// Make `path`, a file or a folder, look last changed two
    /// [`STALE_PROBE`]s ago.
    fn age(path: &Path) {
        let mut options = std::fs::OpenOptions::new();
        // Windows changes the time only through a handle that may write
        // attributes, and opens a folder only with backup semantics.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
            };
            options
                .access_mode(FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
        }
        #[cfg(not(windows))]
        options.read(true);
        options
            .open(path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - 2 * STALE_PROBE)
            .unwrap();
    }

    /// A probe file a killed kei left is removed once it is old. A recent
    /// one, maybe another kei's probe in progress, stays, as does anything
    /// that is not a regular file with a probe file's exact name.
    #[test]
    fn only_stale_probe_files_are_removed() {
        let folder = tempfile::tempdir().unwrap();
        let path = |name: &str| folder.path().join(name);
        let stale = path(".kei-space-probe-1-22-3.kei-tmp");
        let recent = path(".kei-space-probe-4-55-6.kei-tmp");
        let kept = [
            ".kei-space-probe-1.kei-tmp",
            ".kei-space-probe-a-b-c.kei-tmp",
            ".kei-space-probe-1-22-3.kei-tmp.bak",
            ".kei-health-1-22-3.tmp",
            "state.sync.db",
        ];
        for name in [&stale, &recent] {
            std::fs::write(name, [0x5A; 16]).unwrap();
        }
        for name in kept {
            std::fs::write(path(name), b"keep").unwrap();
            age(&path(name));
        }
        age(&stale);
        let folder_named_like_a_probe = path(".kei-space-probe-7-88-9.kei-tmp");
        std::fs::create_dir(&folder_named_like_a_probe).unwrap();
        age(&folder_named_like_a_probe);
        // A link is judged by its own age, not its target's.
        #[cfg(unix)]
        let link = {
            let target = path("old-target");
            std::fs::write(&target, b"target").unwrap();
            age(&target);
            let link = path(".kei-space-probe-2-33-4.kei-tmp");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            link
        };

        remove_stale_probes(folder.path());

        assert!(!stale.exists());
        assert!(recent.is_file());
        for name in kept {
            assert!(path(name).is_file(), "{name}");
        }
        assert!(folder_named_like_a_probe.is_dir());
        #[cfg(unix)]
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    }

    /// Checking for space also removes a probe file a killed kei left.
    #[tokio::test]
    async fn checking_for_space_removes_a_stale_probe_file() {
        let folder = tempfile::tempdir().unwrap();
        let stale = folder.path().join(".kei-space-probe-1-22-3.kei-tmp");
        std::fs::write(&stale, [0x5A; 16]).unwrap();
        age(&stale);

        assert!(check(database_full(), Some(folder.path())).await.is_err());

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
            assert!(!classify_state_full_error(&error), "{error:#}");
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
        assert!(!classify_state_full_error(&error));

        let error = check(error, Some(folder.path())).await.unwrap_err();

        assert!(matches!(
            error.downcast_ref::<StateError>(),
            Some(StateError::AccountRollbackRecoveryRequired(_))
        ));
    }
}
