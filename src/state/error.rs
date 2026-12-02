//! Error types for the state tracking module.

use std::path::PathBuf;

use thiserror::Error;

/// Errors that can occur during state database operations.
#[derive(Error, Debug)]
pub enum StateError {
    #[error(
        "State database has no verified account owner. Use `kei migrate-state --legacy-db <PATH> --confirm-ownership` after stopping other kei processes; legacy files are preserved."
    )]
    AccountOwnerMissing,
    #[error(
        "State database account ownership does not match this configured or authenticated account; refusing state access."
    )]
    AccountOwnerMismatch,
    #[error(
        "SQLite rollback recovery is required before account ownership can be verified; refusing writable recovery. Stop every kei process and state writer. Preserve this database and its -journal/-wal/-shm files together. If a complete .kei-schema-backup-* bundle exists beside this database, verify its original database path and checksums, then follow restore.txt to restore matching state/config. Never delete a journal or bypass ownership validation. Without a verified matching backup, keep all files and seek offline recovery assistance."
    )]
    AccountRollbackRecoveryRequired(#[source] rusqlite::Error),
    #[error(
        "Fresh authentication did not provide a usable account identity; state cannot be bound safely."
    )]
    AccountIdentityUnavailable,
    #[error(
        "Legacy state requires explicit verified ownership migration. Use `kei migrate-state --legacy-db <PATH> --confirm-ownership`; do not infer ownership from the filename."
    )]
    LegacyAccountMigrationRequired,
    #[error(
        "This account already has sync state (its .sync.db file); adoption never merges state. A legacy file beside it is stale and stays untouched."
    )]
    AccountSyncStateExists,
    #[error(
        "Legacy state changed or was busy during adoption. Stop other kei processes and retry; source files remain intact."
    )]
    AccountMigrationBusy,
    #[error(
        "The staged account migration failed SQLite integrity validation; source files remain intact."
    )]
    AccountMigrationInvalid,
    #[error(
        "Could not read the explicit legacy database as valid SQLite state; source files remain intact."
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
        "This state database is from a newer kei version (schema {found}); this kei supports schema {expected}"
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
            "This state database is from a newer kei version (schema 5); this kei supports schema 3"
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
