//! What iCloud reported: zone positions, albums, smart folder members, and the
//! records that need planning.

use anyhow::Context;
use rusqlite::{OptionalExtension, params};

use crate::icloud::photos::feed::{AlbumParent, Observation};

use super::State;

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

/// `burstFlags` bits of a frame the user kept and of a burst's key frame.
/// The meanings are read from libraries compared with the Photos app; a
/// frame with either bit, or with no flags, is never left out because of
/// another frame of its burst, only as a merged copy.
pub(crate) const BURST_KEPT: i64 = 8;
pub(crate) const BURST_KEY: i64 = 16;

/// SQL over `assets a` joined with its master `m`: a live [`FOLD_CANDIDATE`]
/// the library view could leave out by its own fields, a merged copy
/// (`remappedRef`) or a burst frame nobody kept. Matches
/// `plan::FoldFacts`, which reads the same fields.
fn may_be_left_out() -> String {
    format!(
        "({FOLD_CANDIDATE} AND COALESCE(m.purged, 0) = 0
         AND (json_extract(a.body, '$.fields.remappedRef.value.recordName') IS NOT NULL
             OR (json_extract(a.body, '$.fields.burstId.value') IS NOT NULL
                 AND COALESCE(json_extract(a.body, '$.fields.burstFlags.value'), 0) != 0
                 AND (json_extract(a.body, '$.fields.burstFlags.value') & {}) = 0)))",
        BURST_KEPT | BURST_KEY
    )
}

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
    /// The fold candidates a cycle without the library view plans: those
    /// that cannot be left out by their own fields (see
    /// [`State::may_be_left_out_waiting`]).
    FoldableWithoutView,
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

/// Which records on a page kei skipped as malformed and which it read.
#[derive(Debug, Default)]
pub(crate) struct PageRecords {
    pub(crate) skipped: Vec<String>,
    pub(crate) read: Vec<String>,
    /// The page starts a listing from the start of the zone.
    pub(crate) from_start: bool,
}

/// `kv` keys of skipped records: the prefix, the zone, `:` and the record
/// name.
fn skipped_record_key(zone: &str, name: &str) -> String {
    format!("skipped_record:{zone}:{name}")
}

/// The keys from `prefix`, which ends in `:`, up to the first key past every
/// key that starts with it, so a range query uses the `kv` index.
fn key_range(prefix: &str) -> [String; 2] {
    let end = format!("{};", prefix.trim_end_matches(':'));
    [prefix.to_owned(), end]
}

impl State {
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

    /// [`Self::relist`] every zone where kei has an album or folder on record
    /// as inside a folder. Returns how many.
    pub(crate) async fn relist_zones_with_folders(&self) -> anyhow::Result<usize> {
        self.with(|conn| {
            Ok(conn.execute(
                "UPDATE zones SET position = NULL WHERE position IS NOT NULL
                     AND zone IN (SELECT zone FROM albums WHERE parent IS NOT NULL)",
                [],
            )?)
        })
        .await
    }

    /// [`Self::commit_listing_page`] for a page with no skipped records.
    #[cfg(test)]
    pub(crate) async fn commit_page(
        &self,
        zone: &str,
        observations: Vec<Observation>,
        position: String,
        caught_up: bool,
    ) -> anyhow::Result<()> {
        self.commit_listing_page(
            zone,
            observations,
            position,
            caught_up,
            PageRecords::default(),
        )
        .await
    }

    /// Store one page's observations and the position after it, atomically,
    /// with which records on the page kei skipped as malformed, so the
    /// backup stays incomplete until iCloud sends them in a form kei can
    /// read.
    // CONTRACT: POSITION_COMMITS_WITH_OBSERVATIONS
    // The zone position moves only in the transaction that records the page
    // it covers; downloads stay owed rows that survive a restart.
    pub(crate) async fn commit_listing_page(
        &self,
        zone: &str,
        observations: Vec<Observation>,
        position: String,
        caught_up: bool,
        records: PageRecords,
    ) -> anyhow::Result<()> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let tx = conn.transaction()?;
            for observation in observations {
                apply_observation(&tx, &zone, observation)?;
            }
            // A listing from the start reads every record again, so the
            // records skipped in earlier listings are counted afresh.
            let range = key_range(&skipped_record_key(&zone, ""));
            if records.from_start {
                tx.execute("DELETE FROM kv WHERE key >= ?1 AND key < ?2", range.clone())?;
            }
            // Skipped records are rare, so a page's records are looked up
            // only when the zone has one.
            let any_skipped: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM kv WHERE key >= ?1 AND key < ?2)",
                range,
                |row| row.get(0),
            )?;
            if any_skipped {
                let mut delete = tx.prepare_cached("DELETE FROM kv WHERE key = ?1")?;
                for name in &records.read {
                    delete.execute([skipped_record_key(&zone, name)])?;
                }
            }
            for name in records.skipped.iter().filter(|name| !name.is_empty()) {
                tx.execute(
                    "INSERT OR IGNORE INTO kv (key, value) VALUES (?1, '')",
                    [skipped_record_key(&zone, name)],
                )?;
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

    /// Records iCloud sent in `zones` that kei skipped as malformed and has
    /// not read since.
    pub(crate) async fn skipped_records(&self, zones: &[String]) -> anyhow::Result<u64> {
        let ranges: Vec<[String; 2]> = zones
            .iter()
            .map(|zone| key_range(&skipped_record_key(zone, "")))
            .collect();
        self.with(move |conn| {
            let mut count =
                conn.prepare_cached("SELECT COUNT(*) FROM kv WHERE key >= ?1 AND key < ?2")?;
            let mut total = 0;
            for range in ranges {
                let zone: i64 = count.query_row(range, |row| row.get(0))?;
                total += u64::try_from(zone)?;
            }
            Ok(total)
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
            Some(DirtyPart::FoldableWithoutView) => {
                format!(
                    "a.dirty = 1 AND {FOLD_CANDIDATE} AND NOT {}",
                    may_be_left_out()
                )
            }
        };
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

    /// Marked records in the zone that the library view could leave out:
    /// without the view they wait, still marked, so a saved copy is never
    /// made of a photo the Photos app hides (#1372).
    pub(crate) async fn may_be_left_out_waiting(&self, zone: &str) -> anyhow::Result<u64> {
        let zone = zone.to_owned();
        self.with(move |conn| {
            let count: i64 = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM assets a
                     LEFT JOIN masters m ON m.zone = a.zone AND m.name = a.master
                     WHERE a.zone = ?1 AND a.dirty = 1 AND {}",
                    may_be_left_out()
                ),
                [zone],
                |row| row.get(0),
            )?;
            Ok(u64::try_from(count)?)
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

    /// Mark every photo in iCloud that has no wanted copy for planning, so
    /// one that was left out in silence is reported (#1491). Merged
    /// duplicates and burst frames stay as they are: most have no copy on
    /// purpose, and planning them reads the library view.
    pub(crate) async fn mark_without_copies_dirty(&self) -> anyhow::Result<u64> {
        self.with(|conn| {
            let marked = conn.execute(
                &format!(
                    "UPDATE assets AS a SET dirty = 1
                     WHERE a.dirty = 0 AND a.sparse = 0 AND a.deleted = 0 AND a.purged = 0
                       AND NOT {FOLDABLE}
                       AND NOT EXISTS (SELECT 1 FROM files f WHERE f.zone = a.zone
                                       AND f.asset = a.name AND f.wanted = 1)"
                ),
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
}

impl State {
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
}

/// Which records that depend on a photo [`mark_fold_dependents`] marks.
#[derive(Clone, Copy)]
pub(super) enum Dependents {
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
pub(super) fn mark_fold_dependents(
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

/// The name and parent kei has on record for an album or folder: what planning
/// places it by. `None` while iCloud has not sent it.
type Place = (Option<String>, Option<String>);

fn recorded_place(
    tx: &rusqlite::Transaction<'_>,
    zone: &str,
    name: &str,
) -> anyhow::Result<Option<Place>> {
    Ok(tx
        .query_row(
            "SELECT title, parent FROM albums WHERE zone = ?1 AND name = ?2",
            params![zone, name],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Mark the photos in every album below `folder` for planning.
fn mark_albums_below_dirty(
    tx: &rusqlite::Transaction<'_>,
    zone: &str,
    folder: &str,
) -> anyhow::Result<()> {
    // `UNION` drops repeats, so a loop of folders ends. `CROSS JOIN` keeps
    // SQLite from scanning every album of the zone for each step.
    let below = tx
        .prepare(
            "WITH RECURSIVE below(name) AS (
                 SELECT name FROM albums WHERE zone = ?1 AND parent = ?2
                 UNION
                 SELECT al.name FROM below CROSS JOIN albums al
                 ON al.zone = ?1 AND al.parent = below.name)
             SELECT name FROM below",
        )?
        .query_map(params![zone, folder], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for album in below {
        mark_members_dirty(tx, zone, &album)?;
    }
    Ok(())
}

/// Mark the photos in an album for planning, also those that stand-ins put
/// there.
fn mark_members_dirty(
    tx: &rusqlite::Transaction<'_>,
    zone: &str,
    album: &str,
) -> anyhow::Result<()> {
    tx.execute(
        "UPDATE assets SET dirty = 1 WHERE zone = ?1 AND name IN
             (SELECT asset FROM memberships WHERE zone = ?1 AND album = ?2)",
        params![zone, album],
    )?;
    tx.execute(
        "UPDATE assets SET dirty = 1 WHERE (zone, name) IN
             (SELECT a.link_zone, a.link_name FROM assets a
              JOIN memberships ms ON ms.zone = a.zone AND ms.asset = a.name
              WHERE ms.zone = ?1 AND ms.album = ?2)",
        params![zone, album],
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
            let before = recorded_place(tx, zone, &name)?;
            let (old_title, old_parent) = before.clone().unwrap_or_default();
            // What a record leaves out still holds from before.
            let place: Place = (
                title.or(old_title),
                match parent {
                    AlbumParent::Unsent => old_parent,
                    AlbumParent::TopLevel => None,
                    AlbumParent::Folder(parent) => Some(parent),
                },
            );
            tx.execute(
                "INSERT INTO albums (zone, name, title, parent, is_folder, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (zone, name) DO UPDATE SET
                     title = excluded.title,
                     parent = excluded.parent,
                     is_folder = CASE WHEN excluded.deleted = 1 THEN albums.is_folder ELSE excluded.is_folder END,
                     deleted = excluded.deleted",
                params![
                    zone,
                    name,
                    place.0,
                    place.1,
                    i64::from(is_folder),
                    i64::from(deleted)
                ],
            )?;
            mark_members_dirty(tx, zone, &name)?;
            // The settings can match an album by its whole path, and an album
            // below a folder iCloud had not sent could not be placed at all
            // (#1485, #1488). So a folder that arrives, is renamed or moves
            // changes the answer for every album below it.
            if before.as_ref() != Some(&place) {
                mark_albums_below_dirty(tx, zone, &name)?;
            }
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
            // iCloud sends no type with a purged record, so it can be an
            // album too.
            let albums = tx.execute(
                "UPDATE albums SET deleted = 1 WHERE zone = ?1 AND name = ?2 AND deleted = 0",
                params![zone, name],
            )?;
            if albums > 0 {
                mark_members_dirty(tx, zone, &name)?;
            }
        }
    }
    Ok(())
}
