//! Copies of photos deleted in iCloud, and the photos' records, handed from
//! one state to the next by `kei reset state` (#1479).

use std::collections::HashSet;

use rusqlite::types::Value;
use rusqlite::{Connection, params, params_from_iter};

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

type Row = Vec<Value>;

/// Stored rows of deleted photos and their copies, as they are.
#[derive(Debug, Default)]
pub(crate) struct DeletedPhotos {
    assets: Vec<Row>,
    masters: Vec<Row>,
    files: Vec<Row>,
}

impl State {
    /// The copy rows at `paths` with the records of their photos. A Shared
    /// Library stand-in comes with the photo it links to, which says whether
    /// that photo was deleted (#1457).
    pub(crate) async fn deleted_photos(&self, paths: Vec<String>) -> anyhow::Result<DeletedPhotos> {
        self.with(move |conn| {
            let mut out = DeletedPhotos::default();
            let mut photos = HashSet::new();
            {
                let mut file = conn.prepare(&format!(
                    "SELECT {} FROM files WHERE path = ?1",
                    FILE_COLUMNS.join(", ")
                ))?;
                let mut photo = conn.prepare(
                    "SELECT f.zone, f.asset FROM files f WHERE f.path = ?1
                     UNION ALL
                     SELECT a.link_zone, a.link_name FROM files f
                     JOIN assets a ON a.zone = f.zone AND a.name = f.asset
                     WHERE f.path = ?1 AND a.link_name IS NOT NULL",
                )?;
                for path in &paths {
                    out.files.extend(rows(&mut file, FILE_COLUMNS, [path])?);
                    for found in photo.query_map([path], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    })? {
                        photos.insert(found?);
                    }
                }
            }
            let mut asset = conn.prepare(&format!(
                "SELECT {} FROM assets WHERE zone = ?1 AND name = ?2",
                ASSET_COLUMNS.join(", ")
            ))?;
            let mut master = conn.prepare(&format!(
                "SELECT {} FROM masters WHERE zone = ?1
                 AND name = (SELECT master FROM assets WHERE zone = ?1 AND name = ?2)",
                MASTER_COLUMNS.join(", ")
            ))?;
            for (zone, name) in &photos {
                out.assets
                    .extend(rows(&mut asset, ASSET_COLUMNS, params![zone, name])?);
                out.masters
                    .extend(rows(&mut master, MASTER_COLUMNS, params![zone, name])?);
            }
            Ok(out)
        })
        .await
    }

    /// Store what [`Self::deleted_photos`] read from another state. A record
    /// already here is kept: two photos can share one. Returns how many
    /// copies were stored.
    pub(crate) async fn insert_deleted_photos(&self, photos: DeletedPhotos) -> anyhow::Result<u64> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            insert(
                &tx,
                "INSERT OR IGNORE",
                "assets",
                ASSET_COLUMNS,
                photos.assets,
            )?;
            insert(
                &tx,
                "INSERT OR IGNORE",
                "masters",
                MASTER_COLUMNS,
                photos.masters,
            )?;
            let copies = insert(&tx, "INSERT", "files", FILE_COLUMNS, photos.files)?;
            tx.commit()?;
            Ok(copies)
        })
        .await
    }
}

fn rows(
    stmt: &mut rusqlite::Statement<'_>,
    columns: &[&str],
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Row>> {
    stmt.query_map(params, |row| {
        (0..columns.len()).map(|column| row.get(column)).collect()
    })?
    .collect()
}

fn insert(
    conn: &Connection,
    verb: &str,
    table: &str,
    columns: &[&str],
    rows: Vec<Row>,
) -> anyhow::Result<u64> {
    let values = vec!["?"; columns.len()].join(", ");
    let mut stmt = conn.prepare(&format!(
        "{verb} INTO {table} ({}) VALUES ({values})",
        columns.join(", ")
    ))?;
    let mut inserted = 0;
    for row in rows {
        inserted += u64::try_from(stmt.execute(params_from_iter(row))?)?;
    }
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reset would silently lose a column missing here, for the copies of
    /// deleted photos only, so a new column has to be listed as handed over
    /// or left out.
    #[tokio::test]
    async fn every_column_is_handed_over_or_left_out_on_purpose() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("state.sync.db"))
            .await
            .unwrap();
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
