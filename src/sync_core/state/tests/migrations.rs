#![cfg(test)]
// The parent already gates this module; the inner attribute also marks the
// file as test-only for `tests/branch_static.rs`, which scans `src/` files.

//! Every state database kei has written, opened by this build.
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
    schema_snapshot_v1_ee79181: "v1-ee79181" => Some("v1-ee79181"), false;
    schema_snapshot_v1_b556a9c_no_imported: "v1-b556a9c-no-imported" => Some("v1-b556a9c-no-imported"), false;
    schema_snapshot_v1_d9cb9e9: "v1-d9cb9e9" => Some("v1-d9cb9e9"), false;
    schema_snapshot_v2_a29d646: "v2-a29d646" => Some("v2-a29d646"), false;
    schema_snapshot_v3_d5af0a2: "v3-d5af0a2" => Some("v3-d5af0a2"), false;
    schema_snapshot_v3_d5af0a2_no_imported: "v3-d5af0a2-no-imported" => Some("v3-d5af0a2-no-imported"), false;
    schema_snapshot_v3_d5af0a2_stopped_at_four: "v3-d5af0a2-stopped-at-four" => Some("v3-d5af0a2-stopped-at-four"), false;
    schema_snapshot_v4_d1516aa: "v4-d1516aa" => Some("v4-d1516aa"), false;
    schema_snapshot_v4_beta4: "v4-beta4" => Some("v4-beta4"), false;
    schema_snapshot_v4_b17802f: "v4-b17802f" => Some("v4-b17802f"), false;
    schema_snapshot_v4_d25195b: "v4-d25195b" => Some("v4-d25195b"), false;
    schema_snapshot_v4_beta4_then_d25195b: "v4-beta4-then-d25195b" => Some("v4-beta4-then-d25195b"), false;
    schema_snapshot_v4_beta4_stopped_at_five: "v4-beta4-stopped-at-five" => Some("v4-beta4-stopped-at-five"), false;
    schema_snapshot_v5_b331a65: "v5-b331a65" => Some("v5-b331a65"), false;
    schema_snapshot_v6_e94bba5: "v6-e94bba5" => Some("v6-e94bba5"), false;
    schema_snapshot_v7_d12f04e: "v7-d12f04e" => Some("v7-d12f04e"), false;
    schema_snapshot_v7_beta4_then_d12f04e: "v7-beta4-then-d12f04e" => Some("v7-beta4-then-d12f04e"), false;
    schema_snapshot_newer_schema: "newer-schema" => Some("v7-d12f04e"), true;
}

/// `PRAGMA user_version` lives in the database header, which SQLite writes
/// as part of the open write transaction, so the bundled SQLite rolls it
/// back with the step it belongs to. The migration steps rely on this.
#[test]
fn user_version_rolls_back_with_its_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    let conn = Connection::open(&path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    let version = |conn: &Connection| -> i64 {
        conn.pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap()
    };

    let tx = conn.unchecked_transaction().unwrap();
    tx.execute_batch("CREATE TABLE t (x INTEGER)").unwrap();
    tx.pragma_update(None, "user_version", 5).unwrap();
    assert_eq!(version(&tx), 5);
    drop(tx);
    assert_eq!(version(&conn), 0);
    assert!(!super::super::migrate::has_column(&conn, "t", "x").unwrap());
    assert_eq!(version(&Connection::open(&path).unwrap()), 0);

    let tx = conn.unchecked_transaction().unwrap();
    tx.pragma_update(None, "user_version", 5).unwrap();
    tx.commit().unwrap();
    assert_eq!(version(&Connection::open(&path).unwrap()), 5);
}

/// An upgrade that fails in any step, before or after the step commits,
/// leaves the file at the last step that committed. The next open finishes
/// the upgrade, with the same result as an upgrade that never stopped.
#[tokio::test]
async fn an_upgrade_stopped_at_any_step_finishes_on_the_next_open() {
    use super::super::migrate::FAIL_STEP;

    // A file at schema 1 runs every step, one at schema 4 the steps after
    // the tables are created, and one whose first open stopped runs those
    // from version 0.
    for (fixture, from, first) in [
        ("v1-d9cb9e9", 1, 2),
        ("v4-beta4", 4, 5),
        ("v0-stopped-first-open", 0, 5),
    ] {
        let want = snapshot(fixture);
        for step in first..=SCHEMA_VERSION {
            for before_commit in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("a.sync.db");
                std::fs::copy(fixture_dir().join(format!("{fixture}.db")), &path).unwrap();

                FAIL_STEP.set(Some((step, before_commit)));
                let stopped = State::init(Connection::open(&path).unwrap());
                FAIL_STEP.set(None);
                let error = stopped.expect_err("the injected failure stops the open");
                assert_eq!(
                    format!("{error:#}"),
                    format!("Injected failure at schema {step}")
                );
                let left: i64 = Connection::open(&path)
                    .unwrap()
                    .pragma_query_value(None, "user_version", |row| row.get(0))
                    .unwrap();
                let finished = if before_commit { step - 1 } else { step };
                let expected = if finished < first { from } else { finished };
                assert_eq!(
                    left, expected,
                    "{fixture} stopped at {step}, {before_commit}"
                );

                State::open(&path).await.unwrap().close().await.unwrap();
                assert_eq!(
                    format!("open: ok\n{}", dump(&path)),
                    want,
                    "{fixture} stopped at {step}, before commit: {before_commit}"
                );
            }
        }
    }
}

/// kei never writes a negative version. A file with one opens as version 0
/// did before the numbered steps, instead of running the schema 1 steps on
/// tables that already have their columns.
#[tokio::test]
async fn a_negative_schema_version_opens_like_version_zero() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sync.db");
    std::fs::copy(fixture_dir().join("v7-d12f04e.db"), &path).unwrap();
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", -1)
        .unwrap();

    State::open(&path).await.unwrap().close().await.unwrap();
    let want = snapshot("v7-d12f04e");
    assert_eq!(format!("open: ok\n{}", dump(&path)), want);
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

/// The 2 to 3 step builds `files` exactly as schema 3 wrote it, not in the
/// current form: the later steps add the columns `files` has gained since.
#[test]
fn a_file_upgraded_to_schema_3_has_the_files_table_schema_3_wrote() {
    use super::super::migrate::FAIL_STEP;

    let dir = tempfile::tempdir().unwrap();
    let schema_3 = dir.path().join("schema-3.sync.db");
    std::fs::copy(fixture_dir().join("v3-d5af0a2.db"), &schema_3).unwrap();
    let written = Connection::open_with_flags(&schema_3, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let version: i64 = written
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 3, "the fixture was written at schema 3");
    let written = files_sql(&written);

    for fixture in ["v1-d9cb9e9", "v1-b556a9c-no-imported", "v2-a29d646"] {
        let path = dir.path().join(format!("{fixture}.db"));
        std::fs::copy(fixture_dir().join(format!("{fixture}.db")), &path).unwrap();

        // Stop the upgrade before the 3 to 4 step commits.
        FAIL_STEP.set(Some((4, true)));
        let stopped = State::init(Connection::open(&path).unwrap());
        FAIL_STEP.set(None);
        stopped.expect_err("the injected failure stops the open");

        let conn = Connection::open(&path).unwrap();
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 3, "{fixture}");
        assert_eq!(files_sql(&conn), written, "{fixture}");
    }
}

/// A file upgraded from any schema kei has written defines `files` as a new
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
    let mut upgraded = 0;
    for fixture in fixtures {
        let name = fixture.file_name().unwrap().to_owned();
        let path = dir.path().join(&name);
        std::fs::copy(&fixture, &path).unwrap();
        // A file this build refuses to open has its own snapshot.
        let Ok(state) = State::open(&path).await else {
            continue;
        };
        state.close().await.unwrap();
        assert_eq!(collapsed(&path), want, "{}", name.to_string_lossy());
        upgraded += 1;
    }
    assert!(upgraded >= 17, "only {upgraded} fixtures opened");
}
