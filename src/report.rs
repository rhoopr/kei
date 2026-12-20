//! JSON sync report generation.
//!
//! Writes a structured JSON summary after each sync cycle for machine consumption
//! (monitoring tools, Home Assistant, webhooks). In watch mode the file is
//! overwritten every cycle — it's the current cycle's state, not a history log.
//!
//! # Schema v6
//!
//! `status` is the cycle outcome: `success`, `partial_failure` (some copies
//! failed or a library could not be read) or `interrupted`. `backup` is
//! `complete` or `incomplete`, with `backup_reasons` saying what is left;
//! it is complete exactly when the cycle's `runs.outcome` is `complete`.
//! Two fields share the name `needs_you`: the top-level `needs_you` object
//! counts every copy kept until the user acts, as `not_written_by_kei` and
//! `read_only`, including copies whose only held change is a metadata
//! write. The `backup_reasons` entry `needs_you` counts only copies kept
//! from an iCloud update (a newer version, or an edit taking over the plain
//! filename); those alone leave the backup incomplete.
//! `scope` is `whole_library` or `partial`, with `scope_reasons`.
//! `metadata` appears when a metadata output is enabled.
//!
//! v6 added `backup`, `backup_reasons`, `scope`, `scope_reasons` and
//! `metadata`, and removed the `stats` fields the v0.30 engine never set.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::download::SyncStats;
use crate::fs_util::atomic_install;

/// Cap on `failed_assets` entries so an account with hundreds of thousands of
/// failures doesn't blow up the report JSON. The tail count is preserved in
/// `failed_assets_truncated`.
pub(crate) const FAILED_ASSETS_CAP: usize = 200;

/// Structured per-asset failure entry for operators to consume without
/// grepping the log. Populated from the state DB after the sync cycle
/// completes so it reflects the final `status='failed'` set.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FailedAssetEntry {
    pub id: String,
    pub version_size: String,
    pub error_message: Option<String>,
}

impl FailedAssetEntry {
    pub(crate) fn from_listed(file: &crate::sync_core::state::ListedFile) -> Self {
        Self {
            id: file.asset.clone(),
            version_size: file.rendition.clone(),
            error_message: file.last_error.clone(),
        }
    }
}

/// The report's schema version. 7 dropped `options.username`, the Apple ID.
/// 8 wrote `options.file_match_policy` and `options.live_photo_mode` as the
/// config file spells them, such as `name-size-dedup-with-suffix` and
/// `image-only`. 9 added `stats.rate_limited`.
pub(crate) const REPORT_VERSION: &str = "9";

/// Top-level JSON report written after each sync cycle.
#[derive(Debug, Serialize)]
pub(crate) struct SyncReport {
    /// Schema version for forward compatibility.
    pub version: &'static str,
    /// kei binary version.
    pub kei_version: &'static str,
    /// ISO 8601 timestamp of when the report was generated.
    pub timestamp: String,
    /// Cycle outcome: "success", "partial_failure" or "interrupted".
    pub status: String,
    /// "complete" or "incomplete".
    pub backup: &'static str,
    /// What leaves the backup incomplete, with counts. Empty when complete.
    pub backup_reasons: Vec<crate::sync_core::BackupReason>,
    /// "whole_library" or "partial".
    pub scope: &'static str,
    /// How the selection leaves part of the library out. Empty for the
    /// whole library.
    pub scope_reasons: Vec<ScopeReasonEntry>,
    /// Metadata writes still due, when a metadata output is enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<crate::sync_core::state::MetadataBacklog>,
    /// CLI/config options the sync was invoked with.
    pub options: RunOptions,
    /// Accumulated sync statistics.
    pub stats: SyncStats,
    /// Up to `FAILED_ASSETS_CAP` structured failure entries (status='failed'
    /// in the state DB at report time). Empty on clean runs.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_assets: Vec<FailedAssetEntry>,
    /// Number of additional failure rows beyond `failed_assets.len()` that
    /// were omitted from the report. 0 when all failures fit under the cap.
    #[serde(skip_serializing_if = "is_zero_usize")]
    pub failed_assets_truncated: usize,
    /// Copies kept as they are until the user acts, from the state DB at
    /// report time: `not_written_by_kei` ("not written by kei; needs you")
    /// and `read_only` ("read-only; needs you"). Left out when the state
    /// could not be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_you: Option<crate::sync_core::state::HeldCopies>,
}

/// One `scope_reasons` entry.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ScopeReasonEntry {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photos: Option<u64>,
}

impl ScopeReasonEntry {
    pub(crate) fn list(scope: &crate::config::Scope) -> Vec<Self> {
        scope
            .reasons
            .iter()
            .map(|reason| Self {
                reason: reason.as_str(),
                photos: reason.photos(),
            })
            .collect()
    }
}

const fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

/// User-facing options captured from the resolved Config. No secrets, and
/// no Apple ID: schema 7 dropped `username`.
///
/// `live_photo_mode` and `file_match_policy` are serialized as the config
/// file spells them. `resolution`, `live_resolution`, `edited`,
/// `alternative`, `raw_policy` and `force_resolution` describe rendition
/// choices kei no longer offers; they always hold the fixed values
/// [`RunOptions::from_config`] sets, kept so the report schema does not
/// change. `skip_videos` and `skip_photos` repeat
/// what `media` says.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct RunOptions {
    pub download_dir: PathBuf,
    pub folder_structure: String,
    pub resolution: String,
    pub live_photo_mode: crate::types::LivePhotoMode,
    pub live_resolution: String,
    pub edited: bool,
    #[serde(skip_serializing_if = "edited_naming_is_default")]
    pub edited_naming: crate::types::EditedNaming,
    pub alternative: bool,
    pub raw_policy: String,
    pub file_match_policy: crate::types::FileMatchPolicy,
    pub force_resolution: bool,
    pub albums: Vec<String>,
    pub library: String,
    pub media: Vec<crate::config::MediaKind>,
    pub skip_videos: bool,
    pub skip_photos: bool,
    pub set_exif_datetime: bool,
    pub set_exif_orientation: bool,
    pub set_exif_rating: bool,
    pub set_exif_gps: bool,
    pub set_exif_description: bool,
    pub embed_xmp: bool,
    pub xmp_sidecar: bool,
    pub include_albums: bool,
    pub include_people: bool,
    /// Fields written into media files, as `[metadata].embed` names them.
    /// The nine switch fields above describe the same output for configs
    /// written with them.
    pub metadata_embed: Vec<crate::config::MetadataField>,
    /// Fields written into `.xmp` sidecars, as `[metadata].sidecar` names them.
    pub metadata_sidecar: Vec<crate::config::MetadataField>,
    pub threads: u16,
    pub dry_run: bool,
}

impl RunOptions {
    /// Build from the resolved Config. Only includes user-facing settings.
    pub(crate) fn from_config(config: &crate::config::Config) -> Self {
        let switches = config.metadata.switches();
        Self {
            download_dir: config.download.directory.clone(),
            folder_structure: config.download.folder_structure.clone(),
            resolution: "original".to_string(),
            live_photo_mode: config.photos.live_photo_mode,
            live_resolution: "original".to_string(),
            edited: true,
            edited_naming: config.photos.edited_naming,
            alternative: true,
            raw_policy: "as-is".to_string(),
            file_match_policy: config.photos.file_match_policy,
            force_resolution: true,
            albums: config.filters.selection.albums.to_raw(),
            library: config.filters.selection.libraries.to_raw().join(","),
            media: config.filters.media.to_kinds(),
            skip_videos: config.filters.media.skip_videos(),
            skip_photos: config.filters.media.skip_photos(),
            set_exif_datetime: switches.set_exif_datetime,
            set_exif_orientation: switches.set_exif_orientation,
            set_exif_rating: switches.set_exif_rating,
            set_exif_gps: switches.set_exif_gps,
            set_exif_description: switches.set_exif_description,
            embed_xmp: switches.embed_xmp,
            xmp_sidecar: switches.xmp_sidecar,
            include_albums: switches.include_albums,
            include_people: switches.include_people,
            metadata_embed: config.metadata.embed.to_list(),
            metadata_sidecar: config.metadata.sidecar.to_list(),
            threads: config.download.threads_num,
            dry_run: config.runtime.dry_run,
        }
    }
}

/// Write a JSON report to the given path atomically.
///
/// Serialization runs synchronously (small — typically a few KB), but the
/// filesystem write + rename are pushed to the blocking pool so this can
/// be called from async contexts without stalling a tokio worker.
pub(crate) async fn write_report(path: &Path, report: &SyncReport) -> anyhow::Result<()> {
    use anyhow::Context;
    let json = serde_json::to_string_pretty(report)?;
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let parent = path.parent().unwrap_or(Path::new("."));
        let temp_path = parent.join(format!(".kei-report-{}.tmp", std::process::id()));

        write_private(&temp_path, json.as_bytes())
            .with_context(|| format!("Could not write report to {}", temp_path.display()))?;
        atomic_install(&temp_path, &path)
            .with_context(|| format!("Could not save the JSON report to {}", path.display()))?;

        tracing::debug!(path = %path.display(), "Wrote JSON report");
        Ok(())
    })
    .await?
}

/// Write `bytes` to a new file at `path` that only its owner can read.
///
/// The report names the download folder and failed photo IDs, so on Unix
/// the file is created with mode 0600 before any byte is written, whatever
/// the umask. A temporary file left by an earlier crash is removed first,
/// since an existing file would keep its own mode. The rename that installs
/// it keeps the mode.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

fn edited_naming_is_default(value: &crate::types::EditedNaming) -> bool {
    *value == crate::types::EditedNaming::Suffix
}

/// A report with every field present, as `[report].json` gets it, for
/// `tests/data/public-surface.txt`.
#[cfg(test)]
pub(crate) fn surface_sample() -> String {
    serde_json::to_string_pretty(&tests::every_field()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A report in which no optional field is left out.
    pub(super) fn every_field() -> SyncReport {
        let mut report = report(
            "partial_failure",
            SyncStats {
                assets_seen: 400,
                downloaded: 50,
                failed: 2,
                bytes_downloaded: 1_200_000_000,
                exif_failures: 1,
                elapsed_secs: 263.5,
                interrupted: false,
                rate_limited: 4,
                full_enumeration_reason: Some(
                    crate::sync_stats::FullEnumerationReason::PositionRejected,
                ),
                ..SyncStats::default()
            },
        );
        report.backup = "incomplete";
        report.backup_reasons = vec![crate::sync_core::BackupReason {
            reason: "failed",
            count: 2,
        }];
        report.scope = "partial";
        report.scope_reasons = ScopeReasonEntry::list(&crate::config::Scope {
            reasons: vec![
                crate::config::ScopeReason::DateRange,
                crate::config::ScopeReason::UnselectedSharedLibrary { photos: 7 },
            ],
        });
        report.metadata = Some(crate::sync_core::state::MetadataBacklog {
            owed: 3,
            refused: 1,
        });
        report.options.edited_naming = crate::types::EditedNaming::Primary;
        report.options.metadata_embed = crate::config::MetadataField::ALL.to_vec();
        report.options.metadata_sidecar = vec![crate::config::MetadataField::Rating];
        report.failed_assets = vec![FailedAssetEntry {
            id: "PHOTO-ID".to_string(),
            version_size: "original".to_string(),
            error_message: Some("HTTP 503".to_string()),
        }];
        report.failed_assets_truncated = 1;
        report.needs_you = Some(crate::sync_core::state::HeldCopies {
            not_written_by_kei: 1,
            read_only: 2,
        });
        report
    }

    fn options() -> RunOptions {
        RunOptions {
            set_exif_orientation: false,
            download_dir: PathBuf::from("/photos"),
            folder_structure: "{:%Y/%m/%d}".to_string(),
            resolution: "original".to_string(),
            live_photo_mode: crate::types::LivePhotoMode::Both,
            live_resolution: "original".to_string(),
            edited: false,
            edited_naming: crate::types::EditedNaming::Suffix,
            alternative: false,
            raw_policy: "as-is".to_string(),
            force_resolution: false,
            file_match_policy: crate::types::FileMatchPolicy::NameSizeDedupWithSuffix,
            albums: vec!["Favorites".to_string()],
            library: "personal".to_string(),
            media: crate::config::MediaSelection::all().to_kinds(),
            skip_videos: false,
            skip_photos: false,
            set_exif_datetime: true,
            set_exif_rating: false,
            set_exif_gps: false,
            set_exif_description: false,
            embed_xmp: false,
            xmp_sidecar: false,
            include_albums: false,
            include_people: false,
            metadata_embed: Vec::new(),
            metadata_sidecar: Vec::new(),
            threads: 4,
            dry_run: false,
        }
    }

    fn report(status: &str, stats: SyncStats) -> SyncReport {
        SyncReport {
            version: REPORT_VERSION,
            kei_version: "test",
            timestamp: "2026-04-15T12:00:00Z".to_string(),
            status: status.to_string(),
            backup: "complete",
            backup_reasons: Vec::new(),
            scope: "whole_library",
            scope_reasons: Vec::new(),
            metadata: None,
            options: options(),
            stats,
            failed_assets: vec![],
            failed_assets_truncated: 0,
            needs_you: None,
        }
    }

    #[test]
    fn report_serialization_roundtrip() {
        let mut report = report(
            "partial_failure",
            SyncStats {
                assets_seen: 400,
                downloaded: 50,
                failed: 2,
                bytes_downloaded: 1_200_000_000,
                elapsed_secs: 263.5,
                ..SyncStats::default()
            },
        );
        report.backup = "incomplete";
        report.backup_reasons = vec![
            crate::sync_core::BackupReason {
                reason: "owed",
                count: 12,
            },
            crate::sync_core::BackupReason {
                reason: "failed",
                count: 2,
            },
        ];
        report.scope = "partial";
        report.scope_reasons = ScopeReasonEntry::list(&crate::config::Scope {
            reasons: vec![
                crate::config::ScopeReason::DateRange,
                crate::config::ScopeReason::UnselectedSharedLibrary { photos: 7 },
            ],
        });
        report.metadata = Some(crate::sync_core::state::MetadataBacklog {
            owed: 3,
            refused: 1,
        });

        let json = serde_json::to_string_pretty(&report).expect("serialize");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("parse");

        assert_eq!(parsed["version"], "9");
        assert_eq!(parsed["status"], "partial_failure");
        assert_eq!(parsed["backup"], "incomplete");
        assert_eq!(
            parsed["backup_reasons"],
            serde_json::json!([
                {"reason": "owed", "count": 12},
                {"reason": "failed", "count": 2},
            ])
        );
        assert_eq!(parsed["scope"], "partial");
        assert_eq!(
            parsed["scope_reasons"],
            serde_json::json!([
                {"reason": "date_range"},
                {"reason": "unselected_shared_library", "photos": 7},
            ])
        );
        assert_eq!(
            parsed["metadata"],
            serde_json::json!({"owed": 3, "refused": 1})
        );
        assert_eq!(parsed["stats"]["downloaded"], 50);
        assert!(parsed["options"].get("username").is_none(), "{parsed}");
        assert!(
            parsed["options"]["set_exif_datetime"]
                .as_bool()
                .unwrap_or(false)
        );
    }

    /// The v6 report emits only counters the sync core fills.
    #[test]
    fn report_stats_carry_only_counters_the_sync_core_sets() {
        let parsed = serde_json::to_value(report("success", SyncStats::default())).unwrap();
        let mut keys: Vec<&str> = parsed["stats"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "assets_seen",
                "bytes_downloaded",
                "downloaded",
                "elapsed_secs",
                "exif_failures",
                "failed",
                "interrupted",
                "rate_limited",
            ]
        );
        assert!(parsed.get("metadata").is_none(), "{parsed}");
    }

    #[test]
    fn run_options_from_config_uses_schema_v2_option_names() {
        let download_dir = tempfile::tempdir().expect("download dir");
        let globals = crate::config::GlobalArgs {
            config_source: Default::default(),
            username: Some("report@example.com".to_string()),
            domain: None,
            data_dir: None,
        };
        let toml: crate::config::TomlConfig = toml::from_str(&format!(
            "[download]\ndirectory = '{}'\nthreads = 6\n",
            download_dir.path().display()
        ))
        .expect("parse download config");
        let config = crate::config::Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            crate::cli::SyncArgs::default(),
            Some(&toml),
        )
        .expect("build config");

        let options = RunOptions::from_config(&config);
        assert_eq!(options.download_dir, download_dir.path());
        assert_eq!(options.threads, 6);

        let json = serde_json::to_value(&options).expect("serialize options");
        // The Apple ID stays out of the report.
        assert!(json.get("username").is_none(), "{json}");
        assert!(!json.to_string().contains("report@example.com"), "{json}");
        assert_eq!(
            json["download_dir"],
            download_dir.path().display().to_string()
        );
        assert_eq!(json["threads"], 6);
        // Schema 8: policies are spelled as the config file spells them.
        assert_eq!(json["file_match_policy"], "name-size-dedup-with-suffix");
        assert_eq!(json["live_photo_mode"], "both");
        assert!(
            json.get("directory").is_none(),
            "schema v3 must not emit the legacy options.directory key"
        );
        assert!(
            json.get("threads_num").is_none(),
            "schema v3 must not emit the legacy options.threads_num key"
        );
    }

    #[test]
    fn run_options_from_config_reports_media_selection() {
        let download_dir = tempfile::tempdir().expect("download dir");
        let globals = crate::config::GlobalArgs {
            config_source: Default::default(),
            username: Some("report@example.com".to_string()),
            domain: None,
            data_dir: None,
        };
        let toml: crate::config::TomlConfig = toml::from_str(&format!(
            "[download]\ndirectory = '{}'\n\n[filters]\nexclude = ['live-photo-stills', 'live-photo-videos']\n",
            download_dir.path().display()
        ))
        .expect("parse media config");
        let config = crate::config::Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            crate::cli::SyncArgs::default(),
            Some(&toml),
        )
        .expect("build config");

        let options = RunOptions::from_config(&config);

        assert_eq!(
            options.media,
            vec![
                crate::config::MediaKind::Photos,
                crate::config::MediaKind::Videos,
            ],
        );
        assert!(!options.skip_videos);
        assert!(!options.skip_photos);

        let json = serde_json::to_value(&options).expect("serialize options");
        assert_eq!(json["media"], serde_json::json!(["photos", "videos"]));
    }

    #[test]
    fn failed_assets_are_omitted_when_empty() {
        // serde(skip_serializing_if = "Vec::is_empty") on failed_assets
        // and is_zero_usize on failed_assets_truncated must keep clean-run
        // reports free of both fields.
        let json = serde_json::to_string(&report("success", SyncStats::default())).unwrap();
        assert!(
            !json.contains("failed_assets"),
            "empty failed_assets should not appear in JSON: {json}"
        );
        assert!(
            !json.contains("failed_assets_truncated"),
            "zero truncated counter should not appear: {json}"
        );
    }

    #[test]
    fn failed_assets_serialize_when_present() {
        let mut report = report(
            "partial_failure",
            SyncStats {
                failed: 1,
                ..SyncStats::default()
            },
        );
        report.failed_assets = vec![FailedAssetEntry {
            id: "ASSET_1".to_string(),
            version_size: "original".to_string(),
            error_message: Some("HTTP 429".to_string()),
        }];
        let parsed: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(parsed["failed_assets"][0]["id"], "ASSET_1");
        assert_eq!(parsed["failed_assets"][0]["version_size"], "original");
        assert_eq!(parsed["failed_assets"][0]["error_message"], "HTTP 429");
        assert!(parsed["failed_assets_truncated"].is_null());
    }

    #[test]
    fn failed_assets_truncated_emitted_when_nonzero() {
        let mut report = report("partial_failure", SyncStats::default());
        report.failed_assets = vec![FailedAssetEntry {
            id: "x".to_string(),
            version_size: "original".to_string(),
            error_message: None,
        }];
        report.failed_assets_truncated = 847;
        report.needs_you = Some(crate::sync_core::state::HeldCopies {
            not_written_by_kei: 2,
            read_only: 1,
        });
        let parsed: serde_json::Value =
            serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(parsed["failed_assets_truncated"], 847);
        assert_eq!(
            parsed["needs_you"],
            serde_json::json!({"not_written_by_kei": 2, "read_only": 1})
        );
    }

    #[tokio::test]
    async fn write_report_creates_valid_json_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");

        write_report(&path, &report("success", SyncStats::default()))
            .await
            .expect("write_report");

        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).expect("valid JSON");
        assert_eq!(parsed["version"], "9");
        assert!(parsed["options"].get("username").is_none(), "{parsed}");
    }

    /// The report names the download folder and failed photos, so it is
    /// readable by its owner only, including when it replaces a readable
    /// report and when a crash left a readable temporary file behind.
    #[cfg(unix)]
    #[tokio::test]
    async fn write_report_is_readable_by_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.json");
        std::fs::write(&path, "{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let stale = dir
            .path()
            .join(format!(".kei-report-{}.tmp", std::process::id()));
        std::fs::write(&stale, "stale").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();

        write_report(&path, &report("success", SyncStats::default()))
            .await
            .expect("write_report");

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "report mode {mode:o}");
        assert!(!stale.exists());
        let parsed: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(parsed["status"], "success");
    }
}
