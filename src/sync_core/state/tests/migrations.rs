#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

//! The state databases kei's releases have written, opened by this build.
//!
//! Each fixture in `tests/data/state-schema/` is a SQLite file the
//! `State::init` of an earlier kei commit wrote, with rows in the columns
//! that build had; `scripts/fixtures/state_schema.py` builds them and the
//! fixture README lists them. Each test opens a copy, snapshots the result
//! (the schema version, `sqlite_master` and every row of `files`,
//! `imported`, `leftovers` and `kv`) and compares it with the checked-in
//! snapshot beside the fixture. It then opens the file again and checks that
//! nothing changed. A file kei cannot open snapshots the error instead.
//!
//! To change a snapshot on purpose, run
//! `KEI_UPDATE_STATE_SNAPSHOTS=1 cargo test --lib schema_snapshot` and review
//! the diff.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::OpenFlags;
use rusqlite::types::ValueRef;

use super::super::*;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/state-schema")
}

fn value(value: ValueRef<'_>) -> String {
    match value {
        ValueRef::Null => "NULL".to_owned(),
        ValueRef::Integer(int) => int.to_string(),
        ValueRef::Real(real) => format!("{real:?}"),
        // Debug escapes combining marks, so NFC and NFD paths differ here.
        ValueRef::Text(text) => format!("{:?}", String::from_utf8_lossy(text)),
        ValueRef::Blob(blob) => format!("blob {blob:?}"),
    }
}

/// The schema version, the schema and every row kei's upgrade can change.
fn dump(path: &Path) -> String {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut out = String::new();
    let version: i64 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    writeln!(out, "user_version {version}\nintegrity_check {integrity}").unwrap();

    // Ordered by name: page numbers and creation order are SQLite's
    // allocation detail, not part of the schema.
    writeln!(out, "\n== sqlite_master ==").unwrap();
    let mut stmt = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .unwrap();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for (kind, name, table, sql) in rows {
        writeln!(out, "{kind} {name} on {table}").unwrap();
        writeln!(out, "{}", sql.as_deref().unwrap_or("(no sql)")).unwrap();
    }

    for (table, order) in [
        ("files", "id"),
        ("imported", "path"),
        ("leftovers", "path"),
        ("kv", "key"),
    ] {
        writeln!(out, "\n== {table} ==").unwrap();
        if !super::super::migrate::has_column(&conn, table, order).unwrap() {
            writeln!(out, "(no table)").unwrap();
            continue;
        }
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY {order}"))
            .unwrap();
        let names: Vec<&str> = stmt.column_names().collect();
        writeln!(out, "{}", names.join(" | ")).unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            let values: Vec<String> = (0..columns)
                .map(|i| value(row.get_ref(i).unwrap()))
                .collect();
            writeln!(out, "{}", values.join(" | ")).unwrap();
        }
    }
    out
}

/// What opening a state file leaves: the dump after the first open, or the
/// error and whether a second open fails too.
async fn upgrade(fixture: Option<&str>, newer: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    if let Some(name) = fixture {
        std::fs::copy(fixture_dir().join(format!("{name}.db")), &path).unwrap();
    }
    if newer {
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
    }
    match State::open(&path).await {
        Ok(state) => state.close().await.unwrap(),
        Err(error) => {
            let again = match State::open(&path).await {
                Ok(_) => "ok",
                Err(_) => "failed",
            };
            return format!("open: failed: {error:#}\nopen again: {again}\n");
        }
    }
    let first = dump(&path);
    State::open(&path).await.unwrap().close().await.unwrap();
    assert_eq!(first, dump(&path), "opening the file again changed it");
    format!("open: ok\n{first}")
}

/// The checked-in snapshot `name`. A Windows checkout may turn its line
/// endings into CRLF; the dump always uses LF.
fn snapshot(name: &str) -> String {
    let file = fixture_dir().join(format!("{name}.txt"));
    std::fs::read_to_string(&file)
        .unwrap_or_else(|error| panic!("{}: {error}", file.display()))
        .replace("\r\n", "\n")
}

async fn check(name: &str, fixture: Option<&str>, newer: bool) {
    let got = upgrade(fixture, newer).await;
    let file = fixture_dir().join(format!("{name}.txt"));
    if std::env::var_os("KEI_UPDATE_STATE_SNAPSHOTS").is_some() {
        std::fs::write(&file, &got).unwrap();
        eprintln!("updated {}", file.display());
        return;
    }
    let want = snapshot(name);
    if got != want {
        let line = got
            .lines()
            .zip(want.lines())
            .position(|(got, want)| got != want)
            .unwrap_or_else(|| got.lines().count().min(want.lines().count()));
        panic!(
            "{name}: opening the state file no longer gives {}; first difference at line {}.\n\
             --- got ---\n{got}",
            file.display(),
            line + 1
        );
    }
}

macro_rules! snapshots {
    ($($test:ident: $name:literal => $fixture:expr, $newer:expr;)*) => {$(
        #[tokio::test]
        async fn $test() {
            check($name, $fixture, $newer).await;
        }
    )*};
}

snapshots! {
    schema_snapshot_new_file: "v0-new" => None, false;
    schema_snapshot_v0_stopped_first_open: "v0-stopped-first-open" => Some("v0-stopped-first-open"), false;
    schema_snapshot_v4_beta4: "v4-beta4" => Some("v4-beta4"), false;
    schema_snapshot_v7_d12f04e: "v7-d12f04e" => Some("v7-d12f04e"), false;
    schema_snapshot_v7_beta4_then_d12f04e: "v7-beta4-then-d12f04e" => Some("v7-beta4-then-d12f04e"), false;
    schema_snapshot_newer_schema: "newer-schema" => Some("v7-d12f04e"), true;
}

/// A file below the oldest schema a release wrote is refused, and stays
/// byte-identical with nothing beside it.
#[tokio::test]
async fn a_schema_no_release_wrote_is_refused_and_the_file_kept() {
    for version in [-1, OLDEST_SCHEMA_VERSION - 1] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        std::fs::copy(fixture_dir().join("v4-beta4.db"), &path).unwrap();
        let conn = Connection::open(&path).unwrap();
        // The mode kei closes a file in, so switching to WAL would show.
        conn.pragma_update(None, "journal_mode", "DELETE").unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        drop(conn);
        let before = std::fs::read(&path).unwrap();

        for _ in 0..2 {
            let error = format!("{:#}", State::open(&path).await.unwrap_err());
            assert!(
                error.contains("unreleased build of kei")
                    && error.contains(&format!("schema {version}")),
                "{error}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before, "schema {version}");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}

/// `files` as `sqlite_schema` stores it.
fn files_sql(conn: &Connection) -> String {
    conn.query_row(
        "SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'files'",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// A file upgraded from any schema a release wrote defines `files` as a new
/// file does: the same columns in the same order, types, defaults, keys,
/// `CHECK` constraints and `STRICT` mode. Only the layout of the stored text
/// differs, since SQLite splices each `ADD COLUMN` into it.
#[tokio::test]
async fn an_upgraded_files_table_matches_a_new_one() {
    let collapsed = |path: &Path| -> String {
        let sql = files_sql(&Connection::open(path).unwrap());
        sql.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let dir = tempfile::tempdir().unwrap();
    let new = dir.path().join("new.sync.db");
    State::open(&new).await.unwrap().close().await.unwrap();
    let want = collapsed(&new);

    let mut fixtures: Vec<PathBuf> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "db"))
        .collect();
    fixtures.sort();
    assert!(!fixtures.is_empty());
    for fixture in fixtures {
        let name = fixture.file_name().unwrap().to_owned();
        let path = dir.path().join(&name);
        std::fs::copy(&fixture, &path).unwrap();
        State::open(&path).await.unwrap().close().await.unwrap();
        assert_eq!(collapsed(&path), want, "{}", name.to_string_lossy());
    }
}
