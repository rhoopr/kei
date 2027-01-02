//! Read-only views of the state for status, verify and reconcile, and the run log.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::icloud::photos::enc::decode_stored_entry;

use super::carried_over::{IMPORTED_COLUMNS, ImportedCopy, imported_from_row};
use super::migrate::has_column;
use super::{FileState, State};

/// Read access to the catalog during [`State::read_catalog`].
pub(crate) struct Catalog<'c> {
    conn: &'c Connection,
}

impl Catalog<'_> {
    /// Photos deleted in iCloud, or purged since, with when iCloud says
    /// each was deleted, if it says. A Shared Library stand-in is left out
    /// unless it has a copy, saved before its photo moved there.
    pub(crate) fn deletions(&self) -> anyhow::Result<Deletions> {
        Ok(Deletions::new(deletions(self.conn)?))
    }

    /// Every file row, ordered by path, handed to `visit` one at a time. An
    /// error from `visit` stops the scan and is returned.
    pub(crate) fn each_file(
        &self,
        visit: impl FnMut(CatalogFile) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        each_catalog_file(self.conn, visit)
    }

    /// Every file row with its stored iCloud checksum and original-bytes
    /// SHA-256 for `kei verify`, ordered by path.
    pub(crate) fn verify_files(&self) -> anyhow::Result<Vec<VerifyFile>> {
        let mut out = Vec::new();
        each_verify_file(self.conn, |file| {
            out.push(file);
            Ok(())
        })?;
        Ok(out)
    }

    /// Every carried-over copy no row has taken over, ordered by path.
    pub(crate) fn listed_imported(&self) -> anyhow::Result<Vec<ImportedCopy>> {
        let mut out = Vec::new();
        self.each_imported(|copy| {
            out.push(copy);
            Ok(())
        })?;
        Ok(out)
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
/// [`file_query`] with what `kei verify` adds: the stored iCloud checksum and
/// the original downloaded bytes' SHA-256. Kept off [`ListedFile`] so provider
/// checksums are never serialized into reports.
const VERIFY_FILE_QUERY: &str = file_query!(", f.checksum, f.source_sha");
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

/// Every file row with what `kei verify` adds to it, ordered by path.
fn each_verify_file(
    conn: &Connection,
    mut visit: impl FnMut(VerifyFile) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(VERIFY_FILE_QUERY)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        visit(VerifyFile {
            file: listed_file(row)?,
            checksum: row.get(15)?,
            source_sha: row.get(16)?,
        })?;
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
    // of the Shared Library stand-ins linked to it. Each album once, however
    // many memberships lead to it; two albums that share a name are both
    // listed.
    let mut albums = conn.prepare(
        "SELECT al.title FROM albums al
         WHERE al.deleted = 0 AND al.is_folder = 0 AND al.title IS NOT NULL
           AND (al.zone, al.name) IN (
             SELECT ms.zone, ms.album FROM memberships ms
             WHERE ms.present = 1 AND (
               (ms.zone = ?1 AND ms.asset = ?2)
               OR (ms.zone, ms.asset) IN
                   (SELECT zone, name FROM assets WHERE link_zone = ?1 AND link_name = ?2)))
         ORDER BY al.title, al.zone, al.name",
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
    // A photo saved before it moved to the Shared Library left a stand-in
    // with a copy, which can be the last one (#1457). The linked photo says
    // whether it was deleted, or the stand-in when kei never saw that photo.
    // `kei reset state` must hand over every record read here: see
    // `deleted_photos.rs`.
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
           AND (a.deleted = 1 OR a.purged = 1 OR COALESCE(m.purged, 0) = 1)
         UNION ALL
         SELECT a.zone, a.name, NULL, json_extract(a.body, '$.fields.dateExpunged.value')
         FROM assets a
         LEFT JOIN assets l ON l.zone = a.link_zone AND l.name = a.link_name
         LEFT JOIN masters lm ON lm.zone = l.zone AND lm.name = l.master
         WHERE a.sparse = 1
           AND EXISTS (SELECT 1 FROM files f WHERE f.zone = a.zone AND f.asset = a.name)
           AND CASE WHEN l.name IS NULL THEN a.deleted = 1 OR a.purged = 1
                    ELSE l.deleted = 1 OR l.purged = 1 OR COALESCE(lm.purged, 0) = 1 END",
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

/// Photos deleted in iCloud, by the identities copies carry.
#[derive(Debug, Default)]
pub(crate) struct Deletions {
    /// By `(zone, asset record name)`, as copy rows name their photo.
    by_asset: HashMap<(String, String), Option<crate::dates::Timestamp>>,
    /// By asset or master record name, as the previous release recorded a
    /// carried-over copy's photo, possibly under another zone.
    by_identity: HashMap<String, Option<crate::dates::Timestamp>>,
}

impl Deletions {
    fn new(deletions: Vec<Deletion>) -> Self {
        let mut out = Self::default();
        for deletion in deletions {
            out.by_identity
                .insert(deletion.name.clone(), deletion.deleted_at);
            if let Some(master) = deletion.master {
                out.by_identity.insert(master, deletion.deleted_at);
            }
            out.by_asset
                .insert((deletion.zone, deletion.name), deletion.deleted_at);
        }
        out
    }

    /// `Some` when the row's photo was deleted, with its date if known.
    pub(crate) fn of_row(
        &self,
        zone: &str,
        asset: &str,
    ) -> Option<Option<crate::dates::Timestamp>> {
        self.by_asset
            .get(&(zone.to_owned(), asset.to_owned()))
            .copied()
    }

    pub(crate) fn of_identity(&self, identity: &str) -> Option<Option<crate::dates::Timestamp>> {
        self.by_identity.get(identity).copied()
    }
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

impl State {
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

/// A file row with what `kei verify` adds to it. Not `Serialize`, so provider
/// checksums cannot be written into reports.
#[derive(Debug)]
pub(crate) struct VerifyFile {
    pub(crate) file: ListedFile,
    /// iCloud's stored `fileChecksum` for this copy's version.
    pub(crate) checksum: String,
    /// SHA-256 of the untouched bytes kei downloaded or proved against iCloud's
    /// checksum, before any embedded metadata write.
    pub(crate) source_sha: Option<String>,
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

    /// The rows behind [`Catalog::deletions`].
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
        self.read_catalog(|catalog| catalog.listed_imported()).await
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

    /// How many saved, wanted copies are recorded, counting copies carried
    /// over from a previous release or a reset that no copy row took over
    /// yet, and up to `limit` of their paths spread evenly through them.
    pub(crate) async fn saved_copy_sample(&self, limit: u64) -> anyhow::Result<(u64, Vec<String>)> {
        self.with(move |conn| saved_copy_sample(conn, limit)).await
    }

    /// Stream `files` once (without joining `assets` or `masters` and without a
    /// SQLite temp sort) to build counts, per-library totals, size/kind totals,
    /// and a deterministic round-robin sample of unmatched planned paths for
    /// `kei import-existing`.
    ///
    /// Only rows in `zones` are included. `dry_run_matched_paths` holds the
    /// planned paths matched during a `--dry-run` adjacent-day or content-match
    /// pass so they are counted as matched rather than unmatched without
    /// mutating the database.
    pub(crate) async fn import_summary(
        &self,
        zones: Vec<String>,
        dry_run_matched_paths: std::collections::HashSet<String>,
        sample_limit: usize,
    ) -> anyhow::Result<ImportSummary> {
        self.with(move |conn| {
            let zone_filter: std::collections::HashSet<String> = zones.into_iter().collect();
            let mut stmt = conn.prepare(
                "SELECT zone, state, rendition, size, path
                 FROM files
                 WHERE wanted = 1 AND state IN ('adopt', 'done', 'pending', 'failed')",
            )?;
            let mut rows = stmt.query([])?;
            let mut out = ImportSummary::default();
            let mut by_zone: std::collections::BTreeMap<String, LibraryImportSummary> =
                std::collections::BTreeMap::new();
            let mut sample_buckets: std::collections::BTreeMap<
                (String, crate::sync_stats::CopyKind),
                Vec<UnmatchedSample>,
            > = std::collections::BTreeMap::new();

            while let Some(row) = rows.next()? {
                let zone: String = row.get(0)?;
                if !zone_filter.contains(&zone) {
                    continue;
                }
                let state: String = row.get(1)?;
                let rendition: String = row.get(2)?;
                let size = u64::try_from(row.get::<_, i64>(3)?)?;
                let path: String = row.get(4)?;

                let matched_in_pass = dry_run_matched_paths.contains(&path);
                if state == "failed" && !matched_in_pass {
                    continue;
                }

                let entry = by_zone
                    .entry(zone.clone())
                    .or_insert_with(|| LibraryImportSummary {
                        zone: zone.clone(),
                        ..LibraryImportSummary::default()
                    });
                match state.as_str() {
                    "adopt" => {
                        out.adopt += 1;
                        entry.adopt += 1;
                    }
                    "done" => {
                        out.done += 1;
                        entry.done += 1;
                    }
                    "pending" if matched_in_pass => {
                        entry.matched_extra += 1;
                    }
                    "failed" => {
                        entry.matched_extra += 1;
                    }
                    "pending" => {
                        out.unmatched += 1;
                        entry.unmatched += 1;
                        out.unmatched_breakdown.record(&rendition, size);
                        if sample_limit > 0 {
                            let kind = crate::sync_stats::CopyKind::from_rendition(&rendition);
                            let bucket = sample_buckets.entry((zone, kind)).or_default();
                            insert_bounded_sample(
                                bucket,
                                UnmatchedSample { path, kind, size },
                                sample_limit,
                            );
                        }
                    }
                    _ => {}
                }
            }

            out.libraries = by_zone.into_values().collect();
            out.unmatched_samples = collect_round_robin_samples(sample_buckets, sample_limit);
            Ok(out)
        })
        .await
    }
}

/// Per-library counts of wanted copies for `kei import-existing`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct LibraryImportSummary {
    pub(crate) zone: String,
    /// Copies planned to adopt at their exact path (`state = 'adopt'`).
    pub(crate) adopt: usize,
    /// Copies matched by `--match-adjacent-days` or `--match-content` during a dry run.
    pub(crate) matched_extra: usize,
    /// Copies recorded as saved (`state = 'done'`).
    pub(crate) done: usize,
    /// Copies still with no local file (`state = 'pending'` and not matched in a dry-run pass).
    pub(crate) unmatched: usize,
}

/// One unmatched copy sampled for the `kei import-existing` diagnostic summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnmatchedSample {
    pub(crate) path: String,
    pub(crate) kind: crate::sync_stats::CopyKind,
    pub(crate) size: u64,
}

/// Streaming summary of wanted copies in `files` for `kei import-existing`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ImportSummary {
    pub(crate) adopt: usize,
    pub(crate) done: usize,
    pub(crate) unmatched: usize,
    pub(crate) unmatched_breakdown: crate::sync_stats::PlannedDownloads,
    pub(crate) libraries: Vec<LibraryImportSummary>,
    pub(crate) unmatched_samples: Vec<UnmatchedSample>,
}

/// Keep the lexicographically smallest `limit` samples in `bucket` (sorted by
/// `path`), skipping anything larger than the current maximum in O(1) time.
fn insert_bounded_sample(bucket: &mut Vec<UnmatchedSample>, sample: UnmatchedSample, limit: usize) {
    if limit == 0 {
        return;
    }
    if bucket.len() == limit && bucket.last().is_some_and(|last| sample.path >= last.path) {
        return;
    }
    let pos = bucket.partition_point(|existing| existing.path < sample.path);
    bucket.insert(pos, sample);
    if bucket.len() > limit {
        bucket.pop();
    }
}

fn collect_round_robin_samples(
    buckets: std::collections::BTreeMap<
        (String, crate::sync_stats::CopyKind),
        Vec<UnmatchedSample>,
    >,
    limit: usize,
) -> Vec<UnmatchedSample> {
    if limit == 0 || buckets.is_empty() {
        return Vec::new();
    }
    let mut queues: Vec<std::collections::VecDeque<UnmatchedSample>> = buckets
        .into_values()
        .map(std::collections::VecDeque::from)
        .collect();
    let mut samples = Vec::with_capacity(limit);
    while samples.len() < limit {
        let mut progressed = false;
        for queue in &mut queues {
            if let Some(item) = queue.pop_front() {
                samples.push(item);
                progressed = true;
                if samples.len() == limit {
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    samples.sort_by(|a, b| a.path.cmp(&b.path));
    samples
}

/// The wanted copies kei expects a file for: saved copies, and copies kept
/// as they were for a [`Hold`].
pub(super) const SAVED_OR_HELD: &str =
    "wanted = 1 AND (state = 'done' OR (state = 'modified' AND held IS NOT NULL))";

/// How many copies kei expects a file for: the wanted copies
/// [`State::copies_to_look_for`] lists, and the carried-over copies
/// [`State::carried_over_to_look_for`] lists. Reads only, so a read-only
/// connection can use it.
pub(crate) fn saved_or_held_count(conn: &Connection) -> anyhow::Result<u64> {
    // State from schema 4 has no `held` column until it is opened for
    // writing; none of its copies is held.
    let sql = if has_column(conn, "files", "held")? {
        format!("SELECT COUNT(*) FROM files WHERE {SAVED_OR_HELD}")
    } else {
        "SELECT COUNT(*) FROM files WHERE wanted = 1 AND state = 'done'".to_owned()
    };
    let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
    let carried = row_count(conn, "imported")?;
    Ok(u64::try_from(count)? + carried)
}

/// See [`State::saved_copy_sample`]. Reads only, so a read-only connection
/// can use it.
pub(crate) fn saved_copy_sample(
    conn: &Connection,
    limit: u64,
) -> anyhow::Result<(u64, Vec<String>)> {
    const SAVED: &str = "files WHERE wanted = 1 AND state = 'done'";
    let saved = row_count(conn, SAVED)?;
    // Carried-over copies are files kei expects in the folder as much as
    // saved ones: until the first full listing takes them over, they are
    // the only record of an upgraded or reset backup. Taking one over
    // deletes its row.
    let carried = row_count(conn, "imported")?;
    let mut paths = spread(conn, SAVED, "id", saved, limit)?;
    let room = limit.saturating_sub(u64::try_from(paths.len())?);
    paths.extend(spread(conn, "imported", "rowid", carried, room)?);
    Ok((saved + carried, paths))
}

fn row_count(conn: &Connection, from: &str) -> anyhow::Result<u64> {
    let count: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM {from}"), [], |row| {
        row.get(0)
    })?;
    Ok(u64::try_from(count)?)
}

/// Up to `limit` paths of the `count` rows of `from`, every step-th row in
/// `order` from the first: old and new copies alike.
fn spread(
    conn: &Connection,
    from: &str,
    order: &str,
    count: u64,
    limit: u64,
) -> anyhow::Result<Vec<String>> {
    if count == 0 || limit == 0 {
        return Ok(Vec::new());
    }
    let step = count.div_ceil(limit);
    let mut stmt = conn.prepare(&format!(
        "SELECT path FROM (
             SELECT path, ROW_NUMBER() OVER (ORDER BY {order}) - 1 AS n FROM {from}
         ) WHERE n % ?1 = 0 LIMIT ?2"
    ))?;
    let paths = stmt
        .query_map(
            params![i64::try_from(step)?, i64::try_from(limit)?],
            |row| row.get(0),
        )?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(paths)
}
