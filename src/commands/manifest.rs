#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print an export to stdout"
)]

use serde::Serialize;

use crate::cli;
use crate::config;
use std::collections::HashMap;

use crate::sync_core::state::{Deletion, ListedFile};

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
            "No state database found at {}. Run a sync first to create the local catalog.",
            location.current.display()
        );
    };
    let rows = manifest_rows(&state).await?;
    match args.format {
        cli::ManifestFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
        cli::ManifestFormat::Csv => {
            print!("{}", render_csv(&rows));
        }
    }
    Ok(())
}

/// One row per copy row, then one per carried-over copy no row took over.
async fn manifest_rows(state: &crate::sync_core::State) -> anyhow::Result<Vec<ManifestRow>> {
    let deletions = Deletions::new(state.deletions().await?);
    let mut rows: Vec<ManifestRow> = state
        .list_files(&[])
        .await?
        .into_iter()
        .map(|file| ManifestRow::from_file(file, &deletions))
        .collect();
    rows.extend(state.list_imported().await?.into_iter().map(|copy| {
        let deleted = deletions.of_identity(&copy.master);
        ManifestRow {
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
        }
    }));
    Ok(rows)
}

fn render_csv(rows: &[ManifestRow]) -> String {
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
    ];
    let mut out = String::new();
    push_csv_record(&mut out, HEADER);
    for row in rows {
        let size = row.size_bytes.to_string();
        let selected = row.selected.to_string();
        let is_deleted = row.is_deleted.to_string();
        let deleted_at = row
            .deleted_at
            .map(|date| date.to_rfc3339())
            .unwrap_or_default();
        push_csv_record(
            &mut out,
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
            ],
        );
    }
    out
}

fn push_csv_record(out: &mut String, fields: &[&str]) {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_csv_field(out, field);
    }
    out.push('\n');
}

fn push_csv_field(out: &mut String, field: &str) {
    let must_quote = field
        .bytes()
        .any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r'));
    if !must_quote {
        out.push_str(field);
        return;
    }

    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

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

        let rows = manifest_rows(&state).await.unwrap();
        let deleted: Vec<(&str, bool, Option<String>)> = rows
            .iter()
            .map(|row| {
                (
                    row.local_path.as_str(),
                    row.is_deleted,
                    row.deleted_at.map(|date| date.to_rfc3339()),
                )
            })
            .collect();
        assert_eq!(
            deleted,
            [
                (
                    "2023/a1.jpg",
                    true,
                    Some("2023-11-14T22:13:20+00:00".to_owned())
                ),
                ("2023/a2.jpg", false, None),
                ("2023/a3.jpg", true, None),
                ("2023/a4.jpg", true, None),
                ("2023/a5.jpg", false, None),
                ("2023/a7.jpg", false, None),
            ]
        );
        let json = serde_json::to_value(&rows[0]).unwrap();
        assert_eq!(json["is_deleted"], serde_json::json!(true));
        assert_eq!(
            json["deleted_at"],
            serde_json::json!("2023-11-14T22:13:20Z")
        );
        assert_eq!(json["selected"], serde_json::json!(false));
        let csv = render_csv(&rows);
        assert_eq!(
            csv.lines().nth(1).unwrap(),
            "PrimarySync,A1,original,2023/a1.jpg,,3,,saved,false,true,2023-11-14T22:13:20+00:00"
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
        let rows = vec![ManifestRow {
            library: "PrimarySync".into(),
            asset_id: "A1".into(),
            version: "original".into(),
            local_path: "Trip, 2024/IMG \"1\".JPG".into(),
            album: String::new(),
            size_bytes: 3,
            local_checksum: None,
            status: "saved".into(),
            selected: true,
            is_deleted: false,
            deleted_at: None,
        }];
        let csv = render_csv(&rows);
        let mut lines = csv.lines();
        assert_eq!(
            lines.next().unwrap(),
            "library,asset_id,version,local_path,album,size_bytes,local_checksum,status,selected,is_deleted,deleted_at"
        );
        assert_eq!(
            lines.next().unwrap(),
            "PrimarySync,A1,original,\"Trip, 2024/IMG \"\"1\"\".JPG\",,3,,saved,true,false,"
        );
    }
}
