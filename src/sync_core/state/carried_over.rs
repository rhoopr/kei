//! Copies carried over from an earlier state, and the leftovers nothing took over.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};

use crate::download::paths;

use super::plans::WantedFile;
use super::{FileState, State};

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

/// `imported` columns in the order [`imported_from_row`] reads them.
pub(super) const IMPORTED_COLUMNS: &str = "path, zone, master, rendition, size, sha256, checksum, source_sha, meta_fields, meta_hash, may_replace";

/// The `iCloud` checksum a carried-over copy gets when its row was owed or
/// locally modified. iCloud never sends an empty checksum, so the takeover
/// leaves the copy owed with its recorded bytes, as it was.
pub(crate) const OWED_CHECKSUM: &str = "";

pub(super) fn imported_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ImportedCopy> {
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

impl State {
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

    /// Paths of the carried-over copies the upgrade's cleanup may retire:
    /// all but those whose photo still waits to be planned in one of
    /// `zones`, the selected libraries.
    // CONTRACT: UNKNOWN_PROVIDER_IDENTITY_REMAINS_PENDING
    // A photo without its master record stays marked until the master
    // arrives, so its carried-over copy outlasts the cleanup and is taken
    // over then. As in `imported_copies`, the copy may name the asset or its
    // master, and the zone it recorded is not compared.
    pub(crate) async fn retirable_imported(
        &self,
        zones: Vec<String>,
    ) -> anyhow::Result<Vec<String>> {
        self.with(move |conn| {
            let mut waiting = HashSet::new();
            let mut stmt = conn.prepare(
                "SELECT a.zone, a.name, a.master FROM assets a
                 LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
                 WHERE a.dirty = 1 AND a.sparse = 0 AND a.purged = 0
                   AND COALESCE(m.purged, 0) = 0",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if zones.contains(&row.get::<_, String>(0)?) {
                    waiting.insert(row.get::<_, String>(1)?);
                    waiting.extend(row.get::<_, Option<String>>(2)?);
                }
            }
            let mut stmt = conn.prepare("SELECT path, master FROM imported ORDER BY path")?;
            let mut rows = stmt.query([])?;
            let mut retirable = Vec::new();
            while let Some(row) = rows.next()? {
                if !waiting.contains(&row.get::<_, String>(1)?) {
                    retirable.push(row.get(0)?);
                }
            }
            Ok(retirable)
        })
        .await
    }

    /// End the takeover of the carried-over copies at `retired`, as `(path,
    /// file still on disk)`. Those no row took over whose file is on disk
    /// are kept as leftovers for `status` to report; the rest are dropped.
    /// Files stay on disk either way. Returns the number of leftovers
    /// recorded.
    pub(crate) async fn retire_imported(
        &self,
        retired: Vec<(String, bool)>,
    ) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut kept = 0u64;
            {
                let mut keep = tx.prepare(
                    "INSERT OR IGNORE INTO leftovers (path, zone, rendition, size, sha256)
                     SELECT path, zone, rendition, size, sha256 FROM imported i
                     WHERE i.path = ?1
                       AND NOT EXISTS (SELECT 1 FROM files f WHERE f.path = i.path)",
                )?;
                let mut drop = tx.prepare("DELETE FROM imported WHERE path = ?1")?;
                for (path, on_disk) in &retired {
                    if *on_disk {
                        kept += u64::try_from(keep.execute([path])?)?;
                    }
                    drop.execute([path])?;
                }
            }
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

    /// Forget the carried-over copies at `paths`, whose files are gone, so
    /// the download folder check stops expecting them. Their photos are
    /// downloaded as new copies, as they would be anyway. Returns how many
    /// were forgotten.
    pub(crate) async fn forget_imported(&self, paths: Vec<String>) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let mut forgotten = 0;
            {
                let mut forget = tx.prepare("DELETE FROM imported WHERE path = ?1")?;
                for path in &paths {
                    forgotten += u64::try_from(forget.execute([path])?)?;
                }
            }
            tx.commit()?;
            Ok(forgotten)
        })
        .await
    }

    /// Carried-over copies, as a changed download folder is checked against
    /// them, ordered by path. Each size is the file's length when it was
    /// recorded; it is checked alone only while the recorded hash is still
    /// the downloaded bytes' hash, or when there is no hash to compare.
    pub(crate) async fn carried_over_to_look_for(&self) -> anyhow::Result<Vec<SavedCopy>> {
        self.with(|conn| {
            let mut stmt = conn.prepare(
                "SELECT path, size, sha256, sha256 IS NULL OR sha256 IS source_sha
                 FROM imported ORDER BY path",
            )?;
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
