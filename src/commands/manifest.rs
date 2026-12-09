//! `kei manifest`: the local catalog as JSON or CSV, written as it is read.

use std::collections::HashMap;
use std::io::{BufWriter, Write};

use serde::Serialize;

use crate::cli;
use crate::config;
use crate::sync_core::state::{Catalog, Deletion, ImportedCopy, ListedFile};

/// One local copy in the catalog.
#[derive(Debug, Serialize)]
struct ManifestRow {
    library: String,
    /// The photo's `CPLAsset` record name, or its master for a copy carried
    /// over from the previous state.
    asset_id: String,
    version: String,
    /// Relative to the download directory.
    local_path: String,
    /// Album record name, `smart:<name>`, or empty for the unfiled copy.
    album: String,
    size_bytes: u64,
    local_checksum: Option<String>,
    status: String,
    /// Whether the copy is still selected. Unselected copies keep their files.
    selected: bool,
    /// The photo was deleted in iCloud. Its copy stays on disk.
    is_deleted: bool,
    /// When iCloud says the photo was deleted, or `None` when it does not.
    deleted_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The app that imported the photo, as iCloud names it.
    imported_by_name: Option<String>,
    /// That app's bundle identifier.
    imported_by_bundle_id: Option<String>,
    /// When the photo was taken, as iCloud records it.
    created_at: Option<chrono::DateTime<chrono::Utc>>,
    /// When the photo was added to the iCloud library.
    added_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl ManifestRow {
    fn from_file(file: ListedFile, deletions: &Deletions) -> Self {
        let deleted = deletions.of_row(&file.zone, &file.asset);
        Self {
            library: file.zone,
            asset_id: file.asset,
            version: file.rendition,
            local_path: file.path,
            album: file.album,
            size_bytes: file.size,
            local_checksum: file.sha256,
            status: status_word(file.state, file.held),
            selected: file.wanted,
            is_deleted: deleted.is_some(),
            deleted_at: deleted.flatten(),
            imported_by_name: file.imported_by_name,
            imported_by_bundle_id: file.imported_by_bundle_id,
            created_at: file.created_at,
            added_at: file.added_at,
        }
    }

    /// A carried-over copy, whose photo the previous release recorded by
    /// asset or master record name.
    fn from_imported(copy: ImportedCopy, deletions: &Deletions) -> Self {
        let deleted = deletions.of_identity(&copy.master);
        Self {
            library: copy.zone,
            asset_id: copy.master,
            version: copy.rendition,
            local_path: copy.path,
            album: String::new(),
            size_bytes: copy.size,
            local_checksum: copy.sha256,
            status: "carried_over".to_owned(),
            selected: true,
            is_deleted: deleted.is_some(),
            deleted_at: deleted.flatten(),
            // Known once a sync takes the copy over.
            imported_by_name: None,
            imported_by_bundle_id: None,
            created_at: None,
            added_at: None,
        }
    }
}

/// Photos deleted in iCloud, by the identities manifest rows carry.
#[derive(Default)]
struct Deletions {
    /// By `(zone, asset record name)`, as copy rows name their photo.
    by_asset: HashMap<(String, String), Option<chrono::DateTime<chrono::Utc>>>,
    /// By asset or master record name, as the previous release recorded a
    /// carried-over copy's photo, possibly under another zone.
    by_identity: HashMap<String, Option<chrono::DateTime<chrono::Utc>>>,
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
    fn of_row(&self, zone: &str, asset: &str) -> Option<Option<chrono::DateTime<chrono::Utc>>> {
        self.by_asset
            .get(&(zone.to_owned(), asset.to_owned()))
            .copied()
    }

    fn of_identity(&self, identity: &str) -> Option<Option<chrono::DateTime<chrono::Utc>>> {
        self.by_identity.get(identity).copied()
    }
}

/// The `kei status` word for a recorded copy state: `saved`, `owed`,
/// `failed`, `locally_modified` or `needs_you`. A file waiting to be checked
/// and taken over is owed, as `kei status` counts it. A copy kept from a new
/// version because kei may not replace it (`held`) needs you, as metrics
/// count it, rather than being locally modified. A state this kei does not
/// know is passed through unchanged rather than guessed.
fn status_word(state: &str, held: bool) -> String {
    use crate::sync_core::state::FileState;
    match FileState::parse(state) {
        Ok(FileState::Done) => "saved",
        Ok(FileState::Pending | FileState::Adopt) => "owed",
        Ok(FileState::Failed) => "failed",
        Ok(FileState::Modified) if held => "needs_you",
        Ok(FileState::Modified) => "locally_modified",
        Err(_) => return state.to_owned(),
    }
    .to_owned()
}

pub(crate) async fn run_manifest(
    args: cli::ManifestArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<()> {
    let (location, state) = super::core_state(globals, toml).await?;
    let Some(state) = state else {
        anyhow::bail!(
            "No state database found at {}. Run `kei sync` first to create it.",
            location.current.display()
        );
    };
    let format = args.format;
    // The stdout lock is taken on the thread that writes.
    state
        .read_catalog(move |catalog| {
            write_manifest(catalog, format, BufWriter::new(std::io::stdout().lock()))
        })
        .await
}

/// Writes one row per copy row, then one per carried-over copy no row took
/// over, each ordered by path, as they are read. Only the deletions are held
/// in memory. The first failed write stops the export and is returned, so
/// output that was cut short is never reported as complete.
fn write_manifest(
    catalog: &Catalog<'_>,
    format: cli::ManifestFormat,
    out: impl Write,
) -> anyhow::Result<()> {
    let deletions = Deletions::new(catalog.deletions()?);
    match format {
        cli::ManifestFormat::Json => {
            write_rows(catalog, &deletions, JsonArray::new(out).map_err(output)?)
        }
        cli::ManifestFormat::Csv => {
            write_rows(catalog, &deletions, CsvTable::new(out).map_err(output)?)
        }
    }
}

fn write_rows(
    catalog: &Catalog<'_>,
    deletions: &Deletions,
    mut rows: impl RowWriter,
) -> anyhow::Result<()> {
    catalog.each_file(|file| {
        rows.row(&ManifestRow::from_file(file, deletions))
            .map_err(output)
    })?;
    catalog.each_imported(|copy| {
        rows.row(&ManifestRow::from_imported(copy, deletions))
            .map_err(output)
    })?;
    rows.finish().map_err(output)
}

fn output(error: std::io::Error) -> anyhow::Error {
    anyhow::Error::new(error).context("Could not write the manifest output")
}

/// A manifest format written one row at a time.
trait RowWriter {
    fn row(&mut self, row: &ManifestRow) -> std::io::Result<()>;
    /// Ends the document and flushes it.
    fn finish(self) -> std::io::Result<()>;
}

/// The bytes `serde_json::to_string_pretty` gives for the whole row list,
/// and a newline, written one row at a time.
struct JsonArray<W> {
    out: W,
    /// One row's pretty JSON, reused.
    row: Vec<u8>,
    empty: bool,
}

impl<W: Write> JsonArray<W> {
    fn new(mut out: W) -> std::io::Result<Self> {
        out.write_all(b"[")?;
        Ok(Self {
            out,
            row: Vec::new(),
            empty: true,
        })
    }
}

impl<W: Write> RowWriter for JsonArray<W> {
    fn row(&mut self, row: &ManifestRow) -> std::io::Result<()> {
        self.row.clear();
        serde_json::to_writer_pretty(&mut self.row, row)?;
        self.out
            .write_all(if self.empty { b"\n" } else { b",\n" })?;
        self.empty = false;
        // An array item is its own pretty JSON indented one level. JSON
        // strings escape newlines, so every newline here ends a line.
        for (idx, line) in self.row.split(|&byte| byte == b'\n').enumerate() {
            if idx > 0 {
                self.out.write_all(b"\n")?;
            }
            self.out.write_all(b"  ")?;
            self.out.write_all(line)?;
        }
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<()> {
        if !self.empty {
            self.out.write_all(b"\n")?;
        }
        self.out.write_all(b"]\n")?;
        self.out.flush()
    }
}

struct CsvTable<W> {
    out: W,
}

impl<W: Write> CsvTable<W> {
    const HEADER: &[&str] = &[
        "library",
        "asset_id",
        "version",
        "local_path",
        "album",
        "size_bytes",
        "local_checksum",
        "status",
        "selected",
        "is_deleted",
        "deleted_at",
        "imported_by_name",
        "imported_by_bundle_id",
        "created_at",
        "added_at",
    ];

    fn new(mut out: W) -> std::io::Result<Self> {
        write_csv_record(&mut out, Self::HEADER)?;
        Ok(Self { out })
    }
}

impl<W: Write> RowWriter for CsvTable<W> {
    fn row(&mut self, row: &ManifestRow) -> std::io::Result<()> {
        let size = row.size_bytes.to_string();
        let selected = row.selected.to_string();
        let is_deleted = row.is_deleted.to_string();
        let date = |date: Option<chrono::DateTime<chrono::Utc>>| {
            date.map(|date| date.to_rfc3339()).unwrap_or_default()
        };
        let deleted_at = date(row.deleted_at);
        let created_at = date(row.created_at);
        let added_at = date(row.added_at);
        write_csv_record(
            &mut self.out,
            &[
                &row.library,
                &row.asset_id,
                &row.version,
                &row.local_path,
                &row.album,
                &size,
                row.local_checksum.as_deref().unwrap_or(""),
                &row.status,
                &selected,
                &is_deleted,
                &deleted_at,
                row.imported_by_name.as_deref().unwrap_or(""),
                row.imported_by_bundle_id.as_deref().unwrap_or(""),
                &created_at,
                &added_at,
            ],
        )
    }

    fn finish(mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

fn write_csv_record(out: &mut impl Write, fields: &[&str]) -> std::io::Result<()> {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.write_all(b",")?;
        }
        write_csv_field(out, field)?;
    }
    out.write_all(b"\n")
}

fn write_csv_field(out: &mut impl Write, field: &str) -> std::io::Result<()> {
    let must_quote = field
        .bytes()
        .any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r'));
    if !must_quote {
        return out.write_all(field.as_bytes());
    }

    out.write_all(b"\"")?;
    for (idx, part) in field.split('"').enumerate() {
        if idx > 0 {
            out.write_all(b"\"\"")?;
        }
        out.write_all(part.as_bytes())?;
    }
    out.write_all(b"\"")
}

/// What `kei manifest` prints for one copy with every column filled, as CSV
/// and as JSON, for `tests/data/public-surface.txt`.
#[cfg(test)]
pub(crate) fn surface_sample() -> String {
    let row = ManifestRow {
        library: "PrimarySync".into(),
        asset_id: "PHOTO-ID".into(),
        version: "original".into(),
        local_path: "2024/03/15/IMG_0001.JPG".into(),
        album: "ALBUM-ID".into(),
        size_bytes: 3,
        local_checksum: Some("00".repeat(32)),
        status: status_word("done", false),
        selected: true,
        is_deleted: true,
        deleted_at: Some("2026-04-15T12:00:00Z".parse().unwrap()),
        imported_by_name: Some("Camera".into()),
        imported_by_bundle_id: Some("com.apple.camera".into()),
        created_at: Some("2024-03-15T09:30:00Z".parse().unwrap()),
        added_at: Some("2024-03-16T08:00:00Z".parse().unwrap()),
    };
    let (mut csv, mut json) = (Vec::new(), Vec::new());
    let mut table = CsvTable::new(&mut csv).unwrap();
    table.row(&row).unwrap();
    table.finish().unwrap();
    let mut array = JsonArray::new(&mut json).unwrap();
    array.row(&row).unwrap();
    array.finish().unwrap();
    String::from_utf8([csv, json].concat()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `kei manifest` writes for `state` in `format`.
    async fn export(state: &crate::sync_core::State, format: cli::ManifestFormat) -> String {
        let bytes = state
            .read_catalog(move |catalog| {
                let mut out = Vec::new();
                write_manifest(catalog, format, &mut out)?;
                Ok(out)
            })
            .await
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    fn sample_row(local_path: &str) -> ManifestRow {
        ManifestRow {
            library: "PrimarySync".into(),
            asset_id: "A1".into(),
            version: "original".into(),
            local_path: local_path.into(),
            album: String::new(),
            size_bytes: 3,
            local_checksum: None,
            status: "saved".into(),
            selected: true,
            is_deleted: false,
            deleted_at: None,
            imported_by_name: None,
            imported_by_bundle_id: None,
            created_at: None,
            added_at: None,
        }
    }

    /// #941: a copy row names the app that imported its photo, from the
    /// photo record or else its master, in either encoding iCloud uses. A
    /// photo without the fields, a malformed value and a carried-over copy
    /// give empty values.
    #[tokio::test]
    async fn rows_name_the_app_that_imported_the_photo() {
        use base64::Engine;
        let b64 = |text: &str| base64::engine::general_purpose::STANDARD.encode(text);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sync.db");
        let state = crate::sync_core::State::open(&path).await.unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let on_asset = serde_json::json!({"fields": {
            "importedByDisplayNameEnc": {"value": b64("WhatsApp"), "type": "ENCRYPTED_BYTES"},
            "importedByBundleIdentifierEnc": {"value": "net.whatsapp.WhatsApp", "type": "STRING"},
        }});
        let on_master = serde_json::json!({"fields": {
            "importedByDisplayNameEnc": {"value": "Camera, \"Pro\"", "type": "STRING"},
            "importedByBundleIdentifierEnc": {"value": b64("com.apple.camera"), "type": "ENCRYPTED_BYTES"},
        }});
        let malformed = serde_json::json!({"fields": {
            "importedByDisplayNameEnc": {"value": "!!not-base64!!", "type": "ENCRYPTED_BYTES"},
            "importedByBundleIdentifierEnc": {"value": 7},
        }});
        for (name, master, body) in [
            ("A1", "M1", on_asset.to_string()),
            ("A2", "M2", "{}".to_owned()),
            ("A3", "M3", "{}".to_owned()),
            ("A4", "M4", malformed.to_string()),
            (
                "A5",
                "M5",
                r#"{"fields":{"importedByDisplayNameEnc":5,"importedByBundleIdentifierEnc":[1]}}"#
                    .to_owned(),
            ),
        ] {
            db.execute(
                "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, dirty)
                 VALUES ('PrimarySync', ?1, ?2, ?3, 0, 0, 0, 0)",
                rusqlite::params![name, master, body],
            )
            .unwrap();
        }
        for (name, body) in [("M1", on_master.to_string()), ("M2", on_master.to_string())] {
            db.execute(
                "INSERT INTO masters (zone, name, body) VALUES ('PrimarySync', ?1, ?2)",
                [name, &body],
            )
            .unwrap();
        }
        for (asset, path) in [
            ("A1", "2023/a1.jpg"),
            ("A2", "2023/a2.jpg"),
            ("A3", "2023/a3.jpg"),
            ("A4", "2023/a4.jpg"),
            ("A5", "2023/a5.jpg"),
        ] {
            db.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
                 VALUES ('PrimarySync', ?1, 'original', '', ?2, 3, 'c', 'done')",
                [asset, path],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO imported (path, zone, master, rendition, size, checksum)
             VALUES ('2023/old.jpg', 'PrimarySync', 'M1', 'original', 3, 'c')",
            [],
        )
        .unwrap();
        drop(db);

        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&export(&state, cli::ManifestFormat::Json).await).unwrap();
        let importers: Vec<(&str, Option<&str>, Option<&str>)> = rows
            .iter()
            .map(|row| {
                (
                    row["local_path"].as_str().unwrap(),
                    row["imported_by_name"].as_str(),
                    row["imported_by_bundle_id"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            importers,
            [
                (
                    "2023/a1.jpg",
                    Some("WhatsApp"),
                    Some("net.whatsapp.WhatsApp")
                ),
                (
                    "2023/a2.jpg",
                    Some("Camera, \"Pro\""),
                    Some("com.apple.camera")
                ),
                ("2023/a3.jpg", None, None),
                ("2023/a4.jpg", None, None),
                ("2023/a5.jpg", None, None),
                ("2023/old.jpg", None, None),
            ]
        );
        let csv = export(&state, cli::ManifestFormat::Csv).await;
        let mut lines = csv.lines();
        assert!(
            lines.next().unwrap().ends_with(
                ",deleted_at,imported_by_name,imported_by_bundle_id,created_at,added_at"
            )
        );
        assert!(
            lines
                .next()
                .unwrap()
                .ends_with(",,WhatsApp,net.whatsapp.WhatsApp,,")
        );
        assert!(
            lines
                .next()
                .unwrap()
                .ends_with(",,\"Camera, \"\"Pro\"\"\",com.apple.camera,,")
        );
        assert!(lines.next().unwrap().ends_with(",false,,,,,"));
    }

    /// A copy row carries when its photo was taken and when it was added to
    /// iCloud, from the photo record only. A photo without them, a value of
    /// another type, dates on the master alone and a carried-over copy give
    /// empty values.
    #[tokio::test]
    async fn rows_carry_the_capture_and_added_dates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sync.db");
        let state = crate::sync_core::State::open(&path).await.unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let dated = serde_json::json!({"fields": {
            "assetDate": {"value": 1_700_000_000_000.0_f64, "type": "TIMESTAMP"},
            "addedDate": {"value": 1_700_086_400_500_i64, "type": "TIMESTAMP"},
        }});
        let malformed = serde_json::json!({"fields": {
            "assetDate": {"value": "2023-11-14", "type": "TIMESTAMP"},
            "addedDate": 7,
        }});
        for (name, master, body) in [
            ("A1", "M1", dated.to_string()),
            ("A2", "M2", "{}".to_owned()),
            ("A3", "M3", malformed.to_string()),
        ] {
            db.execute(
                "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, dirty)
                 VALUES ('PrimarySync', ?1, ?2, ?3, 0, 0, 0, 0)",
                rusqlite::params![name, master, body],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO masters (zone, name, body) VALUES ('PrimarySync', 'M2', ?1)",
            [dated.to_string()],
        )
        .unwrap();
        for (asset, path) in [
            ("A1", "2023/a1.jpg"),
            ("A2", "2023/a2.jpg"),
            ("A3", "2023/a3.jpg"),
        ] {
            db.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state)
                 VALUES ('PrimarySync', ?1, 'original', '', ?2, 3, 'c', 'done')",
                [asset, path],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO imported (path, zone, master, rendition, size, checksum)
             VALUES ('2023/old.jpg', 'PrimarySync', 'M1', 'original', 3, 'c')",
            [],
        )
        .unwrap();
        drop(db);

        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&export(&state, cli::ManifestFormat::Json).await).unwrap();
        let dates: Vec<(&str, Option<&str>, Option<&str>)> = rows
            .iter()
            .map(|row| {
                (
                    row["local_path"].as_str().unwrap(),
                    row["created_at"].as_str(),
                    row["added_at"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            dates,
            [
                (
                    "2023/a1.jpg",
                    Some("2023-11-14T22:13:20Z"),
                    Some("2023-11-15T22:13:20.500Z")
                ),
                ("2023/a2.jpg", None, None),
                ("2023/a3.jpg", None, None),
                ("2023/old.jpg", None, None),
            ]
        );
        let csv = export(&state, cli::ManifestFormat::Csv).await;
        let mut lines = csv.lines();
        assert!(
            lines
                .next()
                .unwrap()
                .ends_with(",imported_by_bundle_id,created_at,added_at")
        );
        assert!(
            lines
                .next()
                .unwrap()
                .ends_with(",2023-11-14T22:13:20+00:00,2023-11-15T22:13:20.500+00:00")
        );
        for line in lines {
            assert!(line.ends_with(",,"), "{line}");
        }
    }

    /// A state with `files` copy rows, a tenth as many carried-over copies,
    /// and three photos deleted in iCloud.
    async fn state_with_rows(files: usize) -> (tempfile::TempDir, crate::sync_core::State) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sync.db");
        let state = crate::sync_core::State::open(&path).await.unwrap();
        let mut db = rusqlite::Connection::open(&path).unwrap();
        let tx = db.transaction().unwrap();
        for idx in 0..3 {
            tx.execute(
                "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, dirty)
                 VALUES ('PrimarySync', ?1, ?2, '{}', 1, 0, 0, 0)",
                [format!("ASSET-{idx:08}"), format!("MASTER-{idx:08}")],
            )
            .unwrap();
        }
        for idx in 0..files {
            tx.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state, sha256)
                 VALUES ('PrimarySync', ?1, 'original', 'ALBUM-RECORD', ?2, 123456, 'c', 'done', ?3)",
                [
                    format!("ASSET-{idx:08}"),
                    format!("2024/01/{:02}/IMG_{idx:08}, \"copy\".HEIC", idx % 28 + 1),
                    format!("{idx:064x}"),
                ],
            )
            .unwrap();
        }
        for idx in 0..files / 10 {
            tx.execute(
                "INSERT INTO imported (path, zone, master, rendition, size, checksum)
                 VALUES (?1, 'PrimarySync', ?2, 'original', 3, 'c')",
                [format!("old/IMG_{idx:08}.JPG"), format!("MASTER-{idx:08}")],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        (dir, state)
    }

    /// #1166: copies of photos deleted in iCloud are exported with
    /// `is_deleted` and, when iCloud gave one, `deleted_at`, whether their
    /// row is a copy row or a carried-over copy recorded by its master. A
    /// master another photo still in iCloud uses, and a Shared Library
    /// stand-in, do not mark a copy deleted.
    #[tokio::test]
    async fn rows_report_photos_deleted_in_icloud() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sync.db");
        let state = crate::sync_core::State::open(&path).await.unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        for (name, master, body, deleted, purged) in [
            (
                "A1",
                "M1",
                r#"{"fields":{"dateExpunged":{"value":1700000000000}}}"#,
                1,
                0,
            ),
            ("A2", "M2", "{}", 0, 0),
            ("A3", "M3", "{}", 0, 1),
            (
                "A4",
                "M4",
                r#"{"fields":{"dateExpunged":{"value":"soon"}}}"#,
                1,
                0,
            ),
            // One master, one deleted photo and one still in iCloud.
            ("A5", "M5", "{}", 1, 0),
            ("A6", "M5", "{}", 0, 0),
        ] {
            db.execute(
                "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, dirty)
                 VALUES ('PrimarySync', ?1, ?2, ?3, ?4, 0, ?5, 0)",
                rusqlite::params![name, master, body, deleted, purged],
            )
            .unwrap();
        }
        // A deleted Shared Library stand-in is not a deleted photo.
        db.execute(
            "INSERT INTO assets (zone, name, master, body, deleted, hidden, purged, sparse, dirty)
             VALUES ('PrimarySync', 'STAND-IN', 'M7', '{}', 1, 0, 0, 1, 0)",
            [],
        )
        .unwrap();
        for (asset, path, wanted) in [
            ("A1", "2023/a1.jpg", 0),
            ("A2", "2023/a2.jpg", 1),
            ("A3", "2023/a3.jpg", 0),
        ] {
            db.execute(
                "INSERT INTO files (zone, asset, rendition, album, path, size, checksum, state, sha256, wanted)
                 VALUES ('PrimarySync', ?1, 'original', '', ?2, 3, 'c', 'done', NULL, ?3)",
                rusqlite::params![asset, path, wanted],
            )
            .unwrap();
        }
        for (path, master) in [
            ("2023/a4.jpg", "M4"),
            ("2023/a5.jpg", "M5"),
            ("2023/a7.jpg", "M7"),
        ] {
            db.execute(
                "INSERT INTO imported (path, zone, master, rendition, size, checksum)
                 VALUES (?1, 'PrimarySync', ?2, 'original', 3, 'c')",
                [path, master],
            )
            .unwrap();
        }
        drop(db);
        let deletions = state.deletions().await.unwrap();
        assert!(
            deletions.iter().all(|deletion| deletion.name != "STAND-IN"),
            "{deletions:?}"
        );

        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&export(&state, cli::ManifestFormat::Json).await).unwrap();
        let deleted: Vec<(&str, bool, Option<&str>)> = rows
            .iter()
            .map(|row| {
                (
                    row["local_path"].as_str().unwrap(),
                    row["is_deleted"].as_bool().unwrap(),
                    row["deleted_at"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            deleted,
            [
                ("2023/a1.jpg", true, Some("2023-11-14T22:13:20Z")),
                ("2023/a2.jpg", false, None),
                ("2023/a3.jpg", true, None),
                ("2023/a4.jpg", true, None),
                ("2023/a5.jpg", false, None),
                ("2023/a7.jpg", false, None),
            ]
        );
        assert_eq!(rows[0]["selected"], serde_json::json!(false));
        let csv = export(&state, cli::ManifestFormat::Csv).await;
        assert_eq!(
            csv.lines().nth(1).unwrap(),
            "PrimarySync,A1,original,2023/a1.jpg,,3,,saved,false,true,2023-11-14T22:13:20+00:00,,,,"
        );
    }

    #[test]
    fn status_uses_the_kei_status_words() {
        use crate::sync_core::state::FileState;
        for (state, word) in [
            (FileState::Done, "saved"),
            (FileState::Pending, "owed"),
            (FileState::Adopt, "owed"),
            (FileState::Failed, "failed"),
            (FileState::Modified, "locally_modified"),
        ] {
            assert_eq!(status_word(state.as_str(), false), word);
        }
        assert_eq!(status_word(FileState::Modified.as_str(), true), "needs_you");
        assert_eq!(status_word(FileState::Done.as_str(), true), "saved");
        assert_eq!(status_word("archived", false), "archived");
    }

    #[test]
    fn csv_quotes_fields_that_need_it() {
        let mut out = Vec::new();
        let mut csv = CsvTable::new(&mut out).unwrap();
        csv.row(&sample_row("Trip, 2024/IMG \"1\".JPG")).unwrap();
        csv.row(&sample_row("line\r\nbreak/\"\"")).unwrap();
        csv.finish().unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "library,asset_id,version,local_path,album,size_bytes,local_checksum,status,selected,is_deleted,deleted_at,imported_by_name,imported_by_bundle_id,created_at,added_at\n\
             PrimarySync,A1,original,\"Trip, 2024/IMG \"\"1\"\".JPG\",,3,,saved,true,false,,,,,\n\
             PrimarySync,A1,original,\"line\r\nbreak/\"\"\"\"\",,3,,saved,true,false,,,,,\n"
        );
    }

    /// #748: JSON is written one row at a time with the bytes the whole list
    /// pretty-printed at once had, so consumers see no change.
    #[test]
    fn json_rows_match_the_pretty_printed_list() {
        let mut rows = [
            sample_row("Trip, 2024/IMG \"1\".JPG"),
            sample_row("line\nbreak \u{e9}\u{301} \u{1f4f7}\\x"),
            sample_row("2024/b.jpg"),
        ];
        rows[1].local_checksum = Some("ab".repeat(32));
        rows[2].is_deleted = true;
        rows[2].deleted_at = chrono::DateTime::from_timestamp(1_700_000_000, 0);
        for count in 0..=rows.len() {
            let mut out = Vec::new();
            let mut json = JsonArray::new(&mut out).unwrap();
            for row in &rows[..count] {
                json.row(row).unwrap();
            }
            json.finish().unwrap();
            let whole = serde_json::to_string_pretty(&rows[..count]).unwrap() + "\n";
            assert_eq!(String::from_utf8(out).unwrap(), whole, "{count} rows");
        }
    }

    /// Accepts `limit` bytes, then fails every write as a closed pipe would.
    struct ClosedAfter {
        limit: usize,
        accepted: usize,
        failed_writes: usize,
    }

    impl Write for ClosedAfter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.accepted + buf.len() > self.limit {
                self.failed_writes += 1;
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.accepted += buf.len();
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// #748: the first failed write ends the export with an error that names
    /// the output; nothing more of the document is built or written.
    #[tokio::test]
    async fn a_failed_write_stops_the_export() {
        let (_dir, state) = state_with_rows(2_000).await;
        for format in [cli::ManifestFormat::Json, cli::ManifestFormat::Csv] {
            let (error, out) = state
                .read_catalog(move |catalog| {
                    let mut out = ClosedAfter {
                        limit: 4096,
                        accepted: 0,
                        failed_writes: 0,
                    };
                    let error = write_manifest(catalog, format, &mut out).unwrap_err();
                    Ok((error, out))
                })
                .await
                .unwrap();
            assert_eq!(error.to_string(), "Could not write the manifest output");
            assert_eq!(
                error
                    .downcast_ref::<std::io::Error>()
                    .map(std::io::Error::kind),
                Some(std::io::ErrorKind::BrokenPipe),
                "{format:?}: {error:#}"
            );
            assert_eq!(out.failed_writes, 1, "{format:?}");
            assert!(out.accepted <= 4096, "{format:?}");
        }
    }

    /// #748: exporting ten times the rows needs no more Rust heap. Only the
    /// deletions, one row and the output buffer are held; SQLite's own page
    /// cache is C allocation and bounded by its cache size.
    #[tokio::test]
    async fn export_heap_does_not_grow_with_the_catalog() {
        use crate::test_helpers::allocation::measure_heap_high_water;
        let mut peaks = Vec::new();
        for files in [2_000, 20_000] {
            let (_dir, state) = state_with_rows(files).await;
            for format in [cli::ManifestFormat::Json, cli::ManifestFormat::Csv] {
                let heap = state
                    .read_catalog(move |catalog| {
                        // Warm up SQLite and the statement paths first.
                        write_manifest(catalog, format, std::io::sink())?;
                        let (written, heap) = measure_heap_high_water(|| {
                            write_manifest(catalog, format, BufWriter::new(std::io::sink()))
                        });
                        written?;
                        Ok(heap)
                    })
                    .await
                    .unwrap();
                peaks.push((files, format, heap.peak_growth));
            }
        }
        for (files, format, peak) in &peaks {
            assert!(*peak < 32 * 1024, "{files} rows, {format:?}: {peak} bytes");
        }
        for format in [cli::ManifestFormat::Json, cli::ManifestFormat::Csv] {
            let [small, large] = [2_000, 20_000].map(|files| {
                peaks
                    .iter()
                    .find(|(n, f, _)| *n == files && *f == format)
                    .unwrap()
                    .2
            });
            assert!(
                large <= small + 4096,
                "{format:?}: {small} bytes for 2,000 rows, {large} for 20,000"
            );
        }
    }
}
