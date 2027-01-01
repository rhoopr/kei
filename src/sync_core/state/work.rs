//! The work queue: owed copies, their outcomes, holds and retries.

use rusqlite::{OptionalExtension, params};

use super::carried_over::SavedCopy;
use super::plans::{FILE_COLUMNS, file_row};
use super::reports::SAVED_OR_HELD;
use super::{FileRow, State};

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

/// The columns a file found in place sets when its bytes (`?2`) are
/// recorded: not as bytes kei downloaded, with nothing pending and its
/// metadata owed again.
const FOUND_BYTES: &str = "sha256 = ?2, source_sha = NULL, last_error = NULL,
    pending_sha = NULL, pending_fields = NULL,
    meta_dirty = 1, meta_hash = NULL, meta_fields = NULL";

/// The query behind [`State::work`]. A failed copy waits until its retry
/// time. SQLite uses the `files_owed` index only while the query repeats the
/// index's `state IN` condition as written there.
pub(super) fn work_query() -> String {
    format!(
        "{FILE_COLUMNS} WHERE zone = ?1 AND wanted = 1 AND id > ?2
         AND state IN ('pending', 'adopt', 'failed')
         AND (state != 'failed' OR retry_at IS NULL OR retry_at <= ?4)
         ORDER BY id LIMIT ?3"
    )
}

impl State {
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
            let mut stmt = conn.prepare(&work_query())?;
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

    /// Take ownership of a file kei found already in place.
    ///
    /// When `proven` is true, the file's bytes matched iCloud's `fileChecksum`,
    /// so `source_sha` records `sha256` and `may_replace` is granted. Otherwise
    /// `source_sha` stays `NULL` (kei cannot prove the bytes came from iCloud):
    /// `grant` lets kei replace or rewrite it later, as `kei import-existing`
    /// does, and without `grant` the copy keeps the permission its row was
    /// planned with.
    pub(crate) async fn mark_adopted(
        &self,
        id: i64,
        sha256: &str,
        grant: bool,
        proven: bool,
    ) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'done', sha256 = ?2,
                     source_sha = CASE WHEN ?4 THEN ?2 ELSE NULL END,
                     last_error = NULL, pending_sha = NULL, pending_fields = NULL,
                     meta_dirty = 1, meta_hash = NULL, meta_fields = NULL,
                     may_replace = CASE WHEN ?3 OR ?4 THEN 1 ELSE may_replace END,
                     held = NULL
                 WHERE id = ?1",
                params![id, sha256, grant, proven],
            )?;
            Ok(())
        })
        .await
    }

    /// Record the bytes of a file found in place that no longer has the
    /// size of the version iCloud has, and keep it as not written by kei,
    /// in one write: it is the user's until they hand it over.
    pub(crate) async fn hold_found(&self, id: i64, sha256: &str) -> anyhow::Result<()> {
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            conn.execute(
                &format!(
                    "UPDATE files SET state = 'modified', {FOUND_BYTES},
                         may_replace = 0, held = ?3
                     WHERE id = ?1"
                ),
                params![id, sha256, Hold::NotWritten.as_str()],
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

    /// Owe a copy whose found file went away as a download. The copy kei
    /// downloads is kei's, so it is not taken for a found file again.
    pub(crate) async fn mark_pending(&self, id: i64) -> anyhow::Result<()> {
        self.with(move |conn| {
            conn.execute(
                "UPDATE files SET state = 'pending', may_replace = 1 WHERE id = ?1",
                [id],
            )?;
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
}

impl State {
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
            crate::kill_point::reached("folder-move-before-commit");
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

    /// Count unmaterialized pending or failed copies across `zones`.
    pub(crate) async fn pending_adoption_candidate_count(
        &self,
        zones: Vec<String>,
    ) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT COUNT(*)
                 FROM files f
                 JOIN assets a ON a.zone = f.zone AND a.name = f.asset
                 WHERE f.zone = ?1 AND f.wanted = 1
                   AND f.state IN ('pending', 'failed')
                   AND f.sha256 IS NULL AND f.source_sha IS NULL",
            )?;
            let mut total = 0_u64;
            for zone in &zones {
                let count: i64 = stmt.query_row([zone], |row| row.get(0))?;
                total += u64::try_from(count)?;
            }
            Ok(total)
        })
        .await
    }

    /// One keyset-paginated page of unmaterialized pending or failed copies in
    /// `zone` after `after_id`, reading only capture date and timezone offset
    /// from `assets.body` (avoiding full JSON deserialization and `masters`
    /// joins so memory stays bounded on large libraries).
    pub(crate) async fn pending_adoption_candidates_page(
        &self,
        zone: &str,
        after_id: i64,
        limit: usize,
    ) -> anyhow::Result<Vec<PendingCandidateRow>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT f.id, f.zone, f.album, f.path, f.size, f.checksum,
                        f.state = 'failed',
                        json_extract(a.body, '$.fields.assetDate.value'),
                        json_extract(a.body, '$.fields.timeZoneOffset.value')
                 FROM files f
                 JOIN assets a ON a.zone = f.zone AND a.name = f.asset
                 WHERE f.zone = ?1 AND f.id > ?2 AND f.wanted = 1
                   AND f.state IN ('pending', 'failed')
                   AND f.sha256 IS NULL AND f.source_sha IS NULL
                 ORDER BY f.id LIMIT ?3",
            )?;
            let rows = stmt
                .query_map(params![zone, after_id, i64::try_from(limit)?], |row| {
                    let size: i64 = row.get(4)?;
                    let asset_date_ms: Option<f64> = row.get::<_, Option<f64>>(7).ok().flatten();
                    let tz_i64: Option<i64> = row.get::<_, Option<i64>>(8).ok().flatten();
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        size,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)? != 0,
                        asset_date_ms,
                        tz_i64,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut out = Vec::with_capacity(rows.len());
            for (id, zone, album, path, size, checksum, was_failed, asset_date_ms, tz_i64) in rows {
                out.push(PendingCandidateRow {
                    id,
                    zone,
                    album,
                    path,
                    size: u64::try_from(size)?,
                    checksum,
                    was_failed,
                    asset_date_ms,
                    timezone_offset: tz_i64.and_then(|v| i32::try_from(v).ok()),
                });
            }
            Ok(out)
        })
        .await
    }

    /// One keyset-paginated page of unmaterialized pending or failed copies in
    /// `zone` after `after_id` for full-folder content matching.
    pub(crate) async fn pending_content_candidates_page(
        &self,
        zone: &str,
        after_id: i64,
        limit: usize,
    ) -> anyhow::Result<Vec<ContentCandidateRow>> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, zone, path, size, checksum, state = 'failed'
                 FROM files
                 WHERE zone = ?1 AND id > ?2 AND wanted = 1
                   AND state IN ('pending', 'failed')
                   AND sha256 IS NULL AND source_sha IS NULL
                 ORDER BY id LIMIT ?3",
            )?;
            let rows = stmt
                .query_map(params![zone, after_id, i64::try_from(limit)?], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)? != 0,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            let mut out = Vec::with_capacity(rows.len());
            for (id, zone, path, size, checksum, was_failed) in rows {
                out.push(ContentCandidateRow {
                    id,
                    zone,
                    path,
                    size: u64::try_from(size)?,
                    checksum,
                    was_failed,
                });
            }
            Ok(out)
        })
        .await
    }

    /// Count wanted `files` rows in `done` and `pending` states across `zones`
    /// without loading the whole table into memory.
    pub(crate) async fn zone_wanted_state_counts(
        &self,
        zones: Vec<String>,
    ) -> anyhow::Result<ZoneFileCounts> {
        self.with(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT state, COUNT(*)
                 FROM files
                 WHERE zone = ?1 AND wanted = 1 AND state IN ('done', 'pending')
                 GROUP BY state",
            )?;
            let mut counts = ZoneFileCounts::default();
            for zone in &zones {
                let mut rows = stmt.query([zone])?;
                while let Some(row) = rows.next()? {
                    let state: String = row.get(0)?;
                    let count = usize::try_from(row.get::<_, i64>(1)?)?;
                    match state.as_str() {
                        "done" => counts.done += count,
                        "pending" => counts.pending += count,
                        _ => {}
                    }
                }
            }
            Ok(counts)
        })
        .await
    }

    /// Record a pending copy at an existing local path whose bytes matched
    /// iCloud's checksum (`sha256` is the SHA-256 of those exact bytes).
    ///
    /// Atomically updates only an unmaterialized row (`sha256 IS NULL`,
    /// `source_sha IS NULL`) and refuses to claim a `path_key` already held by
    /// another `files` row or carried-over copy.
    // CONTRACT: ADJACENT_DAY_ADOPTION_REQUIRES_ICLOUD_CHECKSUM
    // CONTRACT: CONTENT_ADOPTION_REQUIRES_ICLOUD_CHECKSUM
    // State updates an unmaterialized pending copy to an existing path only
    // with the verified SHA-256 recorded as both `sha256` and `source_sha`,
    // while no other `files` or `imported` row holds the destination path key.
    pub(crate) async fn adopt_verified_at_path(
        &self,
        id: i64,
        path: &str,
        sha256: &str,
    ) -> anyhow::Result<bool> {
        let path = path.to_owned();
        let path_key = crate::download::paths::path_key(&path);
        let sha256 = sha256.to_owned();
        self.with(move |conn| {
            let changed = conn.execute(
                "UPDATE files
                 SET path = ?2, path_key = ?3, state = 'done',
                     sha256 = ?4, source_sha = ?4,
                     last_error = NULL, attempts = 0, retry_at = NULL,
                     pending_sha = NULL, pending_fields = NULL,
                     meta_dirty = 1, meta_hash = NULL, meta_fields = NULL,
                     may_replace = 1, held = NULL
                 WHERE id = ?1 AND wanted = 1
                   AND state IN ('pending', 'failed')
                   AND sha256 IS NULL AND source_sha IS NULL
                   AND NOT EXISTS (SELECT 1 FROM files WHERE path_key = ?3 AND id != ?1)
                   AND NOT EXISTS (SELECT 1 FROM imported WHERE path_key = ?3)",
                params![id, path, path_key, sha256],
            )?;
            Ok(changed > 0)
        })
        .await
    }
}

/// Counts of wanted `done` and `pending` rows across a set of zones.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ZoneFileCounts {
    pub(crate) done: usize,
    pub(crate) pending: usize,
}

/// An unmaterialized pending copy eligible for adjacent-day candidate
/// discovery, with only the capture date and timezone offset needed to render
/// its placement folders.
#[derive(Debug, Clone)]
pub(crate) struct PendingCandidateRow {
    pub(crate) id: i64,
    pub(crate) zone: String,
    pub(crate) album: String,
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) checksum: String,
    pub(crate) was_failed: bool,
    pub(crate) asset_date_ms: Option<f64>,
    pub(crate) timezone_offset: Option<i32>,
}

/// An unmaterialized pending copy eligible for full-folder content matching.
#[derive(Debug, Clone)]
pub(crate) struct ContentCandidateRow {
    pub(crate) id: i64,
    pub(crate) zone: String,
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) checksum: String,
    pub(crate) was_failed: bool,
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
