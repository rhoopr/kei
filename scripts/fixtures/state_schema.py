#!/usr/bin/env python3
"""Build the state database fixtures in tests/data/state-schema/, never during tests.

Each fixture is a SQLite file written by the `State::init` of the kei commit
that wrote that schema, taken verbatim from git with its DDL constants and
helpers, so the file is what that build left on disk. Rows are then added
with the columns that build wrote. One fixture is opened again by a later
build, as a user upgrading would, and one is a first open that stopped, as a
crash would leave it.

    python3 scripts/fixtures/state_schema.py /tmp/kei-new-state-schema

The output directory must not exist. Review the new files before copying them
over tests/data/state-schema/, then refresh the snapshots with
KEI_UPDATE_STATE_SNAPSHOTS=1 only if the change is meant.
"""

import argparse
import re
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# A commit for each schema a release wrote, oldest first.
COMMITS = {
    "5a6edec": "5a6edec05dec99bb13b75431a88b622264e3ef50",  # schema 4, v0.30.0-beta.4
    "d12f04e": "d12f04e9c58c853cba572abad4a46a33e2b4143c",  # schema 7
}

CARGO_TOML = """[package]
name = "kei-state-fixtures"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
anyhow = "=1.0.103"
icu_normalizer = { version = "=2.2.0", default-features = false, features = ["compiled_data"] }
rusqlite = { version = "=0.41.1", features = ["bundled"] }

[workspace]
"""

MAIN_RS = """use std::io::Read;

use rusqlite::Connection;

{mods}

fn main() -> anyhow::Result<()> {{
    let args: Vec<String> = std::env::args().collect();
    match args[1].as_str() {{
        "init" => {{
            let conn = Connection::open(&args[3])?;
            let conn = match args[2].as_str() {{
{arms}
                other => anyhow::bail!("unknown commit {{other}}"),
            }};
            drop(conn);
        }}
        "exec" => {{
            let mut sql = String::new();
            std::io::stdin().read_to_string(&mut sql)?;
            let conn = Connection::open(&args[2])?;
            conn.execute_batch(&sql)?;
            drop(conn);
        }}
        other => anyhow::bail!("unknown command {{other}}"),
    }}
    Ok(())
}}
"""


def git_show(commit: str, path: str) -> str:
    return subprocess.run(
        ["git", "-C", str(ROOT), "show", f"{commit}:{path}"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout


def block(source: str, start: str, end: str) -> str:
    """The lines from the one starting with `start` to the next line equal to `end`."""
    lines = source.splitlines()
    for i, line in enumerate(lines):
        if line.startswith(start):
            for j in range(i, len(lines)):
                if lines[j] == end:
                    return "\n".join(lines[i : j + 1])
    raise ValueError(f"no block starting {start!r}")


def maybe_block(source: str, start: str, end: str) -> str:
    try:
        return block(source, start, end)
    except ValueError:
        return ""


def module(commit: str) -> str:
    """One commit's init, DDL and helpers, verbatim apart from the return type."""
    state = git_show(commit, "src/sync_core/state.rs")
    parts = [
        "#![allow(dead_code, unused_imports)]",
        "use rusqlite::{Connection, OptionalExtension, params};",
        re.search(
            r"^(?:pub\(crate\) )?const SCHEMA_VERSION: i64 = \d+;$", state, re.MULTILINE
        ).group(0),
    ]
    for name in ("SCHEMA", "FILES_TABLE", "SCHEMA_TAIL"):
        parts.append(maybe_block(state, f'const {name}: &str = "', '";'))
    key = re.search(
        r'^const PATH_KEY_VERSION_KEY: &str = "[^"]*";$', state, re.MULTILINE
    )
    if key:
        parts.append(key.group(0))
        source = git_show(commit, "src/download/paths.rs")
        parts.append(
            "mod paths {\n"
            + re.search(
                r"^pub\(crate\) const PATH_KEY_VERSION: i64 = \d+;$",
                source,
                re.MULTILINE,
            ).group(0)
            + "\n"
            + block(source, "pub(crate) fn path_key(", "}")
            + "\n"
            + block(source, "fn simple_fold(", "}")
            + "\n}"
        )
    for helper in ("fn table_exists(", "fn has_column(", "fn fill_path_keys("):
        parts.append(maybe_block(state, helper, "}"))
    init = block(
        state, "    fn init(conn: Connection) -> anyhow::Result<Self> {", "    }"
    )
    init = init.replace(
        "fn init(conn: Connection) -> anyhow::Result<Self> {",
        "pub fn init(conn: Connection) -> anyhow::Result<Connection> {",
    )
    init, count = re.subn(
        r"Ok\(Self \{.*?\}\)\n    \}$", "Ok(conn)\n    }", init, flags=re.DOTALL
    )
    assert count == 1, commit
    parts.append(init)
    return "\n\n".join(part for part in parts if part)


def build(work: Path) -> Path:
    (work / "src").mkdir(parents=True)
    (work / "Cargo.toml").write_text(CARGO_TOML)
    mods, arms = [], []
    for short, full in COMMITS.items():
        (work / "src" / f"v_{short}.rs").write_text(module(full) + "\n")
        mods.append(f"mod v_{short};")
        arms.append(f'                "{short}" => v_{short}::init(conn)?,')
    (work / "src" / "main.rs").write_text(
        MAIN_RS.format(mods="\n".join(mods), arms="\n".join(arms))
    )
    subprocess.run(
        ["cargo", "build", "--quiet", "--manifest-path", str(work / "Cargo.toml")],
        check=True,
    )
    return work / "target" / "debug" / "kei-state-fixtures"


# Rows the files table held, by the columns the schema had. Paths differ by
# case and Unicode form so path keys are not trivial, and the rows cover
# every state, an album copy, a live video, an unwanted copy, a failed one,
# a primary-naming slot and a retry time.
FILES_V4 = """
INSERT INTO files (id, zone, asset, rendition, album, path, size, checksum, sha256, state,
    wanted, attempts, last_error, pending_sha, pending_fields, source_sha, meta_dirty,
    meta_hash, meta_fields)
VALUES (1, 'Z', 'A1', 'original', '', '2023/IMG_0001.JPG', 1000, 'c1', 'aa', 'done', 1, 0, NULL,
            NULL, NULL, 'aa', 0, 'mh1', '["datetime"]'),
       (2, 'Z', 'A2', 'original', '', '2023/img_0001.jpg', 2000, 'c2', 'bb', 'done', 1, 0, NULL,
            'b2', '{}', 'bb', 1, NULL, NULL),
       (3, 'Z', 'A3', 'original', '', '2023/Café.JPG', 3000, 'c3', NULL, 'pending', 1, 0, NULL,
            NULL, NULL, NULL, 1, NULL, NULL),
       (4, 'Z', 'A4', 'original', 'ALB1', 'Trip/IMG_0004.HEIC', 4000, 'c4', 'dd', 'modified', 1, 0,
            NULL, NULL, NULL, 'd0', 1, NULL, NULL),
       (5, 'Z', 'A4', 'live', 'ALB1', 'Trip/IMG_0004.MOV', 5000, 'c5', NULL, 'failed', 1, 3,
            'HTTP 503', NULL, NULL, NULL, 1, NULL, NULL),
       (6, 'S', 'A6', 'original', '', 'Shared/IMG_0006.JPG', 6000, 'c6', 'ff', 'done', 0, 0, NULL,
            NULL, NULL, 'ff', 0, 'mh6', '["datetime","gps"]'),
       (7, 'Z', 'A7', 'original', '', '2023/IMG_0007.JPG', 7000, 'c7', NULL, 'adopt', 1, 0, NULL,
            NULL, NULL, NULL, 1, NULL, NULL);
UPDATE files SET retry_at = 1767225600 WHERE id = 5;
INSERT INTO files (id, zone, asset, rendition, album, slot, path, size, checksum, sha256, state,
    source_sha, meta_dirty)
VALUES (8, 'Z', 'A1', 'adjusted', '', 'still_original', '2023/IMG_0001 (1).JPG', 1100, 'c8',
            'a8', 'done', 'a8', 1);
"""

# Schema 5 added the permission to replace and the reason a copy was kept,
# and schema 7 the receipt for a metadata rewrite's temporary file.
FILES_V7 = (
    FILES_V4
    + """
UPDATE files SET may_replace = 0 WHERE id = 7;
UPDATE files SET may_replace = 0, held = 'not_written', state = 'modified' WHERE id = 2;
UPDATE files SET held = 'read_only' WHERE id = 6;
UPDATE files SET meta_temp = '{"path":"2023/.kei-metadata-1-0.kei-tmp","sha256":"t1"}' WHERE id = 1;
"""
)

IMPORTED_V4 = """
INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum)
VALUES ('2022/Café.JPG', 'Z', 'M10', 'original', 10, 'e1', 'c10'),
       ('2022/IMG_0011.MOV', 'Z', 'M11', 'live', 11, NULL, 'c11'),
       ('Old/IMG_0012.JPG', 'S', 'M12', 'original', 12, 'e3', 'c12');
UPDATE imported SET source_sha = 'e1' WHERE path = '2022/Café.JPG';
"""

# Added at schema 4 without a bump (#1168).
IMPORTED_META = """
UPDATE imported SET meta_fields = '["description"]', meta_hash = 'imh' WHERE master = 'M12';
"""

IMPORTED_V7 = (
    IMPORTED_V4
    + IMPORTED_META
    + "UPDATE imported SET may_replace = 0 WHERE master = 'M11';\n"
)

# Added at schema 4 without a bump.
LEFTOVERS = """
INSERT INTO leftovers (path, zone, rendition, size, sha256)
VALUES ('Old/stray.JPG', 'Z', 'original', 13, 'f1');
"""

OTHER_ROWS = """
INSERT INTO kv (key, value) VALUES ('planning_fingerprint', 'fp1');
INSERT INTO zones (zone, position, listed) VALUES ('Z', 'pos1', 1);
"""


def fixtures(tool: Path, out: Path) -> None:
    def init(commit: str, db: Path) -> None:
        subprocess.run([str(tool), "init", commit, str(db)], check=True)

    def execute(db: Path, sql: str) -> None:
        subprocess.run([str(tool), "exec", str(db)], input=sql, text=True, check=True)

    def make(name: str, commit: str, sql: str) -> Path:
        db = out / f"{name}.db"
        init(commit, db)
        execute(db, OTHER_ROWS + sql)
        return db

    # A file a first open never finished: the tables of schema 7 without
    # its files table, at version 0.
    partial = out / "v0-stopped-first-open.db"
    schema7 = block(
        git_show(COMMITS["d12f04e"], "src/sync_core/state.rs"),
        'const SCHEMA: &str = "',
        '";',
    )
    execute(
        partial,
        "PRAGMA journal_mode = WAL;" + schema7.split('"', 1)[1].rsplit('"', 1)[0],
    )

    make("v4-beta4", "5a6edec", FILES_V4 + IMPORTED_V4)
    # A schema 7 build fills path keys when it opens the file.
    init("d12f04e", make("v7-d12f04e", "d12f04e", FILES_V7 + IMPORTED_V7 + LEFTOVERS))
    # beta.4's file upgraded by v0.30.0's schema, as most users' files were.
    db = make("v7-beta4-then-d12f04e", "5a6edec", FILES_V4 + IMPORTED_V4)
    init("d12f04e", db)
    execute(
        db,
        IMPORTED_META
        + LEFTOVERS
        + """
UPDATE files SET may_replace = 0, held = 'not_written', state = 'modified' WHERE id = 2;
UPDATE files SET meta_temp = '{"path":"2023/.kei-metadata-1-0.kei-tmp","sha256":"t1"}' WHERE id = 1;
UPDATE imported SET may_replace = 0 WHERE master = 'M11';
""",
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as work:
        tool = build(Path(work) / "gen")
        fixtures(tool, args.output)


if __name__ == "__main__":
    main()
