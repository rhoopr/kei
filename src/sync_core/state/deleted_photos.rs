//! Copies of photos deleted in iCloud, and the photos' records, handed from
//! one state to the next by `kei reset state` (#1479).

use std::sync::Arc;

use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};

use super::State;

/// `assets` columns a reset hands over. `dirty` is left out, so the photo is
/// marked and the first cycle plans it once more.
const ASSET_COLUMNS: &[&str] = &[
    "zone",
    "name",
    "master",
    "body",
    "deleted",
    "hidden",
    "purged",
    "sparse",
    "link_zone",
    "link_name",
];

/// `masters` columns a reset hands over: all of them.
const MASTER_COLUMNS: &[&str] = &["zone", "name", "body", "purged"];

/// `files` columns a reset hands over: what the copy is and what kei may do
/// with it. Failed attempts and receipts are left out: the reset settles
/// replacements first, and forgets a metadata write's temporary file.
const FILE_COLUMNS: &[&str] = &[
    "zone",
    "asset",
    "rendition",
    "album",
    "slot",
    "path",
    "size",
    "checksum",
    "sha256",
    "state",
    "wanted",
    "source_sha",
    "meta_dirty",
    "meta_fields",
    "meta_hash",
    "may_replace",
    "held",
    "path_key",
];

/// Zone and name of the photo of the copy at `?1`. A Shared Library stand-in
/// comes with the photo it links to, which says whether that photo was deleted
/// (#1457).
const PHOTOS: &str = "(SELECT f.zone AS photo_zone, f.asset AS photo_name
      FROM files f WHERE f.path = ?1
      UNION ALL
      SELECT a.link_zone, a.link_name FROM files f
      JOIN assets a ON a.zone = f.zone AND a.name = f.asset
      WHERE f.path = ?1 AND a.link_name IS NOT NULL)
     JOIN assets ON zone = photo_zone AND name = photo_name";

impl State {
    /// Copy the copy rows at `paths`, with the records of their photos, from
    /// `old`, whose photos count as removed for good until a listing reports
    /// them. `self` holds no photo yet. Returns how many copies were stored.
    pub(crate) async fn copy_deleted_photos(
        &self,
        old: &Self,
        paths: Vec<String>,
    ) -> anyhow::Result<u64> {
        let old = Arc::clone(&old.conn);
        self.with(move |conn| {
            let old = old
                .lock()
                .map_err(|_poisoned| anyhow::anyhow!("Sync state lock was poisoned"))?;
            let tx = conn.transaction()?;
            let masters =
                format!("masters WHERE (zone, name) IN (SELECT zone, master FROM {PHOTOS})");
            // Two copies can share a record, so one already here is kept.
            let copy = |insert, columns, from| copy_rows(&old, &tx, insert, columns, from, &paths);
            copy("INSERT OR IGNORE INTO assets", ASSET_COLUMNS, PHOTOS)?;
            copy("INSERT OR IGNORE INTO masters", MASTER_COLUMNS, &masters)?;
            let copies = copy("INSERT INTO files", FILE_COLUMNS, "files WHERE path = ?1")?;
            // iCloud may have removed the photo for good since, which no
            // listing would say, and a copy in the Recently Deleted folder
            // would stay wanted forever. The next listing clears this for a
            // photo iCloud still has.
            tx.execute("UPDATE assets SET purged = 1 WHERE deleted = 1", [])?;
            tx.commit()?;
            Ok(copies)
        })
        .await
    }
}

/// Copy `columns` of the rows `from` finds in `old` for each of `paths`, one
/// row in memory at a time. Returns how many rows were stored.
fn copy_rows(
    old: &Connection,
    new: &Connection,
    insert: &str,
    columns: &[&str],
    from: &str,
    paths: &[String],
) -> anyhow::Result<u64> {
    let values = vec!["?"; columns.len()].join(", ");
    let columns = columns.join(", ");
    let mut read = old.prepare(&format!("SELECT {columns} FROM {from}"))?;
    let mut write = new.prepare(&format!("{insert} ({columns}) VALUES ({values})"))?;
    let mut stored = 0;
    for path in paths {
        let mut rows = read.query([path])?;
        while let Some(row) = rows.next()? {
            let values = (0..row.as_ref().column_count())
                .map(|column| row.get(column))
                .collect::<rusqlite::Result<Vec<Value>>>()?;
            stored += u64::try_from(write.execute(params_from_iter(values))?)?;
        }
    }
    Ok(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reset would silently lose a column missing here, for the copies of
    /// deleted photos only, so a new column has to be listed as handed over
    /// or left out.
    #[tokio::test]
    async fn every_column_is_handed_over_or_left_out_on_purpose() {
        let state = State::open_in_memory().unwrap();
        let tables: [(&str, &[&str], &[&str]); 3] = [
            ("assets", ASSET_COLUMNS, &["dirty"]),
            ("masters", MASTER_COLUMNS, &[]),
            (
                "files",
                FILE_COLUMNS,
                &[
                    "id",
                    "attempts",
                    "last_error",
                    "retry_at",
                    "pending_sha",
                    "pending_fields",
                    "meta_temp",
                ],
            ),
        ];
        for (table, handed_over, left_out) in tables {
            let mut columns = state
                .with(move |conn| {
                    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
                    let names = stmt
                        .query_map([], |row| row.get::<_, String>(1))?
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(names)
                })
                .await
                .unwrap();
            columns.sort();
            let mut listed = [handed_over, left_out].concat();
            listed.sort_unstable();
            assert_eq!(columns, listed, "{table}");
        }
    }
}
