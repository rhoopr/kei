//! Opening, migrating, validating and copying the state file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::Connection;

use super::migrate::migrate;
use super::{OLDEST_SCHEMA_VERSION, SCHEMA_VERSION, State};

impl State {
    /// The sync core's database file for an account's legacy state path.
    pub(crate) fn path_for(legacy_state: &Path) -> PathBuf {
        legacy_state.with_extension("sync.db")
    }

    pub(crate) async fn open(path: &Path) -> anyhow::Result<Self> {
        let path = path.to_path_buf();
        tokio::task::spawn_blocking(move || {
            owner_only(&path)
                .with_context(|| format!("Could not restrict access to {}", path.display()))?;
            let conn = Connection::open(&path)
                .with_context(|| format!("Could not open the state database {}", path.display()))?;
            Ok(Self {
                folder: path.parent().map(Arc::from),
                ..Self::init(conn)?
            })
        })
        .await?
    }

    /// The folder holding the database file, which is kei's data folder.
    pub(crate) fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn open_in_memory() -> anyhow::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    pub(super) fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        // Checked before anything is written: a file kei refuses stays as
        // it was.
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        anyhow::ensure!(
            version <= SCHEMA_VERSION,
            "The state database was written by a newer kei (schema {version}; this kei reads up to schema {SCHEMA_VERSION}). Use a kei version at least as new as the one that wrote it."
        );
        anyhow::ensure!(
            version == 0 || version >= OLDEST_SCHEMA_VERSION,
            "An unreleased build of kei wrote the state database (schema {version}), and this kei cannot read it. kei left the file as it was. To start over, move the .sync.db file out of kei's data folder and sync again; kei then takes over the photos already in the download folder."
        );
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&conn, version)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            folder: None,
        })
    }

    /// Write a consistent copy of the database to `path`.
    #[cfg(all(test, unix))]
    pub(crate) async fn copy_to(&self, path: &Path) -> anyhow::Result<()> {
        let path = path.to_path_buf();
        self.with(move |conn| super::copy_database(conn, &path))
            .await
    }

    /// Check the database file's integrity.
    pub(crate) async fn validate(&self) -> anyhow::Result<()> {
        self.with(|conn| {
            let result: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            anyhow::ensure!(
                result == "ok",
                "The state database failed its integrity check: {result}"
            );
            Ok(())
        })
        .await
    }

    /// Close the database, folding the write-ahead log into the main file.
    pub(crate) async fn close(self) -> anyhow::Result<()> {
        let conn = Arc::try_unwrap(self.conn)
            .map_err(|_shared| anyhow::anyhow!("Sync state is still in use"))?
            .into_inner()
            .map_err(|_poisoned| anyhow::anyhow!("Sync state lock was poisoned"))?;
        tokio::task::spawn_blocking(move || {
            conn.pragma_update(None, "journal_mode", "DELETE")?;
            conn.close().map_err(|(_conn, error)| error)?;
            Ok(())
        })
        .await?
    }
}

/// Make the state file at `path` readable by its owner only, as the other
/// state files are: create it empty with mode 0600, or remove group and other
/// access from an existing file and its write-ahead log and shared-memory
/// files. SQLite gives the log files it creates the database file's mode.
/// Symlinks are left alone.
#[cfg(unix)]
pub(super) fn owner_only(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        let file = PathBuf::from(file);
        let meta = match std::fs::symlink_metadata(&file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let mode = meta.permissions().mode();
        if meta.is_file() && mode & 0o077 != 0 {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode & 0o700))?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn owner_only(_path: &Path) -> std::io::Result<()> {
    Ok(())
}
