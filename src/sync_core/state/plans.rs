//! Planned copies: path keys, claims on files found in place, and applying plans
//! to the files table.

use rusqlite::{OptionalExtension, params};

use crate::download::paths;

use super::carried_over::ImportedCopy;
use super::observations::{Dependents, mark_fold_dependents};
use super::{FileRow, FileState, State};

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

/// Who holds a folded `path_key` across `files` and `imported`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathKeyOwner {
    /// Neither `files` nor `imported` holds this key.
    Free,
    /// Exactly one unmaterialized wanted pending or failed `files` row holds
    /// this key, and no `imported` row holds it.
    PendingRow(i64),
    /// Held by a materialized row, an `imported` row, an unwanted row, or
    /// multiple rows.
    Taken,
}

impl State {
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

    /// Whether another copy row (not `row_id`), or a carried-over copy not yet
    /// taken over, holds a path whose [`paths::path_key`] is `key`.
    pub(crate) async fn path_key_taken_by_other(
        &self,
        key: &str,
        row_id: i64,
    ) -> anyhow::Result<bool> {
        let key = key.to_owned();
        self.with(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM files WHERE path_key = ?1 AND id != ?2)
                     OR EXISTS (SELECT 1 FROM imported WHERE path_key = ?1)",
                params![key, row_id],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// Classify who holds `key` across `files` and `imported`.
    pub(crate) async fn path_key_owner(&self, key: &str) -> anyhow::Result<PathKeyOwner> {
        let key = key.to_owned();
        self.with(move |conn| {
            let imported: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM imported WHERE path_key = ?1)",
                [&key],
                |row| row.get(0),
            )?;
            if imported {
                return Ok(PathKeyOwner::Taken);
            }
            let mut stmt = conn.prepare_cached(
                "SELECT id, wanted, state, sha256 IS NULL AND source_sha IS NULL
                 FROM files
                 WHERE path_key = ?1
                 LIMIT 2",
            )?;
            let rows = stmt
                .query_map([&key], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            match rows.as_slice() {
                [] => Ok(PathKeyOwner::Free),
                [(id, wanted, state, unmaterialized)]
                    if *wanted != 0
                        && matches!(state.as_str(), "pending" | "failed")
                        && *unmaterialized != 0 =>
                {
                    Ok(PathKeyOwner::PendingRow(*id))
                }
                _ => Ok(PathKeyOwner::Taken),
            }
        })
        .await
    }

    /// Whether a copy row, or a carried-over copy not yet taken over, holds
    /// a path whose [`paths::path_key`] is `key` and recorded `sha256` for
    /// its file.
    pub(crate) async fn recorded_at_key(&self, key: &str, sha256: &str) -> anyhow::Result<bool> {
        let (key, sha256) = (key.to_owned(), sha256.to_owned());
        self.with(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM files WHERE path_key = ?1 AND sha256 = ?2)
                     OR EXISTS (SELECT 1 FROM imported WHERE path_key = ?1 AND sha256 = ?2)",
                [key, sha256],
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
    /// could be either photo's. Returns the row, its photo's master record
    /// name (or asset record name while the master is unknown), and the
    /// holder's iCloud checksum.
    pub(crate) async fn found_file_claim(
        &self,
        path: &str,
        size: u64,
        checksum: &str,
        zone: &str,
        asset: &str,
    ) -> anyhow::Result<Option<(i64, String, String)>> {
        let (path, checksum) = (path.to_owned(), checksum.to_owned());
        let (zone, asset) = (zone.to_owned(), asset.to_owned());
        self.with(move |conn| {
            Ok(conn
                .query_row(
                    &format!(
                        "SELECT files.id, COALESCE(assets.master, files.asset), files.checksum
                         FROM files
                         LEFT JOIN assets
                             ON assets.zone = files.zone AND assets.name = files.asset
                         WHERE files.path = ?1 AND files.size = ?2 AND files.checksum != ?3
                             AND NOT (files.zone = ?4 AND files.asset = ?5)
                             AND {FOUND_FILE_CLAIM}"
                    ),
                    params![path, i64::try_from(size)?, checksum, zone, asset],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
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

    /// Paths of every copy kei placed in an album's folder. A photo from the
    /// Shared Library is in another zone than its album, so only the
    /// album's record name tells.
    pub(crate) async fn album_copy_paths(&self, album: &str) -> anyhow::Result<Vec<String>> {
        let album = album.to_owned();
        self.with(move |conn| {
            Ok(conn
                .prepare("SELECT path FROM files WHERE album = ?1")?
                .query_map([album], |row| row.get(0))?
                .collect::<Result<_, _>>()?)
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
}

pub(super) const FILE_COLUMNS: &str = "SELECT id, zone, asset, rendition, album, path, size, checksum, sha256, state, attempts, pending_sha, slot, wanted, may_replace, meta_temp, held IS NOT NULL, source_sha FROM files";

pub(super) fn file_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<anyhow::Result<FileRow>> {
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
            source_sha: row.get(17)?,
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
