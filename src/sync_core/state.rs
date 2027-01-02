//! Catalog and work queue for the sync core.
//!
//! One SQLite file holds what iCloud reported (assets, masters, albums,
//! memberships), where each zone resumes (zones), the local copies kei owes
//! (files) and a run log (runs). A zone's position is written in the same
//! transaction as the page that produced it.

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension};

mod carried_over;
mod deleted_photos;
mod metadata;
mod migrate;
mod observations;
mod open;
mod plans;
mod reports;
mod work;

#[cfg(test)]
pub(crate) use self::carried_over::LeftoverRecord;
pub(crate) use self::carried_over::{ImportedCopy, Leftover, SavedCopy};
pub(crate) use self::metadata::{MetadataBacklog, MetadataRow};
pub(crate) use self::observations::PageRecords;
pub(crate) use self::observations::{AlbumRow, BURST_KEPT, BURST_KEY, DirtyAsset, DirtyPart};
use self::open::owner_only;
pub(crate) use self::plans::{GivenUpClaim, PathKeyOwner, WantedFile};
pub(crate) use self::reports::{
    Catalog, CatalogFile, Completeness, Deletions, ImportSummary, ListedFile, RunRow, VerifyFile,
    ZoneRow, saved_copy_sample, saved_or_held_count,
};
#[cfg(test)]
pub(crate) use self::reports::{LibraryImportSummary, UnmatchedSample};
pub(crate) use self::work::{ContentCandidateRow, Granted, HeldCopies, Hold, PendingCandidateRow};

pub(crate) const SCHEMA_VERSION: i64 = 7;
/// The schema v0.30.0-beta.4 wrote, the first release with this state format.
const OLDEST_SCHEMA_VERSION: i64 = 4;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS zones (
    zone TEXT PRIMARY KEY,
    position TEXT,
    listed INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE IF NOT EXISTS assets (
    zone TEXT NOT NULL,
    name TEXT NOT NULL,
    master TEXT,
    body TEXT NOT NULL,
    deleted INTEGER NOT NULL,
    hidden INTEGER NOT NULL,
    purged INTEGER NOT NULL DEFAULT 0,
    sparse INTEGER NOT NULL DEFAULT 0,
    link_zone TEXT,
    link_name TEXT,
    dirty INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (zone, name)
) STRICT;
CREATE INDEX IF NOT EXISTS assets_by_master ON assets (zone, master);
CREATE INDEX IF NOT EXISTS assets_by_link ON assets (link_zone, link_name);
CREATE INDEX IF NOT EXISTS assets_dirty ON assets (zone) WHERE dirty = 1;
-- Added without a schema bump: they find the burst frames and merged
-- duplicates that depend on a photo, and older builds ignore them.
CREATE INDEX IF NOT EXISTS assets_by_burst ON assets (zone, json_extract(body, '$.fields.burstId.value'));
CREATE INDEX IF NOT EXISTS assets_by_remap ON assets (json_extract(body, '$.fields.remappedRef.value.recordName'));
CREATE TABLE IF NOT EXISTS masters (
    zone TEXT NOT NULL,
    name TEXT NOT NULL,
    body TEXT NOT NULL,
    purged INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (zone, name)
) STRICT;
CREATE TABLE IF NOT EXISTS albums (
    zone TEXT NOT NULL,
    name TEXT NOT NULL,
    parent TEXT,
    title TEXT,
    is_folder INTEGER NOT NULL,
    deleted INTEGER NOT NULL,
    folder TEXT,
    PRIMARY KEY (zone, name)
) STRICT;
-- Added without a schema bump: it finds the albums in a folder, and older
-- builds ignore it.
CREATE INDEX IF NOT EXISTS albums_by_parent ON albums (zone, parent);
CREATE TABLE IF NOT EXISTS memberships (
    zone TEXT NOT NULL,
    relation TEXT NOT NULL,
    album TEXT NOT NULL,
    asset TEXT NOT NULL,
    present INTEGER NOT NULL,
    PRIMARY KEY (zone, relation)
) STRICT;
CREATE INDEX IF NOT EXISTS memberships_by_asset ON memberships (zone, asset);
CREATE INDEX IF NOT EXISTS memberships_by_album ON memberships (zone, album);
CREATE TABLE IF NOT EXISTS smart_members (
    zone TEXT NOT NULL,
    folder TEXT NOT NULL,
    asset TEXT NOT NULL,
    PRIMARY KEY (zone, folder, asset)
) STRICT;
";

/// `files` as of schema 5. A copy in a primary-naming slot keeps its path
/// while the rendition that fills it changes, so `slot` is part of its key.
/// `may_replace` says whether kei may replace or rewrite the copy in place;
/// a file sync found already in place may not until the user says so.
/// `held` says why kei last kept the copy as it was instead. The state says
/// what was held back: a `modified` row with `held` set was kept from an
/// iCloud update (a new version, or an edit taking over its plain
/// filename), which leaves the backup incomplete; a `done` row with
/// `held` set only had its embedded metadata left out. `path_key` is
/// the path's [`paths::path_key`], which new paths are compared by; two
/// rows may share one, since paths already chosen never move.
/// `meta_temp` (schema 7) is the receipt for the temporary file an embedded
/// metadata rewrite writes beside the copy, recorded before it is created.
///
/// This is the current form, which a new file is created in. Changing it
/// needs a new numbered step in `migrate.rs` that brings existing files to
/// the new form. Older steps never use it: one that rebuilds `files` keeps
/// its own copy of the table as of its version.
const FILES_TABLE: &str = "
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
    may_replace INTEGER NOT NULL DEFAULT 1,
    held TEXT CHECK (held IN ('not_written', 'read_only')),
    path_key TEXT NOT NULL DEFAULT '',
    meta_temp TEXT,
    UNIQUE (zone, asset, rendition, album, slot)
) STRICT;
";

const SCHEMA_TAIL: &str = "
CREATE INDEX IF NOT EXISTS files_by_state ON files (state) WHERE wanted = 1;
CREATE INDEX IF NOT EXISTS files_owed ON files (zone, id)
    WHERE wanted = 1 AND state IN ('pending', 'adopt', 'failed');
CREATE INDEX IF NOT EXISTS files_meta_dirty ON files (zone, id)
    WHERE meta_dirty = 1 AND state = 'done' AND wanted = 1;
CREATE TABLE IF NOT EXISTS imported (
    path TEXT PRIMARY KEY,
    zone TEXT NOT NULL,
    master TEXT NOT NULL,
    rendition TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT,
    checksum TEXT NOT NULL,
    source_sha TEXT,
    meta_fields TEXT,
    meta_hash TEXT,
    may_replace INTEGER NOT NULL DEFAULT 1,
    path_key TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE INDEX IF NOT EXISTS imported_by_identity ON imported (master, rendition);
-- Added without a schema bump: older builds open the file and ignore it.
CREATE TABLE IF NOT EXISTS leftovers (
    path TEXT PRIMARY KEY,
    zone TEXT NOT NULL,
    rendition TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT
) STRICT;
CREATE TABLE IF NOT EXISTS runs (
    id INTEGER PRIMARY KEY,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    outcome TEXT,
    downloaded INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    pending INTEGER NOT NULL DEFAULT 0
) STRICT;
";

/// Where a file row stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileState {
    /// Download owed. With a recorded `sha256`, replace only if the local
    /// file still matches it.
    Pending,
    /// A file already at the path with the expected size; hash and adopt it.
    Adopt,
    Done,
    /// The last attempt failed; retried next cycle.
    Failed,
    /// The local file no longer matches what kei wrote. Left untouched.
    Modified,
}

impl FileState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Adopt => "adopt",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Modified => "modified",
        }
    }

    pub(crate) fn parse(value: &str) -> anyhow::Result<Self> {
        Ok(match value {
            "pending" => Self::Pending,
            "adopt" => Self::Adopt,
            "done" => Self::Done,
            "failed" => Self::Failed,
            "modified" => Self::Modified,
            other => anyhow::bail!("Unknown file state {other}"),
        })
    }
}

/// One local copy kei owes or has written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileRow {
    pub(crate) id: i64,
    pub(crate) zone: String,
    pub(crate) asset: String,
    pub(crate) rendition: String,
    /// Album record name, or empty for the unfiled copy.
    pub(crate) album: String,
    /// Relative to the download directory, with `/` separators.
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) checksum: String,
    pub(crate) sha256: Option<String>,
    pub(crate) source_sha: Option<String>,
    pub(crate) state: FileState,
    pub(crate) attempts: i64,
    /// Bytes kei was about to publish at this path when it last stopped.
    pub(crate) pending_sha: Option<String>,
    /// The primary-naming slot this copy fills, or empty.
    pub(crate) slot: String,
    /// The last plan still asked for this copy.
    pub(crate) wanted: bool,
    /// kei may replace or rewrite this copy in place.
    pub(crate) may_replace: bool,
    /// Receipt for a metadata rewrite's temporary file beside this copy.
    pub(crate) meta_temp: Option<String>,
    /// kei kept this copy as it was for a [`Hold`].
    pub(crate) held: bool,
}

#[derive(Clone)]
pub(crate) struct State {
    conn: Arc<Mutex<Connection>>,
    /// The folder holding the database file; `None` in memory.
    folder: Option<Arc<Path>>,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("State").finish_non_exhaustive()
    }
}

impl State {
    async fn with<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let mut conn = conn
                .lock()
                .map_err(|_poisoned| anyhow::anyhow!("Sync state lock was poisoned"))?;
            f(&mut conn)
        })
        .await?
    }

    pub(crate) async fn get_kv(&self, key: &str) -> anyhow::Result<Option<String>> {
        let key = key.to_owned();
        self.with(move |conn| {
            Ok(conn
                .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        })
        .await
    }

    pub(crate) async fn set_kv(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let (key, value) = (key.to_owned(), value.to_owned());
        self.with(move |conn| {
            conn.execute(
                "INSERT INTO kv (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [key, value],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn delete_kv(&self, key: &str) -> anyhow::Result<()> {
        let key = key.to_owned();
        self.with(move |conn| {
            conn.execute("DELETE FROM kv WHERE key = ?1", [key])?;
            Ok(())
        })
        .await
    }
}

/// Write a consistent copy of the database `conn` reads to `path`. Works on
/// a read-only connection.
pub(super) fn copy_database(conn: &Connection, path: &Path) -> anyhow::Result<()> {
    // VACUUM INTO accepts an empty file, so the copy is never readable by
    // others, even while it is written.
    owner_only(path).with_context(|| format!("Could not restrict access to {}", path.display()))?;
    conn.execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
    Ok(())
}

/// The `kv` entry that records which [`paths::PATH_KEY_VERSION`] the stored
/// path keys were computed with.
pub(super) const PATH_KEY_VERSION_KEY: &str = "path_key_version";

#[cfg(test)]
mod tests;
