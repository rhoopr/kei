//! Errors from the account-ownership checks on state files and from reading
//! or adopting a previous release's state file.

use std::path::PathBuf;

use thiserror::Error;

/// Errors that can occur during state database operations.
#[derive(Error, Debug)]
pub enum StateError {
    #[error(
        "This state database does not say which Apple ID it belongs to, so kei did not use it. Stop other kei processes, then run `kei migrate-state --legacy-db <PATH> --confirm-ownership` as https://github.com/rhoopr/kei/blob/main/docs/account-state-migration.md explains. kei does not change the old files."
    )]
    AccountOwnerMissing,
    #[error(
        "This state database belongs to a different Apple ID, so kei did not use it. Check that the configured Apple ID and [auth].domain are the ones that made it."
    )]
    AccountOwnerMismatch,
    #[error(
        "The state database has an unfinished write, and kei cannot recover it before it confirms which Apple ID the database belongs to, so kei did not open it. Stop every kei process. Keep the database and its -journal, -wal and -shm files together, and do not delete any of them. If a complete .kei-schema-backup-* folder is beside it, check that it was made from this database and that its checksums match, then follow its restore.txt. Otherwise keep every file and ask for help at https://github.com/rhoopr/kei/issues."
    )]
    AccountRollbackRecoveryRequired(#[source] rusqlite::Error),
    #[error(
        "kei signed in, but iCloud did not say which Apple ID this is, so kei cannot safely link the state database to it. Nothing was changed. Run kei again later."
    )]
    AccountIdentityUnavailable,
    #[error(
        "A state database from an older kei is here, and you need to confirm it belongs to this Apple ID before kei uses it. Its file name does not prove that. Stop other kei processes, then run `kei migrate-state --legacy-db <PATH> --confirm-ownership` as https://github.com/rhoopr/kei/blob/main/docs/account-state-migration.md explains."
    )]
    LegacyAccountMigrationRequired,
    #[error(
        "This Apple ID already has its own state database (its .sync.db file), so kei did not import the older one. kei never merges the two. The older file is out of date, and kei leaves it as it is."
    )]
    AccountSyncStateExists,
    #[error(
        "The older state database changed or was in use while kei imported it. Stop other kei processes and run the command again. kei did not change the older files."
    )]
    AccountMigrationBusy,
    #[error(
        "The imported copy of the older state database failed its integrity check, so kei did not use it. kei did not change the older files."
    )]
    AccountMigrationInvalid,
    #[error(
        "Could not read the file given to --legacy-db as a kei state database. Check the path. kei did not change the file."
    )]
    AccountMigrationSourceUnreadable,

    /// Failed to create the parent directory for the database file. This
    /// surfaces the underlying mkdir failure (e.g. permission denied)
    /// distinctly from a SQLite-level open error.
    #[error("Could not create the state database directory {path}: {source}")]
    ParentDir {
        path: PathBuf,
        source: std::io::Error,
    },

    /// Failed to resolve a temporary download path into a stable absolute
    /// ownership key.
    #[error("Could not resolve temporary download path {path}: {source}")]
    TempPath {
        path: PathBuf,
        source: std::io::Error,
    },

    /// Failed to open or create the database file.
    #[error("Could not open the state database at {path}: {source}")]
    Open {
        path: PathBuf,
        source: rusqlite::Error,
    },

    /// Failed to run a database migration.
    #[error("Could not update the state database schema: {0}")]
    Migration(#[from] rusqlite::Error),

    /// Failed to spawn a blocking task.
    #[error("Could not start a background database task: {0}")]
    Spawn(#[from] tokio::task::JoinError),

    /// The database schema version is newer than supported.
    #[error(
        "This state database was written by a newer kei (schema {found}; this kei reads up to schema {expected}). Use a kei version at least as new as the one that wrote it."
    )]
    UnsupportedSchemaVersion { found: i32, expected: i32 },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_rusqlite_error() -> rusqlite::Error {
        // Open an in-memory DB and provoke a real error via invalid SQL.
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute("INVALID SQL", []).unwrap_err()
    }

    #[test]
    fn unsupported_schema_version_display_includes_both_versions() {
        let err = StateError::UnsupportedSchemaVersion {
            found: 5,
            expected: 3,
        };
        let display = err.to_string();
        assert!(
            display.contains("5") && display.contains("3"),
            "expected both version numbers in display, got: {display}"
        );
        assert_eq!(
            display,
            "This state database was written by a newer kei (schema 5; this kei reads up to schema 3). Use a kei version at least as new as the one that wrote it."
        );
    }

    #[test]
    fn migration_from_rusqlite_error() {
        let rusqlite_err = make_rusqlite_error();
        let expected_msg = rusqlite_err.to_string();
        let err: StateError = rusqlite_err.into();
        match &err {
            StateError::Migration(_) => {}
            other => panic!("expected Migration variant, got {:?}", other),
        }
        assert!(
            err.to_string().contains(&expected_msg),
            "display should contain rusqlite message, got: {}",
            err
        );
    }

    #[test]
    fn open_error_display_includes_path() {
        let err = StateError::Open {
            path: PathBuf::from("/var/lib/kei/test.db"),
            source: make_rusqlite_error(),
        };
        let display = err.to_string();
        assert!(
            display.contains("/var/lib/kei/test.db"),
            "expected path in display, got: {display}"
        );
        assert!(
            display.starts_with("Could not open the state database at"),
            "unexpected prefix: {display}"
        );
    }

    #[test]
    fn parent_dir_error_display_includes_path() {
        let err = StateError::ParentDir {
            path: PathBuf::from("/var/lib/kei/missing/dir"),
            source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"),
        };
        let display = err.to_string();
        assert!(
            display.contains("/var/lib/kei/missing/dir"),
            "expected path in display, got: {display}"
        );
        assert!(
            display.starts_with("Could not create the state database directory"),
            "unexpected prefix: {display}"
        );
        assert!(
            display.contains("denied"),
            "expected source message in display, got: {display}"
        );
    }
}
