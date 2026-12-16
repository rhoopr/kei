//! Catalog and work queue for the sync core.
//!
//! One SQLite file holds what iCloud reported (assets, masters, albums,
//! memberships), where each zone resumes (zones), the local copies kei owes
//! (files) and a run log (runs). A zone's position is written in the same
//! transaction as the page that produced it.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};

use crate::download::paths;
use crate::icloud::photos::enc::decode_stored_entry;
use crate::icloud::photos::feed::Observation;

pub(crate) const SCHEMA_VERSION: i64 = 7;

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
DROP INDEX IF EXISTS imported_by_asset;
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

/// `files` rows that hold their path only because sync or an unfinished
/// `kei import-existing` found a file with the copy's name and size there:
/// kei may not replace the file, and has not downloaded the copy's bytes.
/// A copy kei downloaded, carried over from an earlier release or was
/// handed by the user is not one.
const FOUND_FILE_CLAIM: &str = "files.may_replace = 0 AND files.source_sha IS NULL
    AND (files.state = 'adopt' OR files.sha256 IS NOT NULL)";

/// A copy whose claim to a file found in place is given up: its row moves
/// from the file's path to a name of its own and is owed there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GivenUpClaim {
    pub(crate) id: i64,
    pub(crate) from: String,
    pub(crate) to: String,
}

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

/// Why kei kept a copy as it was instead of replacing it with a new version
/// or rewriting it in place. The user has to act before kei will.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// Sync found the file already at its path; kei did not write it.
    /// `kei import-existing` or `kei reconcile --confirm-damage` hands it
    /// to kei.
    NotWritten,
    /// The file is read-only. Making it writable hands it back.
    ReadOnly,
}

impl Hold {
    const fn as_str(self) -> &'static str {
        match self {
            Self::NotWritten => "not_written",
            Self::ReadOnly => "read_only",
        }
    }

    fn parse(value: &str) -> anyhow::Result<Self> {
        Ok(match value {
            "not_written" => Self::NotWritten,
            "read_only" => Self::ReadOnly,
            other => anyhow::bail!("Unknown hold {other}"),
        })
    }
}

/// What `kei import-existing` handed to kei.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Granted {
    /// Copies an earlier sync found in place that kei may now replace or
    /// rewrite.
    pub(crate) copies: u64,
    /// Of those, copies kept as they were that the next sync updates.
    pub(crate) released: u64,
}

/// Wanted copies kept as they were, by [`Hold`]: "not written by kei;
/// needs you" and "read-only; needs you".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct HeldCopies {
    pub(crate) not_written_by_kei: u64,
    pub(crate) read_only: u64,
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

/// A saved copy whose metadata the metadata pass checks.
#[derive(Debug, Clone)]
pub(crate) struct MetadataRow {
    pub(crate) id: i64,
    pub(crate) asset: String,
    pub(crate) rendition: String,
    pub(crate) path: String,
    pub(crate) sha256: Option<String>,
    pub(crate) pending_sha: Option<String>,
    /// The bytes kei downloaded, before any metadata write.
    pub(crate) source_sha: Option<String>,
    pub(crate) meta_hash: Option<String>,
    /// JSON of the embedded fields kei owns in this file.
    pub(crate) meta_fields: Option<String>,
    pub(crate) asset_body: String,
    pub(crate) master_body: Option<String>,
    /// Titles of the albums the photo is in.
    pub(crate) albums: Vec<String>,
    /// kei may rewrite this copy in place.
    pub(crate) may_replace: bool,
    /// Receipt for a metadata rewrite's temporary file beside this copy.
    pub(crate) meta_temp: Option<String>,
}

/// A copy the planner wants for one asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WantedFile {
    pub(crate) rendition: String,
    pub(crate) album: String,
    /// The primary-naming slot this copy fills, or empty.
    pub(crate) slot: String,
    /// The existing row the planner matched; `None` creates a row.
    pub(crate) row: Option<i64>,
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) checksum: String,
    /// The path already holds a file of this size that kei does not track.
    pub(crate) adopt: bool,
    /// A saved copy that was not wanted comes back, and its file is no
    /// longer at its path; it is owed again.
    pub(crate) missing: bool,
    /// A copy recorded by the previous engine that this row takes over.
    pub(crate) imported: Option<ImportedCopy>,
    /// A copy of a photo deleted in iCloud, kept on record: its new row is
    /// created not wanted, so nothing is downloaded for it.
    pub(crate) kept: bool,
}

/// A verified local copy carried over from the previous engine's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportedCopy {
    pub(crate) path: String,
    pub(crate) zone: String,
    /// The photo identity the previous engine recorded: its asset record
    /// name, or for older rows its master record name.
    pub(crate) master: String,
    pub(crate) rendition: String,
    pub(crate) size: u64,
    pub(crate) sha256: Option<String>,
    pub(crate) checksum: String,
    /// The previous state proved these are the bytes it downloaded, as
    /// opposed to bytes a metadata write may have changed since.
    pub(crate) source_sha: Option<String>,
    /// The embedded values kei wrote into these bytes, and the payload hash
    /// they came from. Only `kei reset state` carries them; an upgrade
    /// starts without.
    pub(crate) meta_fields: Option<String>,
    pub(crate) meta_hash: Option<String>,
    /// kei may replace or rewrite the copy in place. A previous release's
    /// copies may; `kei reset state` carries what the copy's row said.
    pub(crate) may_replace: bool,
}

// CONTRACT: UNKNOWN_PROVIDER_IDENTITY_REMAINS_PENDING
/// SQL that holds while the photo of the carried-over copy `table` names
/// still waits to be planned: its asset is marked, not a Shared Library
/// stand-in and not purged. A photo without its master record stays marked
/// until the master arrives, so its carried-over copy must outlast the
/// upgrade's cleanup. As in [`State::imported_copies`], the zone is not
/// compared and the copy may name the asset or its master.
fn photo_waits(table: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM assets a
             LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
             WHERE a.dirty = 1 AND a.sparse = 0 AND a.purged = 0
               AND COALESCE(m.purged, 0) = 0
               AND {table}.master IN (a.name, a.master))"
    )
}

/// `imported` columns in the order [`imported_from_row`] reads them.
const IMPORTED_COLUMNS: &str = "path, zone, master, rendition, size, sha256, checksum, source_sha, meta_fields, meta_hash, may_replace";

/// The `iCloud` checksum a carried-over copy gets when its row was owed or
/// locally modified. iCloud never sends an empty checksum, so the takeover
/// leaves the copy owed with its recorded bytes, as it was.
pub(crate) const OWED_CHECKSUM: &str = "";

fn imported_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ImportedCopy> {
    let size: i64 = row.get(4)?;
    Ok(ImportedCopy {
        path: row.get(0)?,
        zone: row.get(1)?,
        master: row.get(2)?,
        rendition: row.get(3)?,
        size: u64::try_from(size).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                4,
                rusqlite::types::Type::Integer,
                Box::new(error),
            )
        })?,
        sha256: row.get(5)?,
        checksum: row.get(6)?,
        source_sha: row.get(7)?,
        meta_fields: row.get(8)?,
        meta_hash: row.get(9)?,
        may_replace: row.get::<_, i64>(10)? != 0,
    })
}

/// Read access to the catalog during [`State::read_catalog`].
pub(crate) struct Catalog<'c> {
    conn: &'c Connection,
}

impl Catalog<'_> {
    /// Photos deleted in iCloud, or purged since, with when iCloud says
    /// each was deleted, if it says. Shared Library stand-ins are left out.
    pub(crate) fn deletions(&self) -> anyhow::Result<Vec<Deletion>> {
        deletions(self.conn)
    }

    /// Every file row, ordered by path, handed to `visit` one at a time. An
    /// error from `visit` stops the scan and is returned.
    pub(crate) fn each_file(
        &self,
        visit: impl FnMut(CatalogFile) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        each_catalog_file(self.conn, visit)
    }

    /// Every album's name, deleted albums included, as `(zone, record name,
    /// title)`. An album iCloud has not named yet is left out.
    pub(crate) fn album_titles(&self) -> anyhow::Result<Vec<(String, String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT zone, name, title FROM albums WHERE title IS NOT NULL")?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every carried-over copy no row has taken over, ordered by path,
    /// handed to `visit` one at a time. An error from `visit` stops the scan
    /// and is returned.
    pub(crate) fn each_imported(
        &self,
        mut visit: impl FnMut(ImportedCopy) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {IMPORTED_COLUMNS} FROM imported ORDER BY path"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            visit(imported_from_row(row)?)?;
        }
        Ok(())
    }
}

/// Every file row, ordered by path (the `path` unique index, so no sort),
/// with `$extra` columns after the first 15. The importer fields come from
/// the photo record, then its master. The capture and added dates are the
/// photo record's alone. [`listed_file`] reads the first 15 columns.
macro_rules! file_query {
    ($extra:literal) => {
        concat!(
            "SELECT f.path, f.zone, f.asset, f.rendition, f.album, f.size, f.sha256, f.state,
                 f.wanted, f.last_error, f.held IS NOT NULL,
                 CAST(COALESCE(json_extract(a.body, '$.fields.importedByDisplayNameEnc'),
                          json_extract(m.body, '$.fields.importedByDisplayNameEnc')) AS TEXT),
                 CAST(COALESCE(json_extract(a.body, '$.fields.importedByBundleIdentifierEnc'),
                          json_extract(m.body, '$.fields.importedByBundleIdentifierEnc')) AS TEXT),
                 json_extract(a.body, '$.fields.assetDate.value'),
                 json_extract(a.body, '$.fields.addedDate.value')",
            $extra,
            "
             FROM files f
             LEFT JOIN assets a ON a.zone = f.zone AND a.name = f.asset
             LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
             ORDER BY f.path"
        )
    };
}

/// [`file_query`] for [`ListedFile`] alone.
const FILE_QUERY: &str = file_query!("");
/// [`file_query`] with what [`catalog_file`] adds: the downloaded bytes'
/// checksum and the stored records, which [`FILE_QUERY`] leaves out so
/// other listings do not read every photo's records.
const CATALOG_FILE_QUERY: &str = file_query!(", f.source_sha, a.body, m.body");

/// Every file row, ordered by path, handed to `visit` one at a time.
fn each_file(
    conn: &Connection,
    mut visit: impl FnMut(ListedFile) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(FILE_QUERY)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        visit(listed_file(row)?)?;
    }
    Ok(())
}

fn listed_file(row: &rusqlite::Row<'_>) -> anyhow::Result<ListedFile> {
    Ok(ListedFile {
        path: row.get(0)?,
        zone: row.get(1)?,
        asset: row.get(2)?,
        rendition: row.get(3)?,
        album: row.get(4)?,
        size: u64::try_from(row.get::<_, i64>(5)?)?,
        sha256: row.get(6)?,
        state: FileState::parse(&row.get::<_, String>(7)?)?.as_str(),
        wanted: row.get::<_, i64>(8)? != 0,
        last_error: row.get(9)?,
        held: row.get(10)?,
        imported_by_name: decode_stored_entry(row.get(11)?),
        imported_by_bundle_id: decode_stored_entry(row.get(12)?),
        created_at: stored_date(row, 13),
        added_at: stored_date(row, 14),
    })
}

/// Every file row with what `kei manifest` adds to it, ordered by path.
fn each_catalog_file(
    conn: &Connection,
    mut visit: impl FnMut(CatalogFile) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(CATALOG_FILE_QUERY)?;
    // As the planner finds a photo's albums: its own memberships and those
    // of the Shared Library stand-ins linked to it.
    let mut albums = conn.prepare(
        "SELECT DISTINCT al.title FROM memberships ms
         JOIN albums al ON al.zone = ms.zone AND al.name = ms.album
         WHERE ms.present = 1 AND al.deleted = 0 AND al.is_folder = 0
           AND al.title IS NOT NULL AND (
             (ms.zone = ?1 AND ms.asset = ?2)
             OR (ms.zone, ms.asset) IN
                 (SELECT zone, name FROM assets WHERE link_zone = ?1 AND link_name = ?2))
         ORDER BY al.title",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        visit(catalog_file(row, &mut albums)?)?;
    }
    Ok(())
}

fn catalog_file(
    row: &rusqlite::Row<'_>,
    albums: &mut rusqlite::Statement<'_>,
) -> anyhow::Result<CatalogFile> {
    let file = listed_file(row)?;
    let albums = albums
        .query_map(params![file.zone, file.asset], |r| r.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(CatalogFile {
        source_sha: row.get(15)?,
        asset_body: row.get(16)?,
        master_body: row.get(17)?,
        albums,
        file,
    })
}

/// A date iCloud stores in milliseconds, read from column `idx` of a query.
/// A missing value, or a value of another type, is no date.
fn stored_date(row: &rusqlite::Row<'_>, idx: usize) -> Option<crate::dates::Timestamp> {
    row.get::<_, Option<f64>>(idx)
        .ok()
        .flatten()
        .and_then(crate::icloud::photos::asset::f64_to_millis_datetime)
}

fn deletions(conn: &Connection) -> anyhow::Result<Vec<Deletion>> {
    // A master is named only when no photo still in iCloud uses it.
    let mut stmt = conn.prepare(
        "SELECT a.zone, a.name,
                CASE WHEN COALESCE(m.purged, 0) = 1 OR NOT EXISTS (
                    SELECT 1 FROM assets o
                    WHERE o.zone = a.zone AND o.master = a.master AND o.sparse = 0
                      AND o.deleted = 0 AND o.purged = 0)
                THEN a.master END,
                json_extract(a.body, '$.fields.dateExpunged.value')
         FROM assets a LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
         WHERE a.sparse = 0
           AND (a.deleted = 1 OR a.purged = 1 OR COALESCE(m.purged, 0) = 1)",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(Deletion {
                zone: row.get(0)?,
                name: row.get(1)?,
                master: row.get(2)?,
                deleted_at: stored_date(row, 3),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// A row of the leftover list as stored, carried as is into the new state
/// by `kei reset state`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftoverRecord {
    pub(crate) path: String,
    pub(crate) zone: String,
    pub(crate) rendition: String,
    pub(crate) size: u64,
    pub(crate) sha256: Option<String>,
}

/// A leftover file given back to the photo deleted in iCloud it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftoverLink {
    /// The photo's zone, which the new row is recorded under.
    pub(crate) zone: String,
    pub(crate) asset: String,
    pub(crate) file: WantedFile,
    /// The album whose folder the copy is in, as `(zone, album, folder)`.
    pub(crate) folder: Option<(String, String, Vec<String>)>,
}

/// A photo deleted in iCloud, for exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Deletion {
    pub(crate) zone: String,
    pub(crate) name: String,
    /// The photo's master record name, when no photo still in iCloud uses
    /// that master.
    pub(crate) master: Option<String>,
    /// iCloud's `dateExpunged`, when the record carries one.
    pub(crate) deleted_at: Option<crate::dates::Timestamp>,
}

/// A file the previous release saved that no copy took over after the
/// upgrade, or a metadata rewrite's temporary file kei kept because it
/// could not prove the file was its own (#1296). It stays on disk; kei no
/// longer tracks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Leftover {
    /// Relative to the download directory, with `/` separators.
    pub(crate) path: String,
    pub(crate) size: u64,
    /// A metadata rewrite's temporary file, not a previous release's copy.
    pub(crate) temporary: bool,
}

/// The rendition the leftover list records for a metadata rewrite's
/// temporary file kei kept (#1296). No photo has it, so such a leftover is
/// never given back to a photo.
pub(crate) const LEFT_TEMP_RENDITION: &str = "metadata-temp";

/// An asset whose wanted copies must be recomputed.
#[derive(Debug, Clone)]
pub(crate) struct DirtyAsset {
    pub(crate) name: String,
    pub(crate) asset_body: String,
    pub(crate) master_body: Option<String>,
    pub(crate) deleted: bool,
    pub(crate) hidden: bool,
    pub(crate) purged: bool,
    /// A personal-library stand-in for a photo in the Shared Library.
    pub(crate) sparse: bool,
    /// Present album memberships as `(album zone, album)`, including those of
    /// personal-library stand-ins that link to this photo.
    pub(crate) albums: Vec<(String, String)>,
    /// Queried smart folders that contain this photo.
    pub(crate) smart: Vec<String>,
    /// The record is a merged duplicate or a burst frame, which the Photos
    /// app may fold into another photo; see [`FOLDABLE`].
    pub(crate) foldable: bool,
}

/// SQL over `assets a`: the record names another photo it was merged into
/// (`remappedRef`) or belongs to a burst (`burstId`). Whether the Photos app
/// shows it is then up to iCloud's library index, not the record alone.
const FOLDABLE: &str = "(json_extract(a.body, '$.fields.remappedRef.value') IS NOT NULL
     OR json_extract(a.body, '$.fields.burstId.value') IS NOT NULL)";

/// SQL over `assets a`: a [`FOLDABLE`] record that is neither hidden, deleted,
/// purged nor a stand-in, so only iCloud's library view decides whether the
/// Photos app shows it.
const FOLD_CANDIDATE: &str = "(a.deleted = 0 AND a.hidden = 0 AND a.purged = 0 AND a.sparse = 0
     AND (json_extract(a.body, '$.fields.remappedRef.value') IS NOT NULL
         OR json_extract(a.body, '$.fields.burstId.value') IS NOT NULL))";

/// SQL over `assets a`: the record is planned and has a wanted copy, so the
/// photo it holds is saved.
const SAVED: &str = "(a.dirty = 0 AND EXISTS (SELECT 1 FROM files f
     WHERE f.zone = a.zone AND f.asset = a.name AND f.wanted = 1))";

/// Which marked assets [`State::dirty_assets_in`] returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirtyPart {
    /// Every asset except fold candidates (see [`FOLD_CANDIDATE`]).
    Ordinary,
    /// Only fold candidates: live merged duplicates and burst frames.
    Foldable,
}

/// The saved records that hold the photo a merged duplicate or burst frame
/// stands for. Only records planned this cycle or earlier and not waiting to
/// be planned again count.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FoldCovers {
    /// Saved frames of the same burst, other than the record itself.
    pub(crate) frames: Vec<String>,
    /// The record `remappedRef` names, when it is saved: `Some(true)` when
    /// that record is itself a merged duplicate or burst frame.
    pub(crate) target: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AlbumRow {
    pub(crate) zone: String,
    pub(crate) name: String,
    pub(crate) parent: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) is_folder: bool,
    pub(crate) deleted: bool,
    /// Path components fixed when the album's first copy is planned.
    pub(crate) folder: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Completeness {
    pub(crate) done: u64,
    pub(crate) pending: u64,
    pub(crate) failed: u64,
    pub(crate) modified: u64,
    /// Copies kept from an iCloud update (a new version, or an edit taking
    /// over the plain filename) for a [`Hold`] (`state = 'modified'`
    /// with `held` set); they need the user and leave the backup
    /// incomplete. A saved copy held only from a metadata rewrite stays
    /// `done` and is not counted here.
    pub(crate) needs_you: u64,
    /// Bytes iCloud reports for the copies in each count above, in order.
    pub(crate) bytes: [u64; 5],
}

/// Metadata writes still due on saved copies, from durable state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct MetadataBacklog {
    /// Retried by the next metadata pass.
    pub(crate) owed: u64,
    /// The writer refused the file's layout; needs the user.
    pub(crate) refused: u64,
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

    /// Saved position for a zone, or `None` when a full listing is owed.
    pub(crate) async fn position(&self, zone: &str) -> anyhow::Result<Option<String>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT position FROM zones WHERE zone = ?1",
                    [zone],
                    |row| row.get::<_, Option<String>>(0),
                )
                .optional()?
                .flatten())
        })
        .await
    }

    /// Forget a zone's position so the next cycle runs a full listing.
    /// Catalog rows and files stay; the listing re-observes them.
    pub(crate) async fn reset_position(&self, zone: &str) -> anyhow::Result<()> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            conn.execute(
                "INSERT INTO zones (zone, position, listed) VALUES (?1, NULL, 0)
                 ON CONFLICT (zone) DO UPDATE SET position = NULL, listed = 0",
                [zone],
            )?;
            Ok(())
        })
        .await
    }

    /// Live albums of `zone` the catalog holds without a name.
    pub(crate) async fn unnamed_albums(&self, zone: &str) -> anyhow::Result<u64> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM albums WHERE zone = ?1 AND title IS NULL AND deleted = 0",
                [zone],
                |row| row.get(0),
            )?;
            Ok(u64::try_from(count)?)
        })
        .await
    }

    /// Forget a zone's position so it is listed again from the start. The
    /// zone stays listed, so planning carries on with what is recorded.
    pub(crate) async fn relist(&self, zone: &str) -> anyhow::Result<()> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            conn.execute("UPDATE zones SET position = NULL WHERE zone = ?1", [zone])?;
            Ok(())
        })
        .await
    }

    /// Store one page's observations and the position after it, atomically.
    // CONTRACT: POSITION_COMMITS_WITH_OBSERVATIONS
    // The zone position moves only in the transaction that records the page
    // it covers; downloads stay owed rows that survive a restart.
    pub(crate) async fn commit_page(
        &self,
        zone: &str,
        observations: Vec<Observation>,
        position: String,
        caught_up: bool,
    ) -> anyhow::Result<()> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let tx = conn.transaction()?;
            for observation in observations {
                apply_observation(&tx, &zone, observation)?;
            }
            tx.execute(
                "INSERT INTO zones (zone, position, listed) VALUES (?1, ?2, ?3)
                 ON CONFLICT (zone) DO UPDATE SET position = excluded.position,
                     listed = MAX(zones.listed, excluded.listed)",
                params![zone, position, i64::from(caught_up)],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Mark every asset for re-planning, for example after a config change.
    pub(crate) async fn mark_all_dirty(&self) -> anyhow::Result<()> {
        self.with(|conn| {
            conn.execute("UPDATE assets SET dirty = 1", [])?;
            Ok(())
        })
        .await
    }

    /// Every album the catalog knows, across zones.
    pub(crate) async fn albums(&self) -> anyhow::Result<Vec<AlbumRow>> {
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT zone, name, parent, title, is_folder, deleted, folder FROM albums",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)? != 0,
                        row.get::<_, i64>(5)? != 0,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(zone, name, parent, title, is_folder, deleted, folder)| {
                    Ok(AlbumRow {
                        zone,
                        name,
                        parent,
                        title,
                        is_folder,
                        deleted,
                        folder: folder
                            .map(|folder| serde_json::from_str(&folder))
                            .transpose()
                            .context("Corrupt stored album folder")?,
                    })
                })
                .collect()
        })
        .await
    }

    /// Replace a queried smart folder's members in a zone, marking photos
    /// that joined or left it for planning.
    pub(crate) async fn replace_smart_members(
        &self,
        zone: &str,
        folder: &str,
        members: std::collections::HashSet<String>,
    ) -> anyhow::Result<()> {
        let (zone, folder) = (zone.to_owned(), folder.to_owned());
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let previous: std::collections::HashSet<String> = tx
                .prepare("SELECT asset FROM smart_members WHERE zone = ?1 AND folder = ?2")?
                .query_map(params![zone, folder], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            for asset in previous.symmetric_difference(&members) {
                tx.execute(
                    "UPDATE assets SET dirty = 1 WHERE zone = ?1 AND name = ?2",
                    params![zone, asset],
                )?;
            }
            tx.execute(
                "DELETE FROM smart_members WHERE zone = ?1 AND folder = ?2",
                params![zone, folder],
            )?;
            for asset in &members {
                tx.execute(
                    "INSERT INTO smart_members (zone, folder, asset) VALUES (?1, ?2, ?3)",
                    params![zone, folder, asset],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Fix an album's folder the first time a copy is planned into it.
    pub(crate) async fn fix_album_folder(
        &self,
        zone: &str,
        album: &str,
        folder: &[String],
    ) -> anyhow::Result<()> {
        let (zone, album, folder) = (
            zone.to_owned(),
            album.to_owned(),
            serde_json::to_string(folder)?,
        );
        self.with(move |conn| {
            conn.execute(
                "UPDATE albums SET folder = ?3 WHERE zone = ?1 AND name = ?2 AND folder IS NULL",
                params![zone, album, folder],
            )?;
            Ok(())
        })
        .await
    }

    /// Assets awaiting planning after `after`, in name order.
    #[cfg(test)]
    pub(crate) async fn dirty_assets(
        &self,
        zone: &str,
        after: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<DirtyAsset>> {
        self.dirty_assets_in(zone, after, limit, None).await
    }

    /// [`Self::dirty_assets`], limited to one [`DirtyPart`] when given.
    pub(crate) async fn dirty_assets_in(
        &self,
        zone: &str,
        after: &str,
        limit: usize,
        part: Option<DirtyPart>,
    ) -> anyhow::Result<Vec<DirtyAsset>> {
        let filter = match part {
            None => "a.dirty = 1".to_owned(),
            Some(DirtyPart::Ordinary) => format!("a.dirty = 1 AND NOT {FOLD_CANDIDATE}"),
            Some(DirtyPart::Foldable) => format!("a.dirty = 1 AND {FOLD_CANDIDATE}"),
        };
        self.assets_where(zone, after, limit, filter).await
    }

    /// Photos deleted in iCloud, or purged since, after `after` in name
    /// order. Shared Library stand-ins are left out.
    pub(crate) async fn gone_assets(
        &self,
        zone: &str,
        after: &str,
        limit: usize,
    ) -> anyhow::Result<Vec<DirtyAsset>> {
        self.assets_where(
            zone,
            after,
            limit,
            "a.sparse = 0 AND (a.deleted = 1 OR a.purged = 1 OR COALESCE(m.purged, 0) = 1)"
                .to_owned(),
        )
        .await
    }

    async fn assets_where(
        &self,
        zone: &str,
        after: &str,
        limit: usize,
        filter: String,
    ) -> anyhow::Result<Vec<DirtyAsset>> {
        let (zone, after) = (zone.to_owned(), after.to_owned());
        self.with(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT a.name, a.body, m.body, a.deleted, a.hidden,
                        a.purged OR COALESCE(m.purged, 0), a.sparse, {FOLDABLE}
                 FROM assets a LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
                 WHERE a.zone = ?1 AND {filter} AND a.name > ?2 ORDER BY a.name LIMIT ?3"
            ))?;
            // Several stand-ins for one shared photo, or several relation
            // records, can put the photo in the same album more than once.
            let mut albums = conn.prepare(
                "SELECT DISTINCT ms.zone, ms.album FROM memberships ms
                 WHERE ms.present = 1 AND (
                     (ms.zone = ?1 AND ms.asset = ?2)
                     OR (ms.zone, ms.asset) IN
                         (SELECT zone, name FROM assets WHERE link_zone = ?1 AND link_name = ?2))
                 ORDER BY ms.zone, ms.album",
            )?;
            let mut smart = conn.prepare(
                "SELECT folder FROM smart_members WHERE zone = ?1 AND asset = ?2 ORDER BY folder",
            )?;
            let rows = stmt
                .query_map(params![zone, after, i64::try_from(limit)?], |row| {
                    Ok(DirtyAsset {
                        name: row.get(0)?,
                        asset_body: row.get(1)?,
                        master_body: row.get(2)?,
                        deleted: row.get::<_, i64>(3)? != 0,
                        hidden: row.get::<_, i64>(4)? != 0,
                        purged: row.get::<_, i64>(5)? != 0,
                        sparse: row.get::<_, i64>(6)? != 0,
                        albums: Vec::new(),
                        smart: Vec::new(),
                        foldable: row.get::<_, i64>(7)? != 0,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|mut asset| {
                    asset.albums = albums
                        .query_map(params![zone, asset.name], |row| {
                            Ok((row.get(0)?, row.get(1)?))
                        })?
                        .collect::<Result<_, _>>()?;
                    asset.smart = smart
                        .query_map(params![zone, asset.name], |row| row.get(0))?
                        .collect::<Result<_, _>>()?;
                    Ok(asset)
                })
                .collect()
        })
        .await
    }

    /// Whether a marked photo in `zone` that the library may show waits for
    /// planning and is [`FOLDABLE`], so planning needs iCloud's library view.
    pub(crate) async fn foldable_waiting(&self, zone: &str) -> anyhow::Result<bool> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            Ok(conn.query_row(
                &format!(
                    "SELECT EXISTS (SELECT 1 FROM assets a WHERE a.zone = ?1 AND a.dirty = 1
                     AND {FOLD_CANDIDATE})"
                ),
                [zone],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
    }

    /// Mark every photo deleted in iCloud, or purged since, for planning, so
    /// one planned before kei kept their carried-over copies keeps them.
    pub(crate) async fn mark_gone_dirty(&self) -> anyhow::Result<u64> {
        self.with(|conn| {
            let marked = conn.execute(
                "UPDATE assets AS a SET dirty = 1
                 WHERE a.sparse = 0 AND (a.deleted = 1 OR a.purged = 1 OR EXISTS
                     (SELECT 1 FROM masters m WHERE m.zone = a.zone AND m.name = a.master
                      AND m.purged = 1))",
                [],
            )?;
            Ok(u64::try_from(marked)?)
        })
        .await
    }

    /// Mark every [`FOLDABLE`] photo for planning, so copies planned before
    /// kei checked the library view are planned again.
    pub(crate) async fn mark_foldable_dirty(&self) -> anyhow::Result<u64> {
        self.with(|conn| {
            let marked = conn.execute(
                &format!("UPDATE assets AS a SET dirty = 1 WHERE {FOLDABLE}"),
                [],
            )?;
            Ok(u64::try_from(marked)?)
        })
        .await
    }

    /// The saved records that hold the photo `name` in `zone` stands for:
    /// other frames of `burst`, and the record `remap` names as
    /// `(zone, name)`.
    pub(crate) async fn fold_covers(
        &self,
        zone: &str,
        name: &str,
        burst: Option<String>,
        remap: Option<(String, String)>,
    ) -> anyhow::Result<FoldCovers> {
        let (zone, name) = (zone.to_owned(), name.to_owned());
        self.with(move |conn| {
            let mut covers = FoldCovers::default();
            if let Some(burst) = burst {
                let mut stmt = conn.prepare(&format!(
                    "SELECT a.name FROM assets a
                     WHERE a.zone = ?1 AND json_extract(a.body, '$.fields.burstId.value') = ?2
                     AND a.name <> ?3 AND {SAVED} ORDER BY a.name"
                ))?;
                covers.frames = stmt
                    .query_map(params![zone, burst, name], |row| row.get(0))?
                    .collect::<Result<_, _>>()?;
            }
            if let Some((target_zone, target)) = remap {
                covers.target = conn
                    .query_row(
                        &format!(
                            "SELECT {FOLDABLE} FROM assets a
                             WHERE a.zone = ?1 AND a.name = ?2 AND {SAVED}"
                        ),
                        params![target_zone, target],
                        |row| row.get::<_, bool>(0),
                    )
                    .optional()?;
            }
            Ok(covers)
        })
        .await
    }

    /// Whether a zone has finished a full listing since its last reset.
    pub(crate) async fn listed(&self, zone: &str) -> anyhow::Result<bool> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            Ok(conn
                .query_row("SELECT listed FROM zones WHERE zone = ?1", [zone], |row| {
                    row.get::<_, i64>(0)
                })
                .optional()?
                .is_some_and(|listed| listed != 0))
        })
        .await
    }

    /// Master record names for assets, as the catalog last saw them.
    pub(crate) async fn masters_of(
        &self,
        zone: &str,
        assets: Vec<String>,
    ) -> anyhow::Result<std::collections::HashMap<String, String>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let mut stmt =
                conn.prepare("SELECT master FROM assets WHERE zone = ?1 AND name = ?2")?;
            let mut out = std::collections::HashMap::new();
            for asset in assets {
                if let Some(Some(master)) = stmt
                    .query_row(params![zone, asset], |row| row.get::<_, Option<String>>(0))
                    .optional()?
                {
                    out.insert(asset, master);
                }
            }
            Ok(out)
        })
        .await
    }

    /// Whether a copy row, or a carried-over copy not yet taken over, holds
    /// a path whose [`paths::path_key`] is `key`.
    pub(crate) async fn path_key_taken(&self, key: &str) -> anyhow::Result<bool> {
        let key = key.to_owned();
        self.with(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM files WHERE path_key = ?1)
                     OR EXISTS (SELECT 1 FROM imported WHERE path_key = ?1)",
                [key],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// Whether another photo's copy with this `size` and a different iCloud
    /// `checksum` has one of the names a collision at `path` gives:
    /// `<stem>-<anything><extension>`. Two photos that left the file at
    /// `path` alone have such rows, so a photo that plans `path` later finds
    /// them here.
    ///
    /// Reads the range of `path`'s unique index that holds those names, so
    /// it costs the same in a small and a large library.
    pub(crate) async fn same_size_copy_beside(
        &self,
        path: &str,
        size: u64,
        checksum: &str,
        zone: &str,
        asset: &str,
    ) -> anyhow::Result<bool> {
        // As `paths::insert_suffix` splits it. `.` is the character after
        // `-`, so the names run from `<stem>-` up to `<stem>.`.
        let (stem, extension) = path.split_at(path.rfind('.').unwrap_or(path.len()));
        let (from, to) = (format!("{stem}-"), format!("{stem}."));
        let extension = extension.to_owned();
        let (checksum, zone, asset) = (checksum.to_owned(), zone.to_owned(), asset.to_owned());
        self.with(move |conn| {
            let mut statement = conn.prepare_cached(
                "SELECT path FROM files
                 WHERE path >= ?1 AND path < ?2 AND size = ?3 AND checksum != ?4
                     AND NOT (zone = ?5 AND asset = ?6)",
            )?;
            let mut rows = statement.query(params![
                from,
                to,
                i64::try_from(size)?,
                checksum,
                zone,
                asset
            ])?;
            while let Some(row) = rows.next()? {
                if row.get::<_, String>(0)?.ends_with(&extension) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
        .await
    }

    /// Another photo's copy that holds `path` only because a file with its
    /// name and size was found there (see [`FOUND_FILE_CLAIM`]), when that
    /// photo has this `size` and a different iCloud `checksum`: the file
    /// could be either photo's. Returns the row and its photo's master
    /// record name, or its asset record name while the master is unknown.
    pub(crate) async fn found_file_claim(
        &self,
        path: &str,
        size: u64,
        checksum: &str,
        zone: &str,
        asset: &str,
    ) -> anyhow::Result<Option<(i64, String)>> {
        let (path, checksum) = (path.to_owned(), checksum.to_owned());
        let (zone, asset) = (zone.to_owned(), asset.to_owned());
        self.with(move |conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT files.id, COALESCE(assets.master, files.asset) FROM files
                         LEFT JOIN assets
                             ON assets.zone = files.zone AND assets.name = files.asset
                         WHERE files.path = ?1 AND files.size = ?2 AND files.checksum != ?3
                             AND NOT (files.zone = ?4 AND files.asset = ?5)
                             AND {FOUND_FILE_CLAIM}"
                    ),
                    params![path, i64::try_from(size)?, checksum, zone, asset],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?)
        })
        .await
    }

    pub(crate) async fn files_for_asset(
        &self,
        zone: &str,
        asset: &str,
    ) -> anyhow::Result<Vec<FileRow>> {
        let (zone, asset) = (zone.to_owned(), asset.to_owned());
        self.with(move |conn| {
            let mut stmt =
                conn.prepare(&format!("{FILE_COLUMNS} WHERE zone = ?1 AND asset = ?2"))?;
            let rows = stmt
                .query_map(params![zone, asset], file_row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter().collect()
        })
        .await
    }

    /// Apply the planner's wanted copies for one asset and clear its dirty
    /// mark. Existing paths never change. A new version of a done copy
    /// becomes pending with its recorded hash, so it is replaced only if
    /// the local file is untouched. Copies no longer wanted stay on disk.
    #[cfg(test)]
    pub(crate) async fn apply_plan(
        &self,
        zone: &str,
        asset: &str,
        wanted: Vec<WantedFile>,
    ) -> anyhow::Result<()> {
        self.apply_plans(
            zone,
            vec![(asset.to_owned(), wanted, false)],
            true,
            Vec::new(),
        )
        .await
    }

    /// [`Self::apply_plan`] for several assets in one transaction. An asset
    /// whose flag is set keeps its dirty mark, so it is planned again next
    /// cycle.
    ///
    /// `stand_in` says whether the planned records can stand in for merged
    /// duplicates and burst frames: a record the library view leaves out
    /// never does. A record that was saved and afterwards is not saved, or
    /// cannot stand in, marks the records left out because of it; a record
    /// that starts being saved and can stand in marks the saved records it
    /// may now stand in for. Either way they are planned again.
    ///
    /// `given_up` moves, in the same transaction, the copies whose claim to
    /// a file found in place another photo in `plans` contested; see
    /// [`GivenUpClaim`].
    pub(crate) async fn apply_plans(
        &self,
        zone: &str,
        plans: Vec<(String, Vec<WantedFile>, bool)>,
        stand_in: bool,
        given_up: Vec<GivenUpClaim>,
    ) -> anyhow::Result<()> {
        if plans.is_empty() && given_up.is_empty() {
            return Ok(());
        }
        let zone = zone.to_owned();
        self.with(move |conn| {
            let tx = conn.transaction()?;
            for claim in given_up {
                // The file at `from` is not touched. The row forgets the
                // bytes it recorded there and is owed at its own name, like
                // a copy planned for a download.
                tx.execute(
                    &format!(
                        "UPDATE files SET path = ?2, path_key = ?3, state = 'pending',
                             sha256 = NULL, pending_sha = NULL, pending_fields = NULL,
                             last_error = NULL, attempts = 0, retry_at = NULL,
                             meta_dirty = 1, meta_hash = NULL, meta_fields = NULL,
                             may_replace = 1, held = NULL
                         WHERE id = ?1 AND path = ?4 AND {FOUND_FILE_CLAIM}"
                    ),
                    params![claim.id, claim.to, paths::path_key(&claim.to), claim.from],
                )?;
            }
            for (asset, wanted, again) in plans {
                apply_one(&tx, &zone, &asset, wanted, again, stand_in)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Wanted copies of `zone` that still need work.
    pub(crate) async fn owed(&self, zone: &str) -> anyhow::Result<u64> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM files WHERE zone = ?1 AND wanted = 1
                 AND state IN ('pending', 'adopt', 'failed')",
                [zone],
                |row| row.get(0),
            )?;
            Ok(u64::try_from(count)?)
        })
        .await
    }

    /// Wanted copies that still need work, in id order after `after`.
    // CONTRACT: FAILED_COPY_NEVER_BLOCKS_OTHERS
    // Failed copies whose retry time has come share one id-ordered queue
    // with new work, and the drain reads it page by page to the end, so a
    // backlog of failures never holds up other copies in a cycle.
    pub(crate) async fn work(
        &self,
        zone: &str,
        after: i64,
        limit: usize,
    ) -> anyhow::Result<Vec<FileRow>> {
        let zone = zone.to_owned();
        let now = crate::dates::now_unix_seconds();
        self.with(move |conn| {
            // A failed copy waits until its retry time.
            let mut stmt = conn.prepare(&format!(
                "{FILE_COLUMNS} WHERE zone = ?1 AND wanted = 1 AND id > ?2
                 AND (state IN ('pending', 'adopt')
                      OR (state = 'failed' AND (retry_at IS NULL OR retry_at <= ?4)))
                 ORDER BY id LIMIT ?3"
            ))?;
            let rows = stmt
                .query_map(params![zone, after, i64::try_from(limit)?, now], file_row)?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter().collect()
        })
        .await
    }

    /// Update a row whose expected version changed since it was planned.
    pub(crate) async fn refresh_version(
        &self,
        id: i64,
        size: u64,
        checksum: &str,
    ) -> anyhow::Result<()> {
        let checksum = checksum.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET size = ?2, checksum = ?3 WHERE id = ?1",
                params![id, i64::try_from(size)?, checksum],
            )?;
            Ok(())
        })
        .await
    }

    // CONTRACT: RESTART_RESUMES_OWED_WORK
    // A copy stops being owed only here, after its file was verified,
    // published and its folder synced. Until then its row stays pending or
    // failed, so a stopped or killed run leaves the work for the next one.
    pub(crate) async fn mark_done(&self, id: i64, sha256: &str) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'done', sha256 = ?2, source_sha = ?2, last_error = NULL,
                     pending_sha = NULL, pending_fields = NULL,
                     meta_dirty = 1, meta_hash = NULL, meta_fields = NULL,
                     may_replace = 1, held = NULL
                 WHERE id = ?1",
                params![id, sha256],
            )?;
            Ok(())
        })
        .await
    }

    /// Take ownership of a file kei found already in place. Its bytes are
    /// recorded, but not as bytes kei downloaded: kei cannot tell where
    /// they came from. `grant` lets kei replace or rewrite it later, as
    /// `kei import-existing` does; otherwise the copy keeps the permission
    /// its row was planned with.
    pub(crate) async fn mark_adopted(
        &self,
        id: i64,
        sha256: &str,
        grant: bool,
    ) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'done', sha256 = ?2, source_sha = NULL, last_error = NULL,
                     pending_sha = NULL, pending_fields = NULL,
                     meta_dirty = 1, meta_hash = NULL, meta_fields = NULL,
                     may_replace = CASE WHEN ?3 THEN 1 ELSE may_replace END, held = NULL
                 WHERE id = ?1",
                params![id, sha256, grant],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn mark_modified(&self, id: i64) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'modified', last_error = NULL, held = NULL WHERE id = ?1",
                [id],
            )?;
            Ok(())
        })
        .await
    }

    /// Keep a copy owed a new version as it is, for `hold`. Like a locally
    /// modified copy it leaves the work queue, so nothing is downloaded for
    /// it until the user acts; see [`Hold`].
    pub(crate) async fn hold(&self, id: i64, hold: Hold) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'modified', last_error = NULL, held = ?2 WHERE id = ?1",
                params![id, hold.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    /// Record that the metadata pass left a saved copy's media as it is for
    /// `hold`. `marker` stands in for the payload kei did not embed, so the
    /// pass does not retry it until the values or the hold change.
    pub(crate) async fn hold_metadata(
        &self,
        id: i64,
        hold: Hold,
        marker: &str,
    ) -> anyhow::Result<()> {
        let marker = marker.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET held = ?2, meta_hash = ?3, meta_dirty = 0 WHERE id = ?1",
                params![id, hold.as_str(), marker],
            )?;
            Ok(())
        })
        .await
    }

    /// Wanted copies of `zone` kept as they were, as
    /// `(id, relative path, why)`.
    pub(crate) async fn held(&self, zone: &str) -> anyhow::Result<Vec<(i64, String, Hold)>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, path, held FROM files
                 WHERE zone = ?1 AND held IS NOT NULL AND wanted = 1 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([zone], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?))
                })?
                .collect::<Result<Vec<(i64, String, String)>, _>>()?;
            rows.into_iter()
                .map(|(id, path, held)| Ok((id, path, Hold::parse(&held)?)))
                .collect()
        })
        .await
    }

    /// The reason a copy was kept no longer applies: a copy owed a new
    /// version is owed again, and a saved copy's metadata is checked again.
    /// Either is still replaced only while it holds the bytes kei recorded.
    pub(crate) async fn release_hold(&self, id: i64) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET
                     state = CASE WHEN state = 'modified' THEN 'pending' ELSE state END,
                     meta_dirty = 1, held = NULL
                 WHERE id = ?1 AND held IS NOT NULL",
                [id],
            )?;
            Ok(())
        })
        .await
    }

    /// Wanted copies of `zone` that kei may replace, marked locally modified
    /// for no other reason, as `(id, relative path, recorded SHA-256)`. A
    /// copy kei did not write is handed over only by the user (#1048).
    pub(crate) async fn locally_modified(
        &self,
        zone: &str,
    ) -> anyhow::Result<Vec<(i64, String, String)>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, path, sha256 FROM files
                 WHERE zone = ?1 AND state = 'modified' AND held IS NULL
                     AND sha256 IS NOT NULL AND wanted = 1 AND may_replace = 1
                 ORDER BY id",
            )?;
            let rows = stmt
                .query_map([zone], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }

    /// A locally modified copy holds the bytes kei recorded again: owe it
    /// again, as [`State::release_hold`] does, so the next drain saves the
    /// current version and the metadata pass checks it. Only while the row
    /// still records `sha256`. It is still replaced only while the file
    /// holds those bytes.
    pub(crate) async fn release_restored(&self, id: i64, sha256: &str) -> anyhow::Result<bool> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            let changed = conn.execute(
                "UPDATE files SET state = 'pending', meta_dirty = 1
                 WHERE id = ?1 AND state = 'modified' AND held IS NULL AND sha256 = ?2
                     AND may_replace = 1",
                params![id, sha256],
            )?;
            Ok(changed == 1)
        })
        .await
    }

    /// `kei import-existing`: the user hands kei the selected copies of
    /// `zones` that sync found in place, so kei may replace or rewrite them
    /// from now on. A copy kept from a new version for that reason is owed
    /// again, and one whose metadata was left alone is checked again. Copies
    /// no longer selected, and locally modified ones, are left as they are;
    /// `kei reconcile --confirm-damage` hands over one of those.
    pub(crate) async fn grant_replacement(&self, zones: Vec<String>) -> anyhow::Result<Granted> {
        self.with(move |conn| {
            const GRANTABLE: &str = "zone = ?1 AND may_replace = 0 AND sha256 IS NOT NULL
                 AND wanted = 1
                 AND (state IN ('done', 'pending', 'failed')
                      OR (state = 'modified' AND held = 'not_written'))";
            let tx = conn.transaction()?;
            let mut out = Granted::default();
            for zone in zones {
                let released: i64 = tx.query_row(
                    &format!(
                        "SELECT COUNT(*) FROM files WHERE {GRANTABLE} AND held = 'not_written'"
                    ),
                    [&zone],
                    |row| row.get(0),
                )?;
                let copies = tx.execute(
                    &format!(
                        "UPDATE files SET may_replace = 1,
                             state = CASE WHEN state = 'modified' THEN 'pending' ELSE state END,
                             meta_dirty = CASE WHEN held = 'not_written' THEN 1 ELSE meta_dirty END,
                             held = NULL
                         WHERE {GRANTABLE}"
                    ),
                    [&zone],
                )?;
                out.copies += u64::try_from(copies)?;
                out.released += u64::try_from(released)?;
            }
            tx.commit()?;
            Ok(out)
        })
        .await
    }

    /// Saved copies, and copies kept as they were for a [`Hold`]: the
    /// wanted copies whose file kei expects at their path, ordered by path.
    pub(crate) async fn copies_to_look_for(&self) -> anyhow::Result<Vec<SavedCopy>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT path, size, sha256,
                     state = 'done' AND sha256 IS NOT NULL AND sha256 IS source_sha
                 FROM files WHERE {SAVED_OR_HELD} ORDER BY path"
            ))?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (path, size, sha256, downloaded) = row?;
                out.push(SavedCopy {
                    path,
                    size: u64::try_from(size)?,
                    sha256,
                    downloaded,
                });
            }
            Ok(out)
        })
        .await
    }

    /// Wanted copies kept as they were, by reason.
    pub(crate) async fn held_copies(&self) -> anyhow::Result<HeldCopies> {
        self.with(|conn| {
            let mut out = HeldCopies::default();
            let mut stmt = conn.prepare(
                "SELECT held, COUNT(*) FROM files
                 WHERE wanted = 1 AND held IS NOT NULL GROUP BY held",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (held, count) = row?;
                let count = u64::try_from(count)?;
                match held.as_str() {
                    "not_written" => out.not_written_by_kei += count,
                    _ => out.read_only += count,
                }
            }
            Ok(out)
        })
        .await
    }

    /// Record a failed attempt. The copy is retried on the next cycles at
    /// first, then less often; see [`retry_delay`].
    pub(crate) async fn mark_failed(&self, id: i64, error: &str) -> anyhow::Result<()> {
        let error = error.to_owned();
        let now = crate::dates::now_unix_seconds();
        self.with(move |conn| {
            let attempts: i64 = conn.query_row(
                "SELECT attempts + 1 FROM files WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            conn.execute(
                "UPDATE files SET state = 'failed', attempts = ?3, last_error = ?2, retry_at = ?4
                 WHERE id = ?1",
                params![id, error, attempts, now + retry_delay(attempts)],
            )?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn mark_pending(&self, id: i64) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute("UPDATE files SET state = 'pending' WHERE id = ?1", [id])?;
            Ok(())
        })
        .await
    }

    /// Record why an owed copy could not start, without counting a failure.
    pub(crate) async fn note_waiting(&self, id: i64, reason: &str) -> anyhow::Result<()> {
        let reason = reason.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET last_error = ?2 WHERE id = ?1",
                params![id, reason],
            )?;
            Ok(())
        })
        .await
    }

    /// Store carried-over copies. Existing rows with the same path are kept.
    pub(crate) async fn insert_imported(&self, copies: Vec<ImportedCopy>) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut inserted = 0u64;
            for copy in copies {
                inserted += u64::try_from(tx.execute(
                    &format!(
                        "INSERT OR IGNORE INTO imported ({IMPORTED_COLUMNS}, path_key)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
                    ),
                    params![
                        copy.path,
                        copy.zone,
                        copy.master,
                        copy.rendition,
                        i64::try_from(copy.size)?,
                        copy.sha256,
                        copy.checksum,
                        copy.source_sha,
                        copy.meta_fields,
                        copy.meta_hash,
                        i64::from(copy.may_replace),
                        paths::path_key(&copy.path)
                    ],
                )?)?;
            }
            tx.commit()?;
            Ok(inserted)
        })
        .await
    }

    /// The carried-over copies a new row could take over, best first: the
    /// one at `path`, then those of the same photo and rendition in the same
    /// folder. A path or folder spelled differently only by case or Unicode
    /// form (the same [`paths::path_key`]) counts too, after an exact match.
    /// Last come those in `other_days`, the folders the date template gives
    /// the photo at another UTC offset. Ties go to path order. Paths already
    /// owned by a file row are never offered.
    ///
    /// Every candidate is returned because the old state may have recorded a
    /// photo under several names whose files are not all still there
    /// (#1307); the caller takes the first one it can.
    ///
    /// The previous engine keyed a copy by the photo's asset record name, or
    /// for older rows its master record name, so `ids` names both.
    pub(crate) async fn imported_copies(
        &self,
        ids: [&str; 2],
        rendition: &str,
        path: &str,
        other_days: Vec<String>,
    ) -> anyhow::Result<Vec<ImportedCopy>> {
        let (ids, rendition, path) = (
            ids.map(ToOwned::to_owned),
            rendition.to_owned(),
            path.to_owned(),
        );
        self.with(move |conn| {
            let parent_of = |path: &str| -> String {
                path.rsplit_once('/')
                    .map_or("", |(parent, _)| parent)
                    .to_owned()
            };
            let parent = parent_of(&path);
            let (key, parent_key) = (paths::path_key(&path), paths::path_key(&parent));
            let name = path.rsplit('/').next().unwrap_or_default().to_owned();
            let day_keys: Vec<String> = other_days.iter().map(|dir| paths::path_key(dir)).collect();
            // Only a copy of this photo and rendition is taken over. The
            // recorded zone may differ, at the planned path or under an older
            // name: schemas without a library column recorded every copy
            // under the primary one, and some releases recorded a Shared
            // Library copy under the zone it was planned from.
            let mut stmt = conn.prepare(&format!(
                "SELECT {IMPORTED_COLUMNS} FROM imported i
                 WHERE NOT EXISTS (SELECT 1 FROM files f WHERE f.path = i.path)
                   AND i.master IN (?1, ?2) AND i.rendition = ?3
                 ORDER BY i.path"
            ))?;
            let rows = stmt
                .query_map(params![ids[0], ids[1], rendition], imported_from_row)?
                .collect::<Result<Vec<_>, _>>()?;
            // Best first: the planned path, then its key, then the same
            // folder, then the folder's key, then a folder the date template
            // gives the photo at another UTC offset, under the planned name
            // first; ties keep the query's path order.
            let mut ranked: Vec<(u8, ImportedCopy)> = Vec::new();
            for copy in rows {
                let copy_parent = parent_of(&copy.path);
                let rank = if copy.path == path {
                    0
                } else if paths::path_key(&copy.path) == key {
                    1
                } else if copy_parent == parent {
                    2
                } else if paths::path_key(&copy_parent) == parent_key {
                    3
                } else if day_keys.contains(&paths::path_key(&copy_parent)) {
                    if copy.path.rsplit('/').next() == Some(name.as_str()) {
                        4
                    } else {
                        5
                    }
                } else {
                    continue;
                };
                ranked.push((rank, copy));
            }
            ranked.sort_by_key(|(rank, _)| *rank);
            Ok(ranked.into_iter().map(|(_, copy)| copy).collect())
        })
        .await
    }

    /// End the takeover of carried-over copies. Those no row took over whose
    /// file is still on disk (`on_disk`) are kept as leftovers for `status`
    /// to report; the rest are dropped. Files stay on disk either way.
    /// A copy whose photo is still waiting to be planned, for example for
    /// its master record, stays carried over so planning takes it over once
    /// the photo can be placed. Returns the number of leftovers recorded.
    pub(crate) async fn retire_imported(&self, on_disk: Vec<String>) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut kept = 0u64;
            {
                let mut keep = tx.prepare(&format!(
                    "INSERT OR IGNORE INTO leftovers (path, zone, rendition, size, sha256)
                     SELECT path, zone, rendition, size, sha256 FROM imported i
                     WHERE i.path = ?1
                       AND NOT EXISTS (SELECT 1 FROM files f WHERE f.path = i.path)
                       AND NOT {}",
                    photo_waits("i")
                ))?;
                for path in &on_disk {
                    kept += u64::try_from(keep.execute([path])?)?;
                }
            }
            tx.execute(
                &format!("DELETE FROM imported WHERE NOT {}", photo_waits("imported")),
                [],
            )?;
            tx.commit()?;
            Ok(kept)
        })
        .await
    }

    /// Files the previous release saved that this one did not take over,
    /// and metadata rewrites' temporary files kei kept, leaving out any
    /// whose path a copy row has claimed since.
    pub(crate) async fn list_leftovers(&self) -> anyhow::Result<Vec<Leftover>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT path, size, rendition = ?1 FROM leftovers l
                 WHERE NOT EXISTS (SELECT 1 FROM files f WHERE f.path = l.path)
                 ORDER BY path",
            )?;
            let rows = stmt
                .query_map([LEFT_TEMP_RENDITION], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(path, size, temporary)| {
                    Ok(Leftover {
                        path,
                        size: u64::try_from(size)?,
                        temporary,
                    })
                })
                .collect()
        })
        .await
    }

    /// Record `path`, a metadata rewrite's temporary file beside the copy
    /// `id` that kei keeps because it cannot prove the file is its own, in
    /// the leftover list, so `status` reports it (#1296). With
    /// `forget_receipt`, the copy's temporary-file receipt is forgotten in
    /// the same transaction, so the file is never left unrecorded. The
    /// file itself is not touched.
    pub(crate) async fn record_left_temp(
        &self,
        id: i64,
        path: String,
        size: u64,
        forget_receipt: bool,
    ) -> anyhow::Result<()> {
        let size = i64::try_from(size)?;
        self.with(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO leftovers (path, zone, rendition, size, sha256)
                 SELECT ?2, zone, ?3, ?4, NULL FROM files WHERE id = ?1
                 ON CONFLICT (path) DO UPDATE SET zone = excluded.zone,
                     rendition = excluded.rendition, size = excluded.size, sha256 = NULL",
                params![id, path, LEFT_TEMP_RENDITION, size],
            )?;
            if forget_receipt {
                tx.execute("UPDATE files SET meta_temp = NULL WHERE id = ?1", [id])?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    /// Every copy whose bytes kei recorded, as a carried-over copy for new
    /// state to take over (#1168). A saved copy keeps its checksum, so it is
    /// saved again if iCloud still serves that version. An owed, failed or
    /// locally modified copy gets [`OWED_CHECKSUM`], so it comes back owed
    /// with its recorded bytes: a new version replaces it only while it
    /// still holds them, and is otherwise kept and marked locally modified.
    pub(crate) async fn saved_copies(&self) -> anyhow::Result<Vec<ImportedCopy>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT path, zone, asset, rendition, size, sha256,
                     CASE WHEN state = 'done' THEN checksum ELSE ?1 END,
                     source_sha, meta_fields, meta_hash, may_replace
                 FROM files
                 WHERE sha256 IS NOT NULL AND state IN ('done', 'pending', 'failed', 'modified')
                 ORDER BY path",
            )?;
            let rows = stmt
                .query_map([OWED_CHECKSUM], imported_from_row)?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }

    /// Copies with a publication receipt: kei was replacing the file, for a
    /// download or a metadata write, and had not recorded the result. As
    /// `(id, path, receipt SHA-256)`.
    pub(crate) async fn receipts(&self) -> anyhow::Result<Vec<(i64, String, String)>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, path, pending_sha FROM files WHERE pending_sha IS NOT NULL ORDER BY path",
            )?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }

    /// Copies with a receipt for a metadata rewrite's temporary file, as
    /// `(id, path, receipt, recorded SHA-256)`.
    pub(crate) async fn temp_receipts(
        &self,
    ) -> anyhow::Result<Vec<(i64, String, String, Option<String>)>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, path, meta_temp, sha256 FROM files WHERE meta_temp IS NOT NULL ORDER BY path",
            )?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }

    /// The leftover list as stored, leaving out any path a copy row has
    /// claimed since: that file is the copy's, not a leftover.
    pub(crate) async fn leftover_records(&self) -> anyhow::Result<Vec<LeftoverRecord>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT path, zone, rendition, size, sha256 FROM leftovers l
                 WHERE NOT EXISTS (SELECT 1 FROM files f WHERE f.path = l.path)
                 ORDER BY path",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(path, zone, rendition, size, sha256)| {
                    Ok(LeftoverRecord {
                        path,
                        zone,
                        rendition,
                        size: u64::try_from(size)?,
                        sha256,
                    })
                })
                .collect()
        })
        .await
    }

    /// Add rows to the leftover list. Existing rows with the same path are
    /// kept. Returns the number added.
    pub(crate) async fn insert_leftovers(
        &self,
        leftovers: Vec<LeftoverRecord>,
    ) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut inserted = 0u64;
            for leftover in leftovers {
                inserted += u64::try_from(tx.execute(
                    "INSERT OR IGNORE INTO leftovers (path, zone, rendition, size, sha256)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        leftover.path,
                        leftover.zone,
                        leftover.rendition,
                        i64::try_from(leftover.size)?,
                        leftover.sha256
                    ],
                )?)?;
            }
            tx.commit()?;
            Ok(inserted)
        })
        .await
    }

    /// The leftovers no row has claimed, as path to recorded rendition and
    /// size. The zone a leftover recorded is left out: older releases could
    /// record a copy under another zone than its photo's (#1146). Temporary
    /// metadata files kei kept belong to no photo, so they are left out and
    /// never start the search for deleted photos (#1296).
    pub(crate) async fn unclaimed_leftovers(
        &self,
    ) -> anyhow::Result<std::collections::HashMap<String, (String, u64)>> {
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT path, rendition, size FROM leftovers l
                 WHERE rendition != ?1
                   AND NOT EXISTS (SELECT 1 FROM files f WHERE f.path = l.path)",
            )?;
            let rows = stmt
                .query_map([LEFT_TEMP_RENDITION], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            rows.into_iter()
                .map(|(path, rendition, size)| Ok((path, (rendition, u64::try_from(size)?))))
                .collect()
        })
        .await
    }

    /// Give leftover files back to the photos deleted in iCloud they belong
    /// to, as copies that are not wanted, and set `done_key`, in one
    /// transaction. A link is skipped when its leftover changed or went, or
    /// when its path or its copy already has a row. A linked copy waits to
    /// be hashed: only its path and size were matched. An album's folder is
    /// fixed only for a link that is made. Returns the links made per zone.
    // Sync never deletes: only the leftover record of a linked file goes;
    // the file stays where it is.
    pub(crate) async fn link_leftovers(
        &self,
        links: Vec<LeftoverLink>,
        done_key: &str,
    ) -> anyhow::Result<std::collections::HashMap<String, u64>> {
        let done_key = done_key.to_owned();
        let links = links
            .into_iter()
            .map(|link| {
                let folder = link
                    .folder
                    .map(|(zone, album, folder)| {
                        anyhow::Ok((zone, album, serde_json::to_string(&folder)?))
                    })
                    .transpose()?;
                anyhow::Ok((link.zone, link.asset, link.file, folder))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut linked = std::collections::HashMap::new();
            for (zone, asset, file, folder) in links {
                let size = i64::try_from(file.size)?;
                let present: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM leftovers
                         WHERE path = ?1 AND rendition = ?2 AND size = ?3)",
                    params![file.path, file.rendition, size],
                    |row| row.get(0),
                )?;
                let claimed: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM files WHERE path = ?1
                         OR (zone = ?2 AND asset = ?3 AND rendition = ?4 AND album = ?5 AND slot = ?6))",
                    params![file.path, zone, asset, file.rendition, file.album, file.slot],
                    |row| row.get(0),
                )?;
                if !present || claimed {
                    continue;
                }
                tx.execute(
                    "INSERT INTO files (zone, asset, rendition, album, slot, path, size, checksum, state, wanted, path_key)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)",
                    params![
                        zone,
                        asset,
                        file.rendition,
                        file.album,
                        file.slot,
                        file.path,
                        size,
                        file.checksum,
                        FileState::Adopt.as_str(),
                        paths::path_key(&file.path)
                    ],
                )?;
                if let Some((album_zone, album, folder)) = folder {
                    tx.execute(
                        "UPDATE albums SET folder = ?3
                         WHERE zone = ?1 AND name = ?2 AND folder IS NULL",
                        params![album_zone, album, folder],
                    )?;
                }
                tx.execute("DELETE FROM leftovers WHERE path = ?1", [&file.path])?;
                *linked.entry(zone).or_insert(0u64) += 1;
            }
            tx.execute(
                "INSERT INTO kv (key, value) VALUES (?1, '1')
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [&done_key],
            )?;
            tx.commit()?;
            Ok(linked)
        })
        .await
    }

    /// Forget the leftover list. The files stay on disk.
    pub(crate) async fn forget_leftovers(&self) -> anyhow::Result<u64> {
        self.with(|conn| Ok(u64::try_from(conn.execute("DELETE FROM leftovers", [])?)?))
            .await
    }

    /// Whether any carried-over copy still waits to be taken over.
    pub(crate) async fn has_imported(&self) -> anyhow::Result<bool> {
        self.with(|conn| {
            Ok(conn
                .query_row("SELECT 1 FROM imported LIMIT 1", [], |_| Ok(()))
                .optional()?
                .is_some())
        })
        .await
    }

    /// Paths of the carried-over copies of an album's present members,
    /// including Shared Library photos placed through a stand-in.
    pub(crate) async fn imported_paths_for_album(
        &self,
        zone: &str,
        album: &str,
    ) -> anyhow::Result<Vec<String>> {
        let (zone, album) = (zone.to_owned(), album.to_owned());
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT i.path FROM memberships m
                 JOIN assets a ON a.zone = m.zone AND a.name = m.asset
                 LEFT JOIN assets l ON l.zone = a.link_zone AND l.name = a.link_name
                 JOIN imported i ON i.master IN (a.name, a.master, l.name, l.master)
                 WHERE m.zone = ?1 AND m.album = ?2 AND m.present = 1",
            )?;
            let paths = stmt
                .query_map(params![zone, album], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            Ok(paths)
        })
        .await
    }

    /// Personal-library stand-ins whose Shared Library photo no selected
    /// zone covers, whose photos are not saved, and stand-ins whose link kei
    /// could not read, so which library holds their photo is unknown:
    /// `(uncovered, unlinked)`.
    pub(crate) async fn uncovered_stand_ins(
        &self,
        zones: Vec<String>,
    ) -> anyhow::Result<(u64, u64)> {
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT link_zone, COUNT(*) FROM assets
                 WHERE sparse = 1 AND deleted = 0 AND hidden = 0 AND purged = 0
                 GROUP BY link_zone",
            )?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, Option<String>>(0)?, row.get::<_, i64>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let (mut uncovered, mut unlinked) = (0u64, 0u64);
            for (zone, count) in rows {
                match zone {
                    None => unlinked += u64::try_from(count)?,
                    Some(zone) if !zones.contains(&zone) => uncovered += u64::try_from(count)?,
                    Some(_) => {}
                }
            }
            Ok((uncovered, unlinked))
        })
        .await
    }

    /// Carried-over copies that no planned copy took over, recorded under a
    /// zone outside `zones`, whose photo is not in those zones' catalog:
    /// `(path, size)`. A copy of a photo the selected libraries hold is left
    /// out even when it is untaken, since the recorded zone is not reliable
    /// (schemas without a library column recorded every copy under the
    /// primary one).
    pub(crate) async fn untaken_outside(
        &self,
        zones: Vec<String>,
    ) -> anyhow::Result<Vec<(String, u64)>> {
        self.with(move |conn| {
            let mut stmt =
                conn.prepare("SELECT path, zone, master, size FROM imported ORDER BY path")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut known = conn.prepare(
                "SELECT 1 FROM assets WHERE zone = ?1 AND name = ?2
                 UNION ALL SELECT 1 FROM assets WHERE zone = ?1 AND master = ?2
                 LIMIT 1",
            )?;
            let mut outside = Vec::new();
            for (path, zone, master, size) in rows {
                if zones.contains(&zone) {
                    continue;
                }
                let mut in_catalog = false;
                for selected in &zones {
                    if known.exists(params![selected, master])? {
                        in_catalog = true;
                        break;
                    }
                }
                if !in_catalog {
                    outside.push((path, u64::try_from(size)?));
                }
            }
            Ok(outside)
        })
        .await
    }

    pub(crate) async fn completeness(&self) -> anyhow::Result<Completeness> {
        self.with(|conn| {
            let mut out = Completeness::default();
            let mut stmt = conn.prepare(
                // A copy kept from a new version for a hold needs the user;
                // it is not counted as locally modified.
                "SELECT CASE WHEN state = 'modified' AND held IS NOT NULL
                             THEN 'needs_you' ELSE state END,
                        COUNT(*), TOTAL(size)
                 FROM files WHERE wanted = 1 GROUP BY 1",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, f64>(2)?,
                ))
            })?;
            for row in rows {
                let (state, count, bytes) = row?;
                let count = u64::try_from(count)?;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "TOTAL of non-negative integer sizes; a metric, not an exact count"
                )]
                let bytes = bytes as u64;
                let [done, pending, failed, modified, needs_you] = &mut out.bytes;
                if state == "needs_you" {
                    out.needs_you += count;
                    *needs_you += bytes;
                    continue;
                }
                let (count_slot, bytes_slot) = match FileState::parse(&state)? {
                    FileState::Done => (&mut out.done, done),
                    FileState::Pending | FileState::Adopt => (&mut out.pending, pending),
                    FileState::Failed => (&mut out.failed, failed),
                    FileState::Modified => (&mut out.modified, modified),
                };
                *count_slot += count;
                *bytes_slot += bytes;
            }
            Ok(out)
        })
        .await
    }

    /// Saved, wanted copies whose metadata the pass still owes: `owed` are
    /// retried by the next pass; `refused` hold a refusal from this kei
    /// version, which is retried only when the file, its values, the
    /// settings or kei change. `refusal_prefix` is the marker's start,
    /// `refused:<version>:`. Only copies the pass visits count: those in
    /// `zones` (the selected libraries) with a catalog record, as
    /// [`Self::metadata_work`] selects them.
    pub(crate) async fn metadata_backlog(
        &self,
        refusal_prefix: &str,
        zones: Vec<String>,
    ) -> anyhow::Result<MetadataBacklog> {
        let prefix = refusal_prefix.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT COUNT(*) - COUNT(refused), COUNT(refused) FROM (
                     SELECT CASE WHEN substr(f.meta_hash, 1, length(?1)) = ?1 THEN 1 END AS refused
                     FROM files f
                     JOIN assets a ON a.zone = f.zone AND a.name = f.asset
                     WHERE f.zone = ?2 AND f.meta_dirty = 1
                       AND f.state = 'done' AND f.wanted = 1
                 )",
            )?;
            let mut out = MetadataBacklog::default();
            for zone in zones {
                let (owed, refused): (i64, i64) =
                    stmt.query_row(params![prefix, zone], |row| Ok((row.get(0)?, row.get(1)?)))?;
                out.owed += u64::try_from(owed)?;
                out.refused += u64::try_from(refused)?;
            }
            Ok(out)
        })
        .await
    }

    pub(crate) async fn start_run(&self, now: i64) -> anyhow::Result<i64> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE runs SET outcome = 'interrupted', finished_at = ?1 WHERE finished_at IS NULL",
                [now],
            )?;
            conn.execute("INSERT INTO runs (started_at) VALUES (?1)", [now])?;
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    pub(crate) async fn finish_run(
        &self,
        id: i64,
        now: i64,
        outcome: &str,
        downloaded: u64,
        failed: u64,
        pending: u64,
    ) -> anyhow::Result<()> {
        let outcome = outcome.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE runs SET finished_at = ?2, outcome = ?3, downloaded = ?4, failed = ?5, pending = ?6
                 WHERE id = ?1",
                params![
                    id,
                    now,
                    outcome,
                    i64::try_from(downloaded)?,
                    i64::try_from(failed)?,
                    i64::try_from(pending)?
                ],
            )?;
            Ok(())
        })
        .await
    }
}

/// One row of a command listing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ListedFile {
    pub(crate) path: String,
    pub(crate) zone: String,
    pub(crate) asset: String,
    pub(crate) rendition: String,
    /// Album record name, `smart:<name>` for a smart folder, or empty for unfiled.
    pub(crate) album: String,
    pub(crate) size: u64,
    pub(crate) sha256: Option<String>,
    pub(crate) state: &'static str,
    /// Still selected; copies that stopped being wanted keep their files.
    pub(crate) wanted: bool,
    pub(crate) last_error: Option<String>,
    /// Kept as it was for a [`Hold`].
    pub(crate) held: bool,
    /// The app that imported the photo, from `importedByDisplayNameEnc`.
    pub(crate) imported_by_name: Option<String>,
    /// That app's bundle identifier, from `importedByBundleIdentifierEnc`.
    pub(crate) imported_by_bundle_id: Option<String>,
    /// When the photo was taken, from `assetDate`.
    pub(crate) created_at: Option<crate::dates::Timestamp>,
    /// When the photo was added to the iCloud library, from `addedDate`.
    pub(crate) added_at: Option<crate::dates::Timestamp>,
}

/// A saved copy, as a changed download folder is checked against it.
#[derive(Debug, Clone)]
pub(crate) struct SavedCopy {
    pub(crate) path: String,
    /// The size iCloud gives for the copy. For a copy kept from an iCloud
    /// update it is the newer version's, so only `downloaded` makes it the
    /// file's length.
    pub(crate) size: u64,
    /// SHA-256 of the file as kei last recorded it.
    pub(crate) sha256: Option<String>,
    /// The file holds the bytes kei downloaded, unchanged by an embedded
    /// metadata write, so its length is `size`. A copy sync found in place,
    /// or one kei rewrote, may have another length.
    pub(crate) downloaded: bool,
}

/// A file row with what `kei manifest` adds to it.
#[derive(Debug)]
pub(crate) struct CatalogFile {
    pub(crate) file: ListedFile,
    /// SHA-256 of the bytes kei downloaded, before any metadata write, or
    /// `None` when kei found the file in place instead of downloading it.
    pub(crate) source_sha: Option<String>,
    /// The photo's stored record and its master's, when the catalog has them.
    pub(crate) asset_body: Option<String>,
    pub(crate) master_body: Option<String>,
    /// Names of the albums the photo is in, sorted.
    pub(crate) albums: Vec<String>,
}

/// The most recent cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunRow {
    pub(crate) started_at: i64,
    pub(crate) finished_at: Option<i64>,
    pub(crate) outcome: Option<String>,
    pub(crate) downloaded: u64,
    pub(crate) failed: u64,
}

/// A zone's resume point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZoneRow {
    pub(crate) zone: String,
    pub(crate) has_position: bool,
    pub(crate) listed: bool,
}

impl State {
    /// File rows, optionally only those in `states`, ordered by path.
    pub(crate) async fn list_files(&self, states: &[FileState]) -> anyhow::Result<Vec<ListedFile>> {
        let states: Vec<&'static str> = states.iter().map(|state| state.as_str()).collect();
        self.with(move |conn| {
            let mut out = Vec::new();
            each_file(conn, |file| {
                if states.is_empty() || states.contains(&file.state) {
                    out.push(file);
                }
                Ok(())
            })?;
            Ok(out)
        })
        .await
    }

    /// As [`Catalog::deletions`].
    #[cfg(test)]
    pub(crate) async fn deletions(&self) -> anyhow::Result<Vec<Deletion>> {
        self.with(|conn| deletions(conn)).await
    }

    /// Runs `read` on the state's blocking thread with read access to the
    /// catalog, for an export that hands rows on as it reads them instead of
    /// collecting them. Every read sees one snapshot, so a sync committing
    /// meanwhile cannot move a copy between two scans. The state is held
    /// until `read` returns; nothing is written.
    pub(crate) async fn read_catalog<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Catalog<'_>) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        self.with(move |conn| {
            let snapshot = conn.transaction()?;
            let out = read(&Catalog { conn: &snapshot });
            snapshot.rollback()?;
            out
        })
        .await
    }

    /// Copies carried over from the previous engine that no row has taken
    /// over yet.
    pub(crate) async fn list_imported(&self) -> anyhow::Result<Vec<ImportedCopy>> {
        self.read_catalog(|catalog| {
            let mut out = Vec::new();
            catalog.each_imported(|copy| {
                out.push(copy);
                Ok(())
            })?;
            Ok(out)
        })
        .await
    }

    pub(crate) async fn zones(&self) -> anyhow::Result<Vec<ZoneRow>> {
        self.with(|conn| {
            let mut stmt =
                conn.prepare("SELECT zone, position IS NOT NULL, listed FROM zones ORDER BY zone")?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(ZoneRow {
                        zone: row.get(0)?,
                        has_position: row.get::<_, i64>(1)? != 0,
                        listed: row.get::<_, i64>(2)? != 0,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .await
    }

    pub(crate) async fn last_run(&self) -> anyhow::Result<Option<RunRow>> {
        self.with(|conn| {
            let row = conn
                .query_row(
                    "SELECT started_at, finished_at, outcome, downloaded, failed FROM runs
                     ORDER BY id DESC LIMIT 1",
                    [],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, i64>(4)?,
                        ))
                    },
                )
                .optional()?;
            row.map(|(started_at, finished_at, outcome, downloaded, failed)| {
                Ok(RunRow {
                    started_at,
                    finished_at,
                    outcome,
                    downloaded: u64::try_from(downloaded)?,
                    failed: u64::try_from(failed)?,
                })
            })
            .transpose()
        })
        .await
    }

    /// Photos the catalog knows, across zones.
    pub(crate) async fn asset_count(&self) -> anyhow::Result<u64> {
        self.with(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM assets WHERE purged = 0 AND sparse = 0",
                [],
                |row| row.get(0),
            )?;
            Ok(u64::try_from(count)?)
        })
        .await
    }

    /// How many saved, wanted copies are recorded, and up to `limit` of
    /// their paths spread evenly through the table.
    pub(crate) async fn saved_copy_sample(&self, limit: u64) -> anyhow::Result<(u64, Vec<String>)> {
        self.with(move |conn| saved_copy_sample(conn, limit)).await
    }

    /// Forget every zone's position so the next sync lists each again.
    pub(crate) async fn forget_positions(&self) -> anyhow::Result<u64> {
        self.with(|conn| {
            Ok(u64::try_from(conn.execute(
                "UPDATE zones SET position = NULL, listed = 0 WHERE position IS NOT NULL OR listed = 1",
                [],
            )?)?)
        })
        .await
    }

    /// The file row at a relative path.
    pub(crate) async fn file_at(&self, path: &str) -> anyhow::Result<Option<FileRow>> {
        let path = path.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(&format!("{FILE_COLUMNS} WHERE path = ?1"))?;
            let row = stmt.query_row([path], file_row).optional()?;
            row.transpose()
        })
        .await
    }

    /// Record the bytes kei is about to publish over this copy, and the
    /// embedded fields they carry, so a restart can tell kei's own write
    /// from a local edit.
    pub(crate) async fn set_pending(
        &self,
        id: i64,
        sha256: &str,
        fields: Option<String>,
    ) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET pending_sha = ?2, pending_fields = ?3 WHERE id = ?1",
                params![id, sha256, fields],
            )?;
            Ok(())
        })
        .await
    }

    /// Record the receipt for a metadata rewrite's temporary file beside
    /// this copy, or forget it with `None`. A receipt is written before
    /// the file is created and forgotten once the file is gone or proven
    /// not to be kei's.
    pub(crate) async fn set_meta_temp(
        &self,
        id: i64,
        receipt: Option<String>,
    ) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET meta_temp = ?2 WHERE id = ?1",
                params![id, receipt],
            )?;
            Ok(())
        })
        .await
    }

    /// [`Self::set_pending`] for a prepared embedded rewrite, recording in
    /// the same transaction what kei wrote into its temporary file.
    pub(crate) async fn set_pending_embed(
        &self,
        id: i64,
        sha256: &str,
        fields: String,
        receipt: String,
    ) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET pending_sha = ?2, pending_fields = ?3, meta_temp = ?4
                 WHERE id = ?1",
                params![id, sha256, fields, receipt],
            )?;
            Ok(())
        })
        .await
    }

    /// The file holds the bytes kei was publishing when it stopped: take
    /// them as the copy's recorded bytes.
    pub(crate) async fn accept_pending(&self, id: i64) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET sha256 = pending_sha,
                     source_sha = CASE WHEN pending_fields IS NULL THEN pending_sha ELSE source_sha END,
                     meta_fields = pending_fields, meta_hash = NULL, meta_dirty = 1,
                     state = 'done', last_error = NULL, pending_sha = NULL, pending_fields = NULL
                 WHERE id = ?1 AND pending_sha IS NOT NULL",
                [id],
            )?;
            Ok(())
        })
        .await
    }

    /// Saved copies whose metadata may be stale, in id order after `after`.
    // CONTRACT: METADATA_COMPLETES_AFTER_RESTART
    // A copy stays here (`meta_dirty = 1`) until its metadata is recorded as
    // written or refused, so an interrupted pass resumes next cycle, and its
    // receipt (`pending_sha`) identifies a rewrite kei published but did not
    // record.
    pub(crate) async fn metadata_work(
        &self,
        zone: &str,
        after: i64,
        limit: usize,
    ) -> anyhow::Result<Vec<MetadataRow>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT f.id, f.asset, f.rendition, f.path, f.sha256, f.pending_sha, f.source_sha,
                        f.meta_hash, f.meta_fields, a.body, m.body, f.may_replace, f.meta_temp
                 FROM files f
                 JOIN assets a ON a.zone = f.zone AND a.name = f.asset
                 LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
                 WHERE f.zone = ?1 AND f.id > ?2 AND f.meta_dirty = 1
                   AND f.state = 'done' AND f.wanted = 1
                 ORDER BY f.id LIMIT ?3",
            )?;
            let mut rows = stmt
                .query_map(params![zone, after, i64::try_from(limit)?], |row| {
                    Ok(MetadataRow {
                        id: row.get(0)?,
                        asset: row.get(1)?,
                        rendition: row.get(2)?,
                        path: row.get(3)?,
                        sha256: row.get(4)?,
                        pending_sha: row.get(5)?,
                        source_sha: row.get(6)?,
                        meta_hash: row.get(7)?,
                        meta_fields: row.get(8)?,
                        asset_body: row.get(9)?,
                        master_body: row.get(10)?,
                        albums: Vec::new(),
                        may_replace: row.get::<_, i64>(11)? != 0,
                        meta_temp: row.get(12)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut albums = conn.prepare(
                "SELECT DISTINCT al.title FROM memberships ms
                 JOIN albums al ON al.zone = ms.zone AND al.name = ms.album
                 WHERE ms.zone = ?1 AND ms.asset = ?2 AND ms.present = 1
                   AND al.deleted = 0 AND al.title IS NOT NULL
                 ORDER BY al.title",
            )?;
            for row in &mut rows {
                row.albums = albums
                    .query_map(params![zone, row.asset], |r| r.get(0))?
                    .collect::<Result<Vec<String>, _>>()?;
            }
            Ok(rows)
        })
        .await
    }

    /// Metadata for this copy now matches `hash`; record what kei wrote.
    pub(crate) async fn metadata_written(
        &self,
        id: i64,
        hash: &str,
        written: Option<(String, String)>,
    ) -> anyhow::Result<()> {
        let hash = hash.to_owned();
        self.with(move |conn| {
            match written {
                Some((sha256, fields)) => conn.execute(
                    "UPDATE files SET meta_dirty = 0, meta_hash = ?2, sha256 = ?3, meta_fields = ?4,
                         pending_sha = NULL, pending_fields = NULL, held = NULL
                     WHERE id = ?1",
                    params![id, hash, sha256, fields],
                )?,
                None => conn.execute(
                    "UPDATE files SET meta_dirty = 0, meta_hash = ?2, held = NULL WHERE id = ?1",
                    params![id, hash],
                )?,
            };
            Ok(())
        })
        .await
    }

    /// The embedded writer refused this copy's bytes for `marker`'s values.
    /// The copy stays due, so it is still visited and counted; the marker lets
    /// the visit skip the rewrite until the file or its metadata changes.
    pub(crate) async fn metadata_refused(&self, id: i64, marker: &str) -> anyhow::Result<()> {
        let marker = marker.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET meta_hash = ?2 WHERE id = ?1",
                params![id, marker],
            )?;
            Ok(())
        })
        .await
    }

    /// JSON of the embedded fields kei owns in this copy.
    pub(crate) async fn meta_fields(&self, id: i64) -> anyhow::Result<Option<String>> {
        self.with(move |conn| {
            Ok(conn
                .query_row("SELECT meta_fields FROM files WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .optional()?
                .flatten())
        })
        .await
    }

    /// Check every saved copy's metadata again on the next pass.
    pub(crate) async fn mark_all_metadata_dirty(&self, forget_written: bool) -> anyhow::Result<()> {
        self.with(move |conn| {
            if forget_written {
                conn.execute("UPDATE files SET meta_dirty = 1, meta_hash = NULL", [])?;
            } else {
                conn.execute("UPDATE files SET meta_dirty = 1", [])?;
            }
            Ok(())
        })
        .await
    }

    /// Owe a done copy again, replacing it only while it still has `sha256`.
    #[cfg(test)]
    pub(crate) async fn owe_again(&self, id: i64, sha256: Option<&str>) -> anyhow::Result<()> {
        let sha256 = sha256.map(ToOwned::to_owned);
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'pending', sha256 = ?2, last_error = NULL, held = NULL
                 WHERE id = ?1",
                params![id, sha256],
            )?;
            Ok(())
        })
        .await
    }

    /// Owe again the copies at `paths`, as a missing copy is owed, and set
    /// each `kv` pair, all in one transaction: a crash leaves none of it or
    /// all of it. Returns how many copies are owed again.
    pub(crate) async fn owe_again_at(
        &self,
        paths: Vec<String>,
        kv: Vec<(&'static str, String)>,
    ) -> anyhow::Result<u64> {
        self.owe_again_or_keep_at(paths, Vec::new(), kv).await
    }

    /// [`State::owe_again_at`], and count the saved copies at `changed` as
    /// locally modified in the same transaction.
    pub(crate) async fn owe_again_or_keep_at(
        &self,
        paths: Vec<String>,
        changed: Vec<String>,
        kv: Vec<(&'static str, String)>,
    ) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut owed = 0;
            {
                let mut owe = tx.prepare(
                    "UPDATE files SET state = 'pending', sha256 = NULL, last_error = NULL,
                         held = NULL
                     WHERE path = ?1",
                )?;
                for path in &paths {
                    owed += u64::try_from(owe.execute([path])?)?;
                }
                // A copy kept from an iCloud update is locally modified
                // already; only saved copies change.
                let mut modified = tx.prepare(
                    "UPDATE files SET state = 'modified', last_error = NULL, held = NULL
                     WHERE path = ?1 AND state = 'done'",
                )?;
                for path in &changed {
                    modified.execute([path])?;
                }
                let mut set = tx.prepare(
                    "INSERT INTO kv (key, value) VALUES (?1, ?2)
                     ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                )?;
                for (key, value) in &kv {
                    set.execute(params![key, value])?;
                }
            }
            tx.commit()?;
            Ok(owed)
        })
        .await
    }

    /// `kei reconcile --confirm-damage`: owe the copy again so the next sync
    /// replaces exactly `sha256`, and let kei replace it even when sync found
    /// it in place.
    pub(crate) async fn confirm_damage(&self, id: i64, sha256: &str) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'pending', sha256 = ?2, last_error = NULL, held = NULL,
                     may_replace = 1
                 WHERE id = ?1",
                params![id, sha256],
            )?;
            Ok(())
        })
        .await
    }
}

const FILE_COLUMNS: &str = "SELECT id, zone, asset, rendition, album, path, size, checksum, sha256, state, attempts, pending_sha, slot, wanted, may_replace, meta_temp, held IS NOT NULL FROM files";

fn file_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<anyhow::Result<FileRow>> {
    let state: String = row.get(9)?;
    let size: i64 = row.get(6)?;
    Ok((|| {
        Ok(FileRow {
            id: row.get(0)?,
            zone: row.get(1)?,
            asset: row.get(2)?,
            rendition: row.get(3)?,
            album: row.get(4)?,
            path: row.get(5)?,
            size: u64::try_from(size)?,
            checksum: row.get(7)?,
            sha256: row.get(8)?,
            state: FileState::parse(&state)?,
            attempts: row.get(10)?,
            pending_sha: row.get(11)?,
            slot: row.get(12)?,
            wanted: row.get::<_, i64>(13)? != 0,
            may_replace: row.get::<_, i64>(14)? != 0,
            meta_temp: row.get(15)?,
            held: row.get::<_, i64>(16)? != 0,
        })
    })())
}

/// Apply one asset's wanted copies inside `tx`; see [`State::apply_plan`].
fn apply_one(
    tx: &rusqlite::Transaction<'_>,
    zone: &str,
    asset: &str,
    wanted: Vec<WantedFile>,
    again: bool,
    stand_in: bool,
) -> anyhow::Result<()> {
    let saved = |tx: &rusqlite::Transaction<'_>| -> rusqlite::Result<bool> {
        tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM files WHERE zone = ?1 AND asset = ?2 AND wanted = 1)",
            params![zone, asset],
            |row| row.get(0),
        )
    };
    let saved_before = saved(tx)?;
    // CONTRACT: SYNC_NEVER_DELETES
    // A copy that is no longer planned only stops being wanted; its
    // row and its file stay.
    tx.execute(
        "UPDATE files SET wanted = 0 WHERE zone = ?1 AND asset = ?2",
        params![zone, asset],
    )?;
    for file in wanted {
        let existing: Option<(i64, String, String, String)> = match file.row {
            Some(id) => Some(tx.query_row(
                "SELECT id, checksum, state, rendition FROM files
                 WHERE id = ?1 AND zone = ?2 AND asset = ?3",
                params![id, zone, asset],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?),
            None => None,
        };
        match existing {
            Some((id, checksum, state, rendition)) => {
                let state = FileState::parse(&state)?;
                // A new version, or another rendition taking over a
                // primary-naming slot, makes a saved or adoptable
                // copy owed again, as does a saved copy whose file
                // went away while it was not wanted; a locally
                // modified copy stays as it is.
                let owe = checksum != file.checksum || rendition != file.rendition || file.missing;
                let next = if !owe || state == FileState::Modified {
                    state
                } else if matches!(state, FileState::Adopt | FileState::Done) {
                    FileState::Pending
                } else {
                    state
                };
                tx.execute(
                    "UPDATE files SET wanted = 1, rendition = ?2, slot = ?3, size = ?4,
                         checksum = ?5, state = ?6, meta_dirty = 1,
                         attempts = CASE WHEN ?7 THEN 0 ELSE attempts END,
                         retry_at = CASE WHEN ?7 THEN NULL ELSE retry_at END
                     WHERE id = ?1",
                    params![
                        id,
                        file.rendition,
                        file.slot,
                        i64::try_from(file.size)?,
                        file.checksum,
                        next.as_str(),
                        owe
                    ],
                )?;
            }
            None => {
                // A carried-over copy keeps its recorded hash: it is
                // done if iCloud still serves the same version, and
                // replaced only while untouched if it does not.
                // Only bytes the previous state proved it downloaded count
                // as original; a carried-over hash alone does not.
                // The embedded values kei wrote into those bytes stay kei's,
                // so later writes can still update them (#1168).
                // A file sync finds in place is not kei's to replace or
                // rewrite (`ADOPTED_COPY_REPLACE_REQUIRES_EXPLICIT_IMPORT`);
                // a carried-over copy keeps what it had, and a copy kei
                // downloads is kei's once it is published.
                let may_replace = match &file.imported {
                    Some(copy) => copy.may_replace,
                    None => !file.adopt,
                };
                let (state, sha256, source_sha) = match &file.imported {
                    Some(copy) => {
                        tx.execute("DELETE FROM imported WHERE path = ?1", [&copy.path])?;
                        let source = copy
                            .source_sha
                            .clone()
                            .filter(|_| copy.sha256 == copy.source_sha);
                        match &copy.sha256 {
                            None => (FileState::Adopt, None, None),
                            Some(_) if copy.checksum == file.checksum => {
                                (FileState::Done, copy.sha256.clone(), source)
                            }
                            Some(_) => (FileState::Pending, copy.sha256.clone(), source),
                        }
                    }
                    None if file.adopt => (FileState::Adopt, None, None),
                    None => (FileState::Pending, None, None),
                };
                let (meta_fields, meta_hash) = match &file.imported {
                    Some(copy) if sha256.is_some() => {
                        (copy.meta_fields.clone(), copy.meta_hash.clone())
                    }
                    _ => (None, None),
                };
                tx.execute(
                    "INSERT INTO files (zone, asset, rendition, album, slot, path, size, checksum, state, sha256, source_sha, wanted, meta_fields, meta_hash, may_replace, path_key)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                    params![
                        zone,
                        asset,
                        file.rendition,
                        file.album,
                        file.slot,
                        file.path,
                        i64::try_from(file.size)?,
                        file.checksum,
                        state.as_str(),
                        sha256,
                        source_sha,
                        i64::from(!file.kept),
                        meta_fields,
                        meta_hash,
                        i64::from(may_replace),
                        paths::path_key(&file.path)
                    ],
                )?;
            }
        }
    }
    tx.execute(
        "UPDATE assets SET dirty = ?3 WHERE zone = ?1 AND name = ?2",
        params![zone, asset, i64::from(again)],
    )?;
    // Compared by rows, not by the plan: a deleted photo's plan can keep
    // copies on record that are not wanted.
    let saved_after = saved(tx)?;
    if saved_before && (!saved_after || !stand_in) {
        mark_fold_dependents(tx, zone, asset, Dependents::LeftOut)?;
    } else if !saved_before && saved_after && stand_in {
        mark_fold_dependents(tx, zone, asset, Dependents::Saved)?;
    }
    Ok(())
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

/// Make the state file at `path` readable by its owner only, as the other
/// state files are: create it empty with mode 0600, or remove group and other
/// access from an existing file and its write-ahead log and shared-memory
/// files. SQLite gives the log files it creates the database file's mode.
/// Symlinks are left alone.
#[cfg(unix)]
fn owner_only(path: &Path) -> std::io::Result<()> {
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
fn owner_only(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// The wanted copies kei expects a file for: saved copies, and copies kept
/// as they were for a [`Hold`].
const SAVED_OR_HELD: &str =
    "wanted = 1 AND (state = 'done' OR (state = 'modified' AND held IS NOT NULL))";

/// How many wanted copies kei expects a file for, as
/// [`State::copies_to_look_for`] lists them. Reads only, so a read-only
/// connection can use it.
pub(crate) fn saved_or_held_count(conn: &Connection) -> anyhow::Result<u64> {
    // State from schema 4 and earlier has no `held` column until it is
    // opened for writing; none of its copies is held.
    let sql = if has_column(conn, "files", "held")? {
        format!("SELECT COUNT(*) FROM files WHERE {SAVED_OR_HELD}")
    } else {
        "SELECT COUNT(*) FROM files WHERE wanted = 1 AND state = 'done'".to_owned()
    };
    let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
    Ok(u64::try_from(count)?)
}

/// See [`State::saved_copy_sample`]. Reads only, so a read-only connection
/// can use it.
pub(crate) fn saved_copy_sample(
    conn: &Connection,
    limit: u64,
) -> anyhow::Result<(u64, Vec<String>)> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM files WHERE wanted = 1 AND state = 'done'",
        [],
        |row| row.get(0),
    )?;
    let count = u64::try_from(count)?;
    if count == 0 || limit == 0 {
        return Ok((count, Vec::new()));
    }
    // Every step-th row in id order, from the first: old and new copies alike.
    let step = count.div_ceil(limit);
    let mut stmt = conn.prepare(
        "SELECT path FROM (
             SELECT path, ROW_NUMBER() OVER (ORDER BY id) - 1 AS n
             FROM files WHERE wanted = 1 AND state = 'done'
         ) WHERE n % ?1 = 0 LIMIT ?2",
    )?;
    let paths = stmt
        .query_map(
            params![i64::try_from(step)?, i64::try_from(limit)?],
            |row| row.get(0),
        )?
        .collect::<Result<Vec<String>, _>>()?;
    Ok((count, paths))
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

/// The `kv` entry that records which [`paths::PATH_KEY_VERSION`] the stored
/// path keys were computed with.
pub(super) const PATH_KEY_VERSION_KEY: &str = "path_key_version";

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

fn has_column(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let names = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(names.iter().any(|name| name == column))
}

/// Seconds before a copy that has failed `attempts` times is tried again.
/// The first few failures retry every cycle, since most are passing network
/// trouble. After that the wait doubles from an hour up to a day, so a copy
/// iCloud keeps refusing costs one attempt a day.
pub(crate) fn retry_delay(attempts: i64) -> i64 {
    const RETRIES_EVERY_CYCLE: i64 = 3;
    const HOUR: i64 = 3600;
    const DAY: i64 = 24 * HOUR;
    if attempts <= RETRIES_EVERY_CYCLE {
        return 0;
    }
    let doublings = u32::try_from((attempts - RETRIES_EVERY_CYCLE - 1).min(5)).unwrap_or(5);
    (HOUR << doublings).min(DAY)
}

/// Which records that depend on a photo [`mark_fold_dependents`] marks.
#[derive(Clone, Copy)]
enum Dependents {
    /// Left out: no wanted copy. The photo stopped standing in for them.
    LeftOut,
    /// Saved: a wanted copy. The photo may now stand in for them. Of a
    /// burst, only frames nobody kept can be left out, so only those count;
    /// a kept frame marking another would plan them both again each cycle.
    Saved,
}

/// Mark for planning the live merged duplicates and burst frames that depend
/// on `asset`: another frame of its burst, or a record naming it in
/// `remappedRef`. Called in the transaction that changes whether `asset` is
/// saved, so a restart cannot lose the mark.
fn mark_fold_dependents(
    tx: &rusqlite::Transaction<'_>,
    zone: &str,
    asset: &str,
    which: Dependents,
) -> anyhow::Result<()> {
    let (copies, frames) = match which {
        Dependents::LeftOut => ("NOT EXISTS", ""),
        Dependents::Saved => (
            "EXISTS",
            "AND COALESCE(json_extract(a.body, '$.fields.burstFlags.value'), 0) <> 0
             AND (json_extract(a.body, '$.fields.burstFlags.value') & 24) = 0",
        ),
    };
    let live = format!(
        "a.dirty = 0 AND a.deleted = 0 AND a.hidden = 0 AND a.purged = 0
         AND a.sparse = 0 AND {copies} (SELECT 1 FROM files f
             WHERE f.zone = a.zone AND f.asset = a.name AND f.wanted = 1)"
    );
    tx.execute(
        &format!(
            "UPDATE assets AS a SET dirty = 1 WHERE a.zone = ?1 AND a.name <> ?2
             AND json_extract(a.body, '$.fields.burstId.value') =
                 (SELECT json_extract(b.body, '$.fields.burstId.value') FROM assets b
                  WHERE b.zone = ?1 AND b.name = ?2)
             AND {live} {frames}"
        ),
        params![zone, asset],
    )?;
    tx.execute(
        &format!(
            "UPDATE assets AS a SET dirty = 1
             WHERE json_extract(a.body, '$.fields.remappedRef.value.recordName') = ?2
             AND COALESCE(json_extract(a.body, '$.fields.remappedRef.value.zoneID.zoneName'), a.zone) = ?1
             AND {live}"
        ),
        params![zone, asset],
    )?;
    Ok(())
}

/// Mark the photo a stand-in links to for planning.
fn mark_linked_dirty(tx: &rusqlite::Transaction<'_>, zone: &str, name: &str) -> anyhow::Result<()> {
    tx.execute(
        "UPDATE assets SET dirty = 1 WHERE (zone, name) IN
             (SELECT link_zone, link_name FROM assets WHERE zone = ?1 AND name = ?2)",
        params![zone, name],
    )?;
    Ok(())
}

fn apply_observation(
    tx: &rusqlite::Transaction<'_>,
    zone: &str,
    observation: Observation,
) -> anyhow::Result<()> {
    match observation {
        Observation::Asset {
            name,
            master,
            body,
            deleted,
            hidden,
            sparse,
        } => {
            // A stand-in's albums belong to its linked photo: re-plan the
            // photo it linked to before and the one it links to now.
            mark_linked_dirty(tx, zone, &name)?;
            let target = sparse.as_ref().and_then(|link| link.target.clone());
            tx.execute(
                "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, sparse,
                     link_zone, link_name, dirty)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?9, 1)
                 ON CONFLICT (zone, name) DO UPDATE SET master = excluded.master,
                     body = excluded.body, deleted = excluded.deleted,
                     hidden = excluded.hidden, purged = 0, sparse = excluded.sparse,
                     link_zone = excluded.link_zone, link_name = excluded.link_name, dirty = 1",
                params![
                    zone,
                    name,
                    master,
                    body,
                    i64::from(deleted),
                    i64::from(hidden),
                    i64::from(sparse.is_some()),
                    target.as_ref().map(|(zone, _)| zone.as_str()),
                    target.as_ref().map(|(_, name)| name.as_str()),
                ],
            )?;
            mark_linked_dirty(tx, zone, &name)?;
        }
        Observation::Master { name, body } => {
            tx.execute(
                "INSERT INTO masters (zone, name, body, purged) VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT (zone, name) DO UPDATE SET body = excluded.body, purged = 0",
                params![zone, name, body],
            )?;
            tx.execute(
                "UPDATE assets SET dirty = 1 WHERE zone = ?1 AND master = ?2",
                params![zone, name],
            )?;
        }
        Observation::Album {
            name,
            parent,
            title,
            is_folder,
            deleted,
        } => {
            tx.execute(
                "INSERT INTO albums (zone, name, parent, title, is_folder, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (zone, name) DO UPDATE SET
                     parent = COALESCE(excluded.parent, albums.parent),
                     title = COALESCE(excluded.title, albums.title),
                     is_folder = CASE WHEN excluded.deleted = 1 THEN albums.is_folder ELSE excluded.is_folder END,
                     deleted = excluded.deleted",
                params![zone, name, parent, title, i64::from(is_folder), i64::from(deleted)],
            )?;
            tx.execute(
                "UPDATE assets SET dirty = 1 WHERE zone = ?1 AND name IN
                     (SELECT asset FROM memberships WHERE zone = ?1 AND album = ?2)",
                params![zone, name],
            )?;
            tx.execute(
                "UPDATE assets SET dirty = 1 WHERE (zone, name) IN
                     (SELECT a.link_zone, a.link_name FROM assets a
                      JOIN memberships ms ON ms.zone = a.zone AND ms.asset = a.name
                      WHERE ms.zone = ?1 AND ms.album = ?2)",
                params![zone, name],
            )?;
        }
        Observation::Membership {
            relation,
            album,
            asset,
            present,
        } => {
            tx.execute(
                "INSERT INTO memberships (zone, relation, album, asset, present)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (zone, relation) DO UPDATE SET present = excluded.present",
                params![zone, relation, album, asset, i64::from(present)],
            )?;
            tx.execute(
                "UPDATE assets SET dirty = 1 WHERE zone = ?1 AND name = ?2",
                params![zone, asset],
            )?;
            mark_linked_dirty(tx, zone, &asset)?;
        }
        Observation::Purged { name } => {
            tx.execute(
                "UPDATE assets SET purged = 1, dirty = 1 WHERE zone = ?1 AND name = ?2",
                params![zone, name],
            )?;
            tx.execute(
                "UPDATE masters SET purged = 1 WHERE zone = ?1 AND name = ?2",
                params![zone, name],
            )?;
            tx.execute(
                "UPDATE assets SET dirty = 1 WHERE zone = ?1 AND master = ?2",
                params![zone, name],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Startup counts saved copies on a read-only connection, before state
    /// from schema 4 or earlier gets its `held` column.
    #[test]
    fn saved_copies_are_counted_in_state_without_holds() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE files (path TEXT NOT NULL, state TEXT NOT NULL,
                 wanted INTEGER NOT NULL);
             INSERT INTO files VALUES ('a', 'done', 1), ('b', 'done', 0),
                 ('c', 'modified', 1), ('d', 'pending', 1);",
        )
        .unwrap();
        assert_eq!(saved_or_held_count(&conn).unwrap(), 1);
        conn.execute_batch(
            "ALTER TABLE files ADD COLUMN held TEXT;
             INSERT INTO files VALUES ('e', 'modified', 1, 'read_only');",
        )
        .unwrap();
        assert_eq!(saved_or_held_count(&conn).unwrap(), 2);
    }

    /// #1325: only a copy that still holds the bytes kei downloaded is
    /// checked by its length. A copy sync found in place has no recorded
    /// download, and a copy kept from an iCloud update has the newer
    /// version's size.
    #[tokio::test]
    async fn copies_to_look_for_says_which_lengths_are_known() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("a.sync.db")).await.unwrap();
        state
            .with(|conn| {
                conn.execute_batch(
                    "INSERT INTO files (zone, asset, rendition, album, path, size, checksum,
                         sha256, source_sha, state, held)
                     VALUES
                         ('Z', 'A', 'o', '', 'downloaded', 4, 'c', 'x', 'x', 'done', NULL),
                         ('Z', 'B', 'o', '', 'rewritten', 4, 'c', 'y', 'x', 'done', NULL),
                         ('Z', 'C', 'o', '', 'found', 4, 'c', 'z', NULL, 'done', NULL),
                         ('Z', 'D', 'o', '', 'kept', 4, 'c', 'w', 'w', 'modified', 'read_only'),
                         ('Z', 'E', 'o', '', 'changed', 4, 'c', 'v', 'v', 'modified', NULL),
                         ('Z', 'F', 'o', '', 'owed', 4, 'c', NULL, NULL, 'pending', NULL);",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let copies: Vec<(String, bool)> = state
            .copies_to_look_for()
            .await
            .unwrap()
            .into_iter()
            .map(|copy| (copy.path, copy.downloaded))
            .collect();
        assert_eq!(
            copies,
            [
                ("downloaded".to_owned(), true),
                ("found".to_owned(), false),
                ("kept".to_owned(), false),
                ("rewritten".to_owned(), false),
            ]
        );
    }

    fn asset(name: &str, master: &str) -> Observation {
        Observation::Asset {
            name: name.into(),
            master: Some(master.into()),
            body: "{}".into(),
            deleted: false,
            hidden: false,
            sparse: None,
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        PathBuf::from(file)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn new_state_files_are_readable_by_their_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let state = State::open(&path).await.unwrap();
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
            .await
            .unwrap();
        assert_eq!(mode(&path), 0o600);
        // SQLite creates its log files with the database file's mode.
        assert_eq!(mode(&with_suffix(&path, "-wal")), 0o600);
        assert_eq!(mode(&with_suffix(&path, "-shm")), 0o600);

        let copy = dir.path().join("a.preview.db");
        state.copy_to(&copy).await.unwrap();
        assert_eq!(mode(&copy), 0o600);
        state.close().await.unwrap();
        let copied = State::open(&copy).await.unwrap();
        assert_eq!(copied.position("Z").await.unwrap().as_deref(), Some("t1"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn opening_a_readable_state_file_restricts_it_to_its_owner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        // A state file and log left readable by an earlier build.
        let state = State::open(&path).await.unwrap();
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
            .await
            .unwrap();
        state.close().await.unwrap();
        let wal = with_suffix(&path, "-wal");
        std::fs::write(&wal, b"").unwrap();
        for file in [&path, &wal] {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        // A symlink beside it is not followed.
        let other = dir.path().join("other");
        std::fs::write(&other, b"").unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&other, with_suffix(&path, "-shm")).unwrap();
        owner_only(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&wal), 0o600);
        assert_eq!(mode(&other), 0o644);
        std::fs::remove_file(with_suffix(&path, "-shm")).unwrap();

        // Opening keeps the recorded state.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let state = State::open(&path).await.unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(state.position("Z").await.unwrap().as_deref(), Some("t1"));
        assert_eq!(state.dirty_assets("Z", "", 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn schema_one_gains_receipt_metadata_and_slot_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let conn = Connection::open(&path).unwrap();
        // The files table as schema 1 created it.
        conn.execute_batch(
            "CREATE TABLE files (
                id INTEGER PRIMARY KEY, zone TEXT NOT NULL, asset TEXT NOT NULL,
                rendition TEXT NOT NULL, album TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                size INTEGER NOT NULL, checksum TEXT NOT NULL, sha256 TEXT,
                state TEXT NOT NULL, wanted INTEGER NOT NULL DEFAULT 1,
                attempts INTEGER NOT NULL DEFAULT 0, last_error TEXT,
                UNIQUE (zone, asset, rendition, album)) STRICT;
             INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state)
             VALUES ('Z', 'A', 'original', '', 'a.jpg', 1, 'c', 'abc', 'done');
             PRAGMA user_version = 1;",
        )
        .unwrap();
        drop(conn);
        let state = State::open(&path).await.unwrap();
        let row = state.file_at("a.jpg").await.unwrap().unwrap();
        assert_eq!(row.sha256.as_deref(), Some("abc"));
        assert_eq!(row.pending_sha, None);
        assert_eq!(
            state
                .with(|conn| Ok(conn.query_row(
                    "SELECT source_sha, meta_dirty FROM files",
                    [],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                )?))
                .await
                .unwrap(),
            ("abc".to_owned(), 1)
        );
        // Schema 3 rebuilt the table with slots in the key.
        assert_eq!(row.slot, "");
        state
            .with(|conn| {
                conn.execute(
                    "INSERT INTO files (zone, asset, rendition, album, slot, path, size, checksum, state)
                     VALUES ('Z', 'A', 'original', '', 'still_original', 'b.jpg', 1, 'c', 'pending')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn schema_three_carried_over_copies_gain_an_unproven_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let conn = Connection::open(&path).unwrap();
        // The imported table as schema 3 created it.
        conn.execute_batch(
            "CREATE TABLE imported (path TEXT PRIMARY KEY, zone TEXT NOT NULL,
                 master TEXT NOT NULL, rendition TEXT NOT NULL, size INTEGER NOT NULL,
                 sha256 TEXT, checksum TEXT NOT NULL) STRICT;
             INSERT INTO imported VALUES ('a.jpg', 'Z', 'M', 'original', 1, 'abc', 'c');
             PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(conn);
        let state = State::open(&path).await.unwrap();
        let copies = state.list_imported().await.unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].sha256.as_deref(), Some("abc"));
        assert_eq!(copies[0].source_sha, None);
    }

    /// #1296: a temporary metadata file kei kept is listed for `status`,
    /// but belongs to no photo, so it is not offered to the deleted photos
    /// a leftover can be given back to.
    #[tokio::test]
    async fn a_kept_temporary_file_is_listed_but_never_claimed_by_a_photo() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("a.sync.db")).await.unwrap();
        state
            .with(|conn| {
                conn.execute(
                    "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
                     VALUES ('Z', 'A', 'original', '', '2023/IMG_0001.JPG', 3, 'c', 'done')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let id = state
            .file_at("2023/IMG_0001.JPG")
            .await
            .unwrap()
            .unwrap()
            .id;
        let temp = "2023/.kei-metadata-7-0.kei-tmp";
        state
            .record_left_temp(id, temp.to_owned(), 9, false)
            .await
            .unwrap();
        assert_eq!(
            state.list_leftovers().await.unwrap(),
            [Leftover {
                path: temp.into(),
                size: 9,
                temporary: true,
            }]
        );
        assert!(state.unclaimed_leftovers().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_schema_four_file_gains_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let conn = Connection::open(&path).unwrap();
        // The imported table as schema 4 created it, and one copy row.
        conn.execute_batch(
            "CREATE TABLE imported (path TEXT PRIMARY KEY, zone TEXT NOT NULL,
                 master TEXT NOT NULL, rendition TEXT NOT NULL, size INTEGER NOT NULL,
                 sha256 TEXT, checksum TEXT NOT NULL, source_sha TEXT) STRICT;
             INSERT INTO imported VALUES ('kept.jpg', 'Z', 'M1', 'original', 1, 'abc', 'c', NULL);
             INSERT INTO imported VALUES ('gone.jpg', 'Z', 'M2', 'original', 2, 'def', 'c', NULL);
             INSERT INTO imported VALUES ('claimed.jpg', 'Z', 'M3', 'original', 3, 'ghi', 'c', NULL);
             PRAGMA user_version = 4;",
        )
        .unwrap();
        drop(conn);
        let state = State::open(&path).await.unwrap();
        state
            .with(|conn| {
                conn.execute(
                    "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
                     VALUES ('Z', 'A', 'original', '', 'claimed.jpg', 3, 'c', 'done')",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert!(state.list_leftovers().await.unwrap().is_empty());

        // `gone.jpg` is not on disk; `claimed.jpg` belongs to a copy row.
        let kept = state
            .retire_imported(vec!["kept.jpg".into(), "claimed.jpg".into()])
            .await
            .unwrap();
        assert_eq!(kept, 1);
        assert!(!state.has_imported().await.unwrap());
        assert_eq!(
            state.list_leftovers().await.unwrap(),
            [Leftover {
                path: "kept.jpg".into(),
                size: 1,
                temporary: false,
            }]
        );
        drop(state);

        // The list survives a restart and is gone once dismissed.
        let state = State::open(&path).await.unwrap();
        assert_eq!(state.list_leftovers().await.unwrap().len(), 1);
        let version: i64 = state
            .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
            .await
            .unwrap();
        // Schema 5 records whether kei may replace a copy (#1048); a build
        // that ignored it could replace a file the user has not handed over,
        // so earlier builds refuse the file. Schema 6 adds path keys.
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(state.forget_leftovers().await.unwrap(), 1);
        assert!(state.list_leftovers().await.unwrap().is_empty());
    }

    /// #1048: a state file beta.4 wrote cannot tell a file sync found in
    /// place from one kei downloaded or carried over, so every copy it
    /// recorded keeps the permission it had, and nothing is held.
    #[tokio::test]
    async fn a_beta4_state_keeps_every_copy_replaceable_at_schema_five() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!(
            "../../tests/data/released-v0300-beta4-sync-schema.sql"
        ))
        .unwrap();
        // A downloaded copy, a file sync found in place (no downloaded
        // bytes recorded), a locally modified copy and a carried-over copy.
        conn.execute_batch(
            "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256,
                 state, source_sha)
             VALUES ('Z', 'A1', 'original', '', 'downloaded.jpg', 1, 'c1', 'aa', 'done', 'aa'),
                    ('Z', 'A2', 'original', '', 'found.jpg', 2, 'c2', 'bb', 'done', NULL),
                    ('Z', 'A3', 'original', '', 'edited.jpg', 3, 'c3', 'cc', 'modified', 'cc');
             INSERT INTO imported VALUES ('old.jpg', 'Z', 'M4', 'original', 4, 'dd', 'c4', NULL);",
        )
        .unwrap();
        drop(conn);

        let state = State::open(&path).await.unwrap();
        for path in ["downloaded.jpg", "found.jpg", "edited.jpg"] {
            let row = state.file_at(path).await.unwrap().unwrap();
            assert!(row.may_replace, "{path}");
        }
        assert_eq!(state.held_copies().await.unwrap(), HeldCopies::default());
        let completeness = state.completeness().await.unwrap();
        assert_eq!((completeness.done, completeness.modified), (2, 1));
        let carried = state.list_imported().await.unwrap();
        assert_eq!(carried.len(), 1);
        assert!(carried[0].may_replace);
        assert!(carried[0].meta_fields.is_none());
        assert!(state.list_leftovers().await.unwrap().is_empty());
        // Through schema 5 to 6: every path has its key.
        for path in ["DOWNLOADED.JPG", "Found.jpg", "edited.JPG", "OLD.jpg"] {
            assert!(
                state.path_key_taken(&paths::path_key(path)).await.unwrap(),
                "{path}"
            );
        }
        assert_eq!(unkeyed(&state).await, 0);
        drop(state);

        // Opening it again changes nothing.
        let state = State::open(&path).await.unwrap();
        let version: i64 = state
            .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(
            state
                .file_at("found.jpg")
                .await
                .unwrap()
                .unwrap()
                .may_replace
        );
    }

    /// Rows without a path key, in `files` and `imported`.
    async fn unkeyed(state: &State) -> i64 {
        state
            .with(|conn| {
                Ok(conn.query_row(
                    "SELECT (SELECT COUNT(*) FROM files WHERE path_key = '')
                          + (SELECT COUNT(*) FROM imported WHERE path_key = '')",
                    [],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap()
    }

    /// #1048: a schema 5 file gains a key for every saved path, and two
    /// rows whose paths already share one keep both paths.
    #[tokio::test]
    async fn a_schema_five_state_gains_path_keys_and_keeps_paths_that_share_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../../tests/data/sync-schema-5.sql"))
            .unwrap();
        // Saved on case-sensitive storage: two paths that differ only by
        // case, and one in each Unicode form.
        conn.execute_batch(
            "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256,
                 state, source_sha)
             VALUES ('Z', 'A1', 'original', '', '2023/IMG_0001.JPG', 1, 'c1', 'aa', 'done', 'aa'),
                    ('Z', 'A2', 'original', '', '2023/img_0001.jpg', 2, 'c2', 'bb', 'done', 'bb'),
                    ('Z', 'A3', 'original', '', '2023/Caf\u{e9}.JPG', 3, 'c3', NULL, 'pending', NULL);
             INSERT INTO imported (path, zone, master, rendition, size, sha256, checksum)
             VALUES ('2022/Cafe\u{301}.JPG', 'Z', 'M4', 'original', 4, 'dd', 'c4');",
        )
        .unwrap();
        drop(conn);

        let state = State::open(&path).await.unwrap();
        for path in [
            "2023/IMG_0001.JPG",
            "2023/img_0001.jpg",
            "2023/Caf\u{e9}.JPG",
        ] {
            assert!(state.file_at(path).await.unwrap().is_some(), "{path}");
        }
        assert_eq!(
            state.list_imported().await.unwrap()[0].path,
            "2022/Cafe\u{301}.JPG"
        );
        assert_eq!(unkeyed(&state).await, 0);
        for taken in [
            "2023/Img_0001.Jpg",
            "2023/Cafe\u{301}.jpg",
            "2022/CAF\u{c9}.JPG",
        ] {
            assert!(
                state.path_key_taken(&paths::path_key(taken)).await.unwrap(),
                "{taken}"
            );
        }
        assert!(
            !state
                .path_key_taken(&paths::path_key("2023/IMG_0002.JPG"))
                .await
                .unwrap()
        );
        let (shared, plan): (i64, String) = state
            .with(|conn| {
                let shared = conn.query_row(
                    "SELECT COUNT(*) FROM files WHERE path_key = '2023/img_0001.jpg'",
                    [],
                    |row| row.get(0),
                )?;
                let plan = conn.query_row(
                    "EXPLAIN QUERY PLAN SELECT 1 FROM files WHERE path_key = 'x'",
                    [],
                    |row| row.get(3),
                )?;
                Ok((shared, plan))
            })
            .await
            .unwrap();
        assert_eq!(shared, 2);
        assert!(plan.contains("files_by_path_key"), "{plan}");
        drop(state);

        // Opening it again changes nothing.
        let state = State::open(&path).await.unwrap();
        let version: i64 = state
            .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
            .await
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(state.file_at("2023/img_0001.jpg").await.unwrap().is_some());
        assert_eq!(unkeyed(&state).await, 0);
    }

    /// #1048: a schema 6 file gains an empty temporary-file receipt on every
    /// copy, keeps its rows as they were, and opens again unchanged.
    #[tokio::test]
    async fn a_schema_six_state_gains_temporary_file_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(include_str!("../../tests/data/sync-schema-6.sql"))
            .unwrap();
        // A saved copy with a metadata receipt, as schema 6 recorded one.
        conn.execute_batch(
            "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256,
                 state, pending_sha, pending_fields, source_sha, meta_dirty, path_key)
             VALUES ('Z', 'A1', 'original', '', '2023/IMG_0001.JPG', 1, 'c1', 'aa', 'done',
                 'bb', '{}', 'aa', 1, '2023/img_0001.jpg');",
        )
        .unwrap();
        drop(conn);

        let state = State::open(&path).await.unwrap();
        let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
        assert_eq!(row.state, FileState::Done);
        assert_eq!(row.sha256.as_deref(), Some("aa"));
        assert_eq!(row.pending_sha.as_deref(), Some("bb"));
        assert_eq!(row.meta_temp, None);
        state
            .set_meta_temp(row.id, Some("{\"path\":\"x\"}".into()))
            .await
            .unwrap();
        drop(state);

        let state = State::open(&path).await.unwrap();
        let version: i64 = state
            .with(|conn| Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?))
            .await
            .unwrap();
        assert_eq!(version, 7);
        let row = state.file_at("2023/IMG_0001.JPG").await.unwrap().unwrap();
        assert_eq!(row.meta_temp.as_deref(), Some("{\"path\":\"x\"}"));
        assert_eq!(row.pending_sha.as_deref(), Some("bb"));
    }

    /// #1048: keys stored by another version of the key function are all
    /// computed again when the state is opened.
    #[tokio::test]
    async fn path_keys_are_computed_again_when_the_key_function_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.sync.db");
        let state = State::open(&path).await.unwrap();
        // Keys an earlier version stored: lower case only, so final sigma
        // stayed apart from sigma.
        state
            .with(|conn| {
                conn.execute_batch(
                    "INSERT INTO files (zone, asset, rendition, album, path, size, checksum,
                         state, path_key)
                     VALUES ('Z', 'A1', 'original', '', '\u{3a3}\u{39f}\u{3a3}.JPG', 1, 'c',
                         'pending', '\u{3c3}\u{3bf}\u{3c2}.jpg');
                     INSERT INTO imported (path, zone, master, rendition, size, checksum, path_key)
                     VALUES ('\u{3a3}\u{39f}\u{3a3}2.JPG', 'Z', 'M2', 'original', 2, 'c',
                         'stale');
                     UPDATE kv SET value = '1' WHERE key = 'path_key_version';",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        drop(state);

        let state = State::open(&path).await.unwrap();
        for taken in ["\u{3c3}\u{3bf}\u{3c2}.jpg", "\u{3c3}\u{3bf}\u{3c2}2.jpg"] {
            assert!(
                state.path_key_taken(&paths::path_key(taken)).await.unwrap(),
                "{taken}"
            );
        }
        let version: String = state
            .with(|conn| {
                Ok(conn.query_row(
                    "SELECT value FROM kv WHERE key = 'path_key_version'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(version, paths::PATH_KEY_VERSION.to_string());
    }

    /// #1048: `kei import-existing` hands over only the selected libraries'
    /// copies that are still wanted and not locally modified.
    #[tokio::test]
    async fn import_existing_hands_over_only_selected_wanted_unmodified_copies() {
        let state = State::open_in_memory().unwrap();
        let found = |path: &str| WantedFile {
            rendition: "original".into(),
            album: String::new(),
            slot: String::new(),
            row: None,
            path: path.into(),
            size: 1,
            checksum: "c".into(),
            adopt: true,
            missing: false,
            imported: None,
            kept: false,
        };
        for (zone, asset, path) in [
            ("Z", "A1", "saved.jpg"),
            ("Z", "A2", "edited.jpg"),
            ("Z", "A3", "departed.jpg"),
            ("Y", "A4", "other.jpg"),
        ] {
            state
                .apply_plan(zone, asset, vec![found(path)])
                .await
                .unwrap();
            let row = state.file_at(path).await.unwrap().unwrap();
            state.mark_adopted(row.id, "aa", false).await.unwrap();
        }
        let id = |path: &'static str| {
            let state = state.clone();
            async move { state.file_at(path).await.unwrap().unwrap().id }
        };
        state.mark_modified(id("edited.jpg").await).await.unwrap();
        state.apply_plan("Z", "A3", Vec::new()).await.unwrap();
        state
            .hold(id("saved.jpg").await, Hold::NotWritten)
            .await
            .unwrap();

        let granted = state.grant_replacement(vec!["Z".into()]).await.unwrap();
        assert_eq!(
            granted,
            Granted {
                copies: 1,
                released: 1
            }
        );
        let saved = state.file_at("saved.jpg").await.unwrap().unwrap();
        assert!(saved.may_replace);
        assert_eq!(saved.state, FileState::Pending);
        for path in ["edited.jpg", "departed.jpg", "other.jpg"] {
            assert!(
                !state.file_at(path).await.unwrap().unwrap().may_replace,
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn contract_position_commits_with_observations() {
        let state = State::open_in_memory().unwrap();
        assert_eq!(state.position("Z").await.unwrap(), None);
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), false)
            .await
            .unwrap();
        assert_eq!(state.position("Z").await.unwrap().as_deref(), Some("t1"));
        let dirty = state.dirty_assets("Z", "", 10).await.unwrap();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].master_body, None);
        state.reset_position("Z").await.unwrap();
        assert_eq!(state.position("Z").await.unwrap(), None);
        assert_eq!(state.dirty_assets("Z", "", 10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_photo_that_changes_whether_it_is_saved_marks_the_records_it_stands_for() {
        let state = State::open_in_memory().unwrap();
        let record = |name: &str, fields: serde_json::Value| Observation::Asset {
            name: name.into(),
            master: Some(format!("M-{name}")),
            body: serde_json::json!({ "fields": fields }).to_string(),
            deleted: false,
            hidden: false,
            sparse: None,
        };
        let frame = |flags: i64| serde_json::json!({"burstId": {"value": "B1"}, "burstFlags": {"value": flags}});
        state
            .commit_page(
                "Z",
                vec![
                    record("KEY", frame(16)),
                    record("FRAME", frame(2)),
                    record("KEPT", frame(8)),
                    record("UNPICKED", frame(2)),
                    record(
                        "COPY",
                        serde_json::json!({"remappedRef": {"value": {"recordName": "KEY"}}}),
                    ),
                    record(
                        "ELSEWHERE",
                        serde_json::json!({"remappedRef": {"value": {
                        "recordName": "KEY", "zoneID": {"zoneName": "OTHER"}}}}),
                    ),
                ],
                "t1".into(),
                true,
            )
            .await
            .unwrap();
        let wanted = |path: &str| WantedFile {
            rendition: "original".into(),
            album: String::new(),
            slot: String::new(),
            row: None,
            path: path.into(),
            size: 3,
            checksum: "c1".into(),
            adopt: false,
            missing: false,
            imported: None,
            kept: false,
        };
        let plan = |name: &str, files: Vec<WantedFile>| (name.to_owned(), files, false);
        let dirty = |state: State| async move {
            let names: Vec<String> = state
                .dirty_assets("Z", "", 10)
                .await
                .unwrap()
                .into_iter()
                .map(|asset| asset.name)
                .collect();
            (state, names)
        };
        let key_again = |state: &State| {
            let state = state.clone();
            async move {
                let rows = state.files_for_asset("Z", "KEY").await.unwrap();
                let key = rows.into_iter().find(|row| row.path == "key.jpg").unwrap();
                let mut again = wanted("key.jpg");
                again.row = Some(key.id);
                again
            }
        };
        // KEY, KEPT and UNPICKED saved; FRAME, COPY and ELSEWHERE left out.
        state
            .apply_plans(
                "Z",
                vec![
                    plan("KEY", vec![wanted("key.jpg")]),
                    plan("KEPT", vec![wanted("kept.jpg")]),
                    plan("UNPICKED", vec![wanted("unpicked.jpg")]),
                    plan("FRAME", Vec::new()),
                    plan("COPY", Vec::new()),
                    plan("ELSEWHERE", Vec::new()),
                ],
                true,
                Vec::new(),
            )
            .await
            .unwrap();
        let (state, names) = dirty(state).await;
        assert!(names.is_empty(), "{names:?}");

        // KEY stays saved but drops out of the library view, so it can no
        // longer stand in: the records left out because of it are marked.
        let again = key_again(&state).await;
        state
            .apply_plans("Z", vec![plan("KEY", vec![again])], false, Vec::new())
            .await
            .unwrap();
        let (state, names) = dirty(state).await;
        assert_eq!(names, ["COPY", "FRAME"]);
        state
            .apply_plans(
                "Z",
                vec![plan("COPY", Vec::new()), plan("FRAME", Vec::new())],
                false,
                Vec::new(),
            )
            .await
            .unwrap();

        // KEY is deleted in iCloud and stops being saved, though its plan
        // keeps a copy on record: in the plan's own transaction, its
        // left-out frame and the copy merged into it are marked. A frame
        // with a wanted copy and a copy merged into another library's
        // record of the same name are not.
        let mut kept = wanted("Trip/kept.jpg");
        kept.album = "AL".into();
        kept.kept = true;
        state
            .apply_plans("Z", vec![plan("KEY", vec![kept])], true, Vec::new())
            .await
            .unwrap();
        let (state, names) = dirty(state).await;
        assert_eq!(names, ["COPY", "FRAME"]);
        state
            .apply_plans(
                "Z",
                vec![plan("COPY", Vec::new()), plan("FRAME", Vec::new())],
                false,
                Vec::new(),
            )
            .await
            .unwrap();

        // KEY is saved again and can stand in: the saved frame nobody kept
        // is marked, as it may now be left out. The kept frame is not.
        let again = key_again(&state).await;
        state
            .apply_plans("Z", vec![plan("KEY", vec![again])], true, Vec::new())
            .await
            .unwrap();
        let (_state, names) = dirty(state).await;
        assert_eq!(names, ["UNPICKED"]);
    }

    #[tokio::test]
    async fn plans_keep_paths_and_replace_only_through_pending() {
        let state = State::open_in_memory().unwrap();
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
            .await
            .unwrap();
        let wanted = |checksum: &str, path: &str, row: Option<i64>| WantedFile {
            rendition: "original".into(),
            album: String::new(),
            slot: String::new(),
            row,
            path: path.into(),
            size: 3,
            checksum: checksum.into(),
            adopt: false,
            missing: false,
            imported: None,
            kept: false,
        };
        state
            .apply_plan("Z", "A1", vec![wanted("c1", "a.jpg", None)])
            .await
            .unwrap();
        let row = state.work("Z", 0, 10).await.unwrap().remove(0);
        state.mark_done(row.id, "h1").await.unwrap();
        assert!(state.work("Z", 0, 10).await.unwrap().is_empty());

        // A new version keeps the original path and the recorded hash.
        state
            .apply_plan("Z", "A1", vec![wanted("c2", "renamed.jpg", Some(row.id))])
            .await
            .unwrap();
        let row = state.work("Z", 0, 10).await.unwrap().remove(0);
        assert_eq!(row.path, "a.jpg");
        assert_eq!(row.checksum, "c2");
        assert_eq!(row.sha256.as_deref(), Some("h1"));
        assert_eq!(row.state, FileState::Pending);

        // A copy no longer wanted leaves the queue but keeps its row.
        state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
        assert!(state.work("Z", 0, 10).await.unwrap().is_empty());
        assert_eq!(state.files_for_asset("Z", "A1").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_saved_copy_that_comes_back_without_its_file_is_owed_again() {
        let state = State::open_in_memory().unwrap();
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
            .await
            .unwrap();
        let wanted = |row: Option<i64>, missing: bool| WantedFile {
            rendition: "original".into(),
            album: String::new(),
            slot: String::new(),
            row,
            path: "a.jpg".into(),
            size: 3,
            checksum: "c1".into(),
            adopt: false,
            missing,
            imported: None,
            kept: false,
        };
        state
            .apply_plan("Z", "A1", vec![wanted(None, false)])
            .await
            .unwrap();
        let id = state.work("Z", 0, 10).await.unwrap()[0].id;
        state.mark_done(id, "h1").await.unwrap();

        // Back with its file in place: still saved, nothing owed.
        state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
        let row = state.files_for_asset("Z", "A1").await.unwrap().remove(0);
        assert!(!row.wanted);
        state
            .apply_plan("Z", "A1", vec![wanted(Some(id), false)])
            .await
            .unwrap();
        assert!(state.work("Z", 0, 10).await.unwrap().is_empty());
        let row = state.files_for_asset("Z", "A1").await.unwrap().remove(0);
        assert!(row.wanted);
        assert_eq!(row.state, FileState::Done);

        // Back without it: owed again on the same row, keeping the
        // recorded hash so only kei's own bytes are ever replaced.
        state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
        state
            .apply_plan("Z", "A1", vec![wanted(Some(id), true)])
            .await
            .unwrap();
        let row = state.work("Z", 0, 10).await.unwrap().remove(0);
        assert_eq!(row.id, id);
        assert_eq!(row.path, "a.jpg");
        assert_eq!(row.state, FileState::Pending);
        assert_eq!(row.sha256.as_deref(), Some("h1"));
        assert_eq!(row.attempts, 0);
        assert_eq!(state.owed("Z").await.unwrap(), 1);
    }

    #[test]
    fn failed_copies_retry_every_cycle_at_first_then_up_to_daily() {
        assert_eq!(
            (1..=10).map(retry_delay).collect::<Vec<_>>(),
            [0, 0, 0, 3600, 7200, 14_400, 28_800, 57_600, 86_400, 86_400]
        );
    }

    #[tokio::test]
    async fn a_failed_copy_waits_for_its_retry_time_and_a_new_version_clears_it() {
        let state = State::open_in_memory().unwrap();
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
            .await
            .unwrap();
        let wanted = |checksum: &str, row: Option<i64>| WantedFile {
            rendition: "original".into(),
            album: String::new(),
            slot: String::new(),
            row,
            path: "a.jpg".into(),
            size: 3,
            checksum: checksum.into(),
            adopt: false,
            missing: false,
            imported: None,
            kept: false,
        };
        state
            .apply_plan("Z", "A1", vec![wanted("c1", None)])
            .await
            .unwrap();
        let id = state.work("Z", 0, 10).await.unwrap()[0].id;
        for _ in 0..3 {
            state.mark_failed(id, "refused").await.unwrap();
            assert_eq!(state.work("Z", 0, 10).await.unwrap().len(), 1);
        }
        state.mark_failed(id, "refused").await.unwrap();
        assert!(state.work("Z", 0, 10).await.unwrap().is_empty());
        assert_eq!(state.owed("Z").await.unwrap(), 1, "it is still owed");

        // iCloud serves a new version: try it right away.
        state
            .apply_plan("Z", "A1", vec![wanted("c2", Some(id))])
            .await
            .unwrap();
        let row = state.work("Z", 0, 10).await.unwrap().remove(0);
        assert_eq!(row.attempts, 0);
    }

    #[tokio::test]
    async fn memberships_and_masters_mark_assets_for_planning() {
        let state = State::open_in_memory().unwrap();
        state
            .commit_page("Z", vec![asset("A1", "M1")], "t1".into(), true)
            .await
            .unwrap();
        state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
        assert!(state.dirty_assets("Z", "", 10).await.unwrap().is_empty());
        state
            .commit_page(
                "Z",
                vec![
                    Observation::Album {
                        name: "AL".into(),
                        parent: None,
                        title: Some("Trip".into()),
                        is_folder: false,
                        deleted: false,
                    },
                    Observation::Membership {
                        relation: "A1-IN-AL".into(),
                        album: "AL".into(),
                        asset: "A1".into(),
                        present: true,
                    },
                ],
                "t2".into(),
                true,
            )
            .await
            .unwrap();
        let dirty = state.dirty_assets("Z", "", 10).await.unwrap();
        assert_eq!(dirty[0].albums, vec![("Z".to_owned(), "AL".to_owned())]);
        state.apply_plan("Z", "A1", Vec::new()).await.unwrap();
        state
            .commit_page(
                "Z",
                vec![Observation::Master {
                    name: "M1".into(),
                    body: "{}".into(),
                }],
                "t3".into(),
                true,
            )
            .await
            .unwrap();
        let dirty = state.dirty_assets("Z", "", 10).await.unwrap();
        assert_eq!(dirty[0].master_body.as_deref(), Some("{}"));
    }
}
