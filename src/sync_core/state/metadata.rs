//! Owed metadata writes and their receipts.

use rusqlite::{OptionalExtension, params};

use super::State;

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

/// Metadata writes still due on saved copies, from durable state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct MetadataBacklog {
    /// Retried by the next metadata pass.
    pub(crate) owed: u64,
    /// The writer refused the file's layout; needs the user.
    pub(crate) refused: u64,
}

impl State {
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
}

impl State {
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
}
