//! Opening, migrating, validating and copying the state file.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};

use crate::download::paths;

use super::{
    FILES_TABLE, PATH_KEY_VERSION_KEY, SCHEMA, SCHEMA_TAIL, SCHEMA_VERSION, State, copy_database,
};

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

    fn init(conn: Connection) -> anyhow::Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        anyhow::ensure!(
            version <= SCHEMA_VERSION,
            "The state database was written by a newer kei (schema {version}; this kei reads up to schema {SCHEMA_VERSION}). Use a kei version at least as new as the one that wrote it."
        );
        if version == 1 {
            // Schema 2 adds publication receipts and metadata bookkeeping.
            let tx = conn.unchecked_transaction()?;
            for column in [
                "pending_sha TEXT",
                "pending_fields TEXT",
                "source_sha TEXT",
                "meta_dirty INTEGER NOT NULL DEFAULT 1",
                "meta_hash TEXT",
                "meta_fields TEXT",
            ] {
                tx.execute_batch(&format!("ALTER TABLE files ADD COLUMN {column}"))?;
            }
            tx.execute("UPDATE files SET source_sha = sha256", [])?;
            tx.commit()?;
        }
        if (1..=2).contains(&version) {
            // Schema 3 adds primary-naming slots to the copy key and a retry
            // time for failed copies. SQLite cannot change a key in place.
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch("ALTER TABLE files RENAME TO files_v2")?;
            tx.execute_batch(FILES_TABLE)?;
            tx.execute_batch(
                "INSERT INTO files (id, zone, asset, rendition, album, path, size, checksum,
                     sha256, state, wanted, attempts, last_error, pending_sha, pending_fields,
                     source_sha, meta_dirty, meta_hash, meta_fields)
                 SELECT id, zone, asset, rendition, album, path, size, checksum,
                     sha256, state, wanted, attempts, last_error, pending_sha, pending_fields,
                     source_sha, meta_dirty, meta_hash, meta_fields
                 FROM files_v2;
                 DROP TABLE files_v2;",
            )?;
            tx.commit()?;
        }
        if (1..=3).contains(&version)
            && table_exists(&conn, "imported")?
            && !has_column(&conn, "imported", "source_sha")?
        {
            // Schema 4 keeps whether the previous state proved a carried-over
            // copy holds the bytes it downloaded.
            conn.execute_batch("ALTER TABLE imported ADD COLUMN source_sha TEXT")?;
        }
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(FILES_TABLE)?;
        if !has_column(&conn, "files", "may_replace")? {
            // Schema 5 records whether kei may replace or rewrite a copy in
            // place. Rows from schema 4 and earlier cannot tell a file sync
            // found in place from one kei downloaded or carried over, so
            // they keep the permission they had (#1048).
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(
                "ALTER TABLE files ADD COLUMN may_replace INTEGER NOT NULL DEFAULT 1;
                 ALTER TABLE files ADD COLUMN held TEXT
                     CHECK (held IN ('not_written', 'read_only'));",
            )?;
            tx.commit()?;
        }
        conn.execute_batch(SCHEMA_TAIL)?;
        // Added without a schema bump, like `leftovers`: older builds name
        // the columns they read and write, so they open the file and ignore
        // these. `kei reset state` fills them (#1168).
        for column in ["meta_fields", "meta_hash"] {
            if !has_column(&conn, "imported", column)? {
                conn.execute_batch(&format!("ALTER TABLE imported ADD COLUMN {column} TEXT"))?;
            }
        }
        if !has_column(&conn, "imported", "may_replace")? {
            // Schema 5: a carried-over copy keeps its permission through
            // `kei reset state`.
            conn.execute_batch(
                "ALTER TABLE imported ADD COLUMN may_replace INTEGER NOT NULL DEFAULT 1",
            )?;
        }
        for table in ["files", "imported"] {
            if !has_column(&conn, table, "path_key")? {
                // Schema 6 compares new paths with taken ones by key (#1048).
                conn.execute_batch(&format!(
                    "ALTER TABLE {table} ADD COLUMN path_key TEXT NOT NULL DEFAULT ''"
                ))?;
            }
        }
        if !has_column(&conn, "files", "meta_temp")? {
            // Schema 7 records an embedded rewrite's temporary file before
            // kei creates it, so a later run can remove it once it proves
            // the file is still the one kei wrote (#1048).
            conn.execute_batch("ALTER TABLE files ADD COLUMN meta_temp TEXT")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS files_by_path_key ON files (path_key);
             CREATE INDEX IF NOT EXISTS imported_by_path_key ON imported (path_key);",
        )?;
        fill_path_keys(&conn)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            folder: None,
        })
    }

    /// Write a consistent copy of the database to `path`.
    pub(crate) async fn copy_to(&self, path: &Path) -> anyhow::Result<()> {
        let path = path.to_path_buf();
        self.with(move |conn| copy_database(conn, &path)).await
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

fn table_exists(conn: &Connection, table: &str) -> anyhow::Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1",
            [table],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// Give every copy row and carried-over copy its path key: all of them when
/// the keys were computed with another version of [`paths::path_key`] or
/// before there were keys (schema 5 and earlier), and otherwise any a crash
/// left between adding the column and filling it.
fn fill_path_keys(conn: &Connection) -> anyhow::Result<()> {
    let tx = conn.unchecked_transaction()?;
    let stored: Option<String> = tx
        .query_row(
            "SELECT value FROM kv WHERE key = ?1",
            [PATH_KEY_VERSION_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let current = paths::PATH_KEY_VERSION.to_string();
    let filter = if stored.as_deref() == Some(current.as_str()) {
        " WHERE path_key = ''"
    } else {
        ""
    };
    for table in ["files", "imported"] {
        let rows = {
            let mut stmt = tx.prepare(&format!("SELECT rowid, path FROM {table}{filter}"))?;
            stmt.query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        let mut update = tx.prepare(&format!(
            "UPDATE {table} SET path_key = ?2 WHERE rowid = ?1"
        ))?;
        for (rowid, path) in rows {
            update.execute(params![rowid, paths::path_key(&path)])?;
        }
    }
    tx.execute(
        "INSERT INTO kv (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![PATH_KEY_VERSION_KEY, current],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn has_column(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(names.iter().any(|name| name == column))
}
