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
//! its own copy of the table as of its version, never the current definition.
//! For a new column of `assets`, `masters` or `files`, decide in
//! `deleted_photos.rs` whether `kei reset state` hands it over.
//!
//! Some additions stay outside the numbered steps on purpose: the
//! `leftovers` table, `imported.meta_fields`, `imported.meta_hash` and the
//! burst indexes were added while the version was 4, so builds of that
//! version still open the file (#1168). They never raise the version.
//!
//! `tests/data/state-schema/` holds a file for every schema version a release
//! wrote, and `state/tests/migrations.rs` checks what opening each gives.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::download::paths;

use super::{
    FILES_TABLE, OLDEST_SCHEMA_VERSION, PATH_KEY_VERSION_KEY, SCHEMA, SCHEMA_TAIL, SCHEMA_VERSION,
};

/// One numbered step: takes a file at `version - 1` to `version`.
struct Step {
    version: i64,
    run: fn(&Transaction<'_>) -> anyhow::Result<()>,
}

/// Every step from [`OLDEST_SCHEMA_VERSION`] on, in order. They run after
/// [`create_tables`], so they find every table.
const STEPS: &[Step] = &[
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

const _: () = assert!(matches!(
    STEPS,
    [first, .., last]
        if first.version == OLDEST_SCHEMA_VERSION + 1 && last.version == SCHEMA_VERSION
));

/// Bring the file from `version` to [`SCHEMA_VERSION`].
pub(super) fn migrate(conn: &Connection, version: i64) -> anyhow::Result<()> {
    // Version 0 is a new file, or one whose first open stopped. Its tables
    // come from `create_tables` in their current form, or from an earlier
    // build's first open in the form of schema 4 or later.
    let from = if version == 0 {
        OLDEST_SCHEMA_VERSION
    } else {
        version
    };
    create_tables(conn)?;
    add_unversioned_columns(conn)?;
    run_steps(conn, from)?;
    fill_path_keys(conn)
}

fn run_steps(conn: &Connection, from: i64) -> anyhow::Result<()> {
    for step in STEPS.iter().filter(|step| step.version > from) {
        let tx = conn.unchecked_transaction()?;
        (step.run)(&tx)?;
        tx.pragma_update(None, "user_version", step.version)?;
        crate::kill_point::reached("schema-step-before-commit");
        tx.commit()?;
    }
    Ok(())
}

/// Schema 4 to 5: whether kei may replace or rewrite a copy in place, and
/// why it last kept one as it was. Rows from schema 4 cannot tell a file
/// sync found in place from one kei downloaded or carried over, so they keep
/// the permission they had (#1048). A carried-over copy keeps its permission
/// through `kei reset state`.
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

/// Give every copy row and carried-over copy its path key, unless the keys
/// the file holds were computed with this version of [`paths::path_key`].
/// The keys and their version are written in one transaction, so a file has
/// every key or, at schema 5 and earlier, none.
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
    if stored.as_deref() == Some(current.as_str()) {
        return Ok(());
    }
    for table in ["files", "imported"] {
        let rows = {
            let mut stmt = tx.prepare(&format!("SELECT rowid, path FROM {table}"))?;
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
