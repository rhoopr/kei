//! Bringing a state file written by an earlier kei up to [`SCHEMA_VERSION`].
//!
//! A file records its schema in `PRAGMA user_version`. Each numbered step
//! takes it from one version to the next, in one transaction with the new
//! version number, so a run stopped at any point resumes from the last step
//! it finished. The rest runs on every open and only adds what is missing:
//! the tables in their current form, the columns added without a version
//! bump, and the path keys.
//!
//! To change the schema, add a step at the end of [`STEPS`] and raise
//! [`SCHEMA_VERSION`]. Change the table definitions too, so a new file is
//! created in the new form. [`create_tables`] runs before the step and
//! creates any missing table in that new form, so a step adds a column only
//! when the table lacks it, through [`has_column`]. SQLite stores the text
//! of each `ADD COLUMN` in the file's schema, so a step's SQL is never
//! reworded or reindented once released. A step that rebuilds a table keeps
//! its own copy of the table as of its version, like [`FILES_TABLE_V3`],
//! never the current definition.
//!
//! Some additions stay outside the numbered steps on purpose: the
//! `leftovers` table, `imported.meta_fields`, `imported.meta_hash` and the
//! burst indexes were added while the version was 4, so builds of that
//! version still open the file (#1168). They never raise the version.
//!
//! `tests/data/state-schema/` holds a file for every form of the database
//! kei has written, and `state/tests/migrations.rs` checks what opening each gives.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::download::paths;

use super::{FILES_TABLE, PATH_KEY_VERSION_KEY, SCHEMA, SCHEMA_TAIL, SCHEMA_VERSION};

/// One numbered step: takes a file at `version - 1` to `version`.
struct Step {
    version: i64,
    run: fn(&Transaction<'_>) -> anyhow::Result<()>,
}

/// Every step, in order. Steps up to [`LAST_STEP_BEFORE_TABLES`] change tables as
/// earlier builds wrote them, so they run before [`create_tables`]; later
/// steps run after it and find every table.
const STEPS: &[Step] = &[
    Step {
        version: 2,
        run: receipts_and_metadata,
    },
    Step {
        version: 3,
        run: slots_and_retry_times,
    },
    Step {
        version: 4,
        run: carried_over_source,
    },
    Step {
        version: 5,
        run: replace_permission,
    },
    Step {
        version: 6,
        run: path_keys,
    },
    Step {
        version: 7,
        run: temporary_file_receipts,
    },
];

/// Steps up to this version run before [`create_tables`], the rest after it.
const LAST_STEP_BEFORE_TABLES: i64 = 4;

const _: () = assert!(matches!(STEPS, [.., last] if last.version == SCHEMA_VERSION));

#[cfg(test)]
thread_local! {
    /// Makes the step to this version fail on this thread: before it
    /// commits when `true`, just after when `false`.
    pub(super) static FAIL_STEP: std::cell::Cell<Option<(i64, bool)>> =
        const { std::cell::Cell::new(None) };
}

/// Bring the file from `version` to [`SCHEMA_VERSION`].
pub(super) fn migrate(conn: &Connection, version: i64) -> anyhow::Result<()> {
    // Version 0 is a new file, or one whose first open stopped. Its tables
    // come from `create_tables` in their current form, or from an earlier
    // build's first open in the form of schema 4 or later. kei never writes
    // a negative version; such a file is treated as version 0, as before the
    // numbered steps, rather than run through the schema 1 steps.
    let from = if version <= 0 {
        LAST_STEP_BEFORE_TABLES
    } else {
        version
    };
    run_steps(conn, from, ..=LAST_STEP_BEFORE_TABLES)?;
    create_tables(conn)?;
    add_unversioned_columns(conn)?;
    run_steps(conn, from, LAST_STEP_BEFORE_TABLES + 1..)?;
    fill_path_keys(conn)
}

fn run_steps(
    conn: &Connection,
    from: i64,
    versions: impl std::ops::RangeBounds<i64>,
) -> anyhow::Result<()> {
    for step in STEPS {
        if step.version <= from || !versions.contains(&step.version) {
            continue;
        }
        let tx = conn.unchecked_transaction()?;
        (step.run)(&tx)?;
        tx.pragma_update(None, "user_version", step.version)?;
        #[cfg(test)]
        fail_step(step.version, true)?;
        crate::kill_point::reached("schema-step-before-commit");
        tx.commit()?;
        #[cfg(test)]
        fail_step(step.version, false)?;
    }
    Ok(())
}

#[cfg(test)]
fn fail_step(version: i64, before_commit: bool) -> anyhow::Result<()> {
    if FAIL_STEP.get() == Some((version, before_commit)) {
        anyhow::bail!("Injected failure at schema {version}");
    }
    Ok(())
}

/// Schema 1 to 2: publication receipts and metadata bookkeeping.
fn receipts_and_metadata(tx: &Transaction<'_>) -> anyhow::Result<()> {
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
    Ok(())
}

/// `files` as schema 3 created it, copied from `FILES_TABLE` in 0d75dfb
/// (schema 4 left `files` as it was). The later steps add the columns
/// [`FILES_TABLE`] has since gained. Never change this text: it is what a
/// schema 2 file is upgraded to.
const FILES_TABLE_V3: &str = "
CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY,
    zone TEXT NOT NULL,
    asset TEXT NOT NULL,
    rendition TEXT NOT NULL,
    album TEXT NOT NULL,
    slot TEXT NOT NULL DEFAULT '',
    path TEXT NOT NULL UNIQUE,
    size INTEGER NOT NULL,
    checksum TEXT NOT NULL,
    sha256 TEXT,
    state TEXT NOT NULL CHECK (state IN ('pending', 'adopt', 'done', 'failed', 'modified')),
    wanted INTEGER NOT NULL DEFAULT 1,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    retry_at INTEGER,
    pending_sha TEXT,
    pending_fields TEXT,
    source_sha TEXT,
    meta_dirty INTEGER NOT NULL DEFAULT 1,
    meta_hash TEXT,
    meta_fields TEXT,
    UNIQUE (zone, asset, rendition, album, slot)
) STRICT;
";

/// Schema 2 to 3: primary-naming slots in the copy key, and a retry time
/// for failed copies. SQLite cannot change a key in place, so the table is
/// rebuilt in its schema 3 form, and later steps add their columns to it.
fn slots_and_retry_times(tx: &Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch("ALTER TABLE files RENAME TO files_v2")?;
    tx.execute_batch(FILES_TABLE_V3)?;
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
    Ok(())
}

/// Schema 3 to 4: whether the previous state proved a carried-over copy
/// holds the bytes it downloaded. A file without `imported` gets the table
/// from [`create_tables`].
fn carried_over_source(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if table_exists(tx, "imported")? && !has_column(tx, "imported", "source_sha")? {
        tx.execute_batch("ALTER TABLE imported ADD COLUMN source_sha TEXT")?;
    }
    Ok(())
}

/// Schema 4 to 5: whether kei may replace or rewrite a copy in place, and
/// why it last kept one as it was. Rows from schema 4 and earlier cannot
/// tell a file sync found in place from one kei downloaded or carried over,
/// so they keep the permission they had (#1048). A carried-over copy keeps
/// its permission through `kei reset state`.
fn replace_permission(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if !has_column(tx, "files", "may_replace")? {
        // SQLite keeps this text, spacing included, in the table's schema.
        tx.execute_batch(
            "ALTER TABLE files ADD COLUMN may_replace INTEGER NOT NULL DEFAULT 1;
                 ALTER TABLE files ADD COLUMN held TEXT
                     CHECK (held IN ('not_written', 'read_only'));",
        )?;
    }
    if !has_column(tx, "imported", "may_replace")? {
        tx.execute_batch("ALTER TABLE imported ADD COLUMN may_replace INTEGER NOT NULL DEFAULT 1")?;
    }
    Ok(())
}

/// Schema 5 to 6: new paths are compared with taken ones by key (#1048).
/// [`fill_path_keys`] fills the keys.
fn path_keys(tx: &Transaction<'_>) -> anyhow::Result<()> {
    for table in ["files", "imported"] {
        if !has_column(tx, table, "path_key")? {
            tx.execute_batch(&format!(
                "ALTER TABLE {table} ADD COLUMN path_key TEXT NOT NULL DEFAULT ''"
            ))?;
        }
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS files_by_path_key ON files (path_key);
         CREATE INDEX IF NOT EXISTS imported_by_path_key ON imported (path_key);",
    )?;
    Ok(())
}

/// Schema 6 to 7: an embedded rewrite's temporary file is recorded before
/// kei creates it, so a later run can remove it once it proves the file is
/// still the one kei wrote (#1048).
fn temporary_file_receipts(tx: &Transaction<'_>) -> anyhow::Result<()> {
    if !has_column(tx, "files", "meta_temp")? {
        tx.execute_batch("ALTER TABLE files ADD COLUMN meta_temp TEXT")?;
    }
    Ok(())
}

/// Every table and index in its current form, where it is missing. Runs on
/// every open.
fn create_tables(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(SCHEMA)?;
    conn.execute_batch(FILES_TABLE)?;
    conn.execute_batch(SCHEMA_TAIL)?;
    Ok(())
}

/// Added without a schema bump, like `leftovers`: older builds name the
/// columns they read and write, so they open the file and ignore these.
/// `kei reset state` fills them (#1168). Runs on every open.
fn add_unversioned_columns(conn: &Connection) -> anyhow::Result<()> {
    for column in ["meta_fields", "meta_hash"] {
        if !has_column(conn, "imported", column)? {
            conn.execute_batch(&format!("ALTER TABLE imported ADD COLUMN {column} TEXT"))?;
        }
    }
    Ok(())
}

pub(super) fn table_exists(conn: &Connection, table: &str) -> anyhow::Result<bool> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_run_one_version_at_a_time_up_to_the_schema_version() {
        let versions: Vec<i64> = STEPS.iter().map(|step| step.version).collect();
        assert_eq!(versions, (2..=SCHEMA_VERSION).collect::<Vec<_>>());
        assert!(versions.contains(&LAST_STEP_BEFORE_TABLES));
    }
}
