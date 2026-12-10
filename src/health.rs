use std::path::Path;

use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub(crate) struct HealthStatus {
    pub(crate) last_sync_at: Option<DateTime<Utc>>,
    pub(crate) last_success_at: Option<DateTime<Utc>>,
    pub(crate) consecutive_failures: u32,
    pub(crate) last_error: Option<String>,
}

impl HealthStatus {
    pub(crate) const fn new() -> Self {
        Self {
            last_sync_at: None,
            last_success_at: None,
            consecutive_failures: 0,
            last_error: None,
        }
    }

    pub(crate) fn record_success(&mut self) {
        let now = Utc::now();
        self.last_sync_at = Some(now);
        self.last_success_at = Some(now);
        self.consecutive_failures = 0;
        self.last_error = None;
    }

    pub(crate) fn record_failure(&mut self, error: &str) {
        self.last_sync_at = Some(Utc::now());
        self.consecutive_failures += 1;
        self.last_error = Some(error.to_string());
    }

    /// Write health status to `health.json` in the given directory.
    /// Errors are logged but never propagated — health reporting must not
    /// interfere with the sync loop.
    ///
    /// The file is written beside `health.json` and renamed over it, so a
    /// reader such as a container health check sees the previous status or
    /// the new one, never a partly written file. The write runs on the
    /// blocking pool.
    pub(crate) async fn write(&self, dir: &Path) {
        let json = match serde_json::to_string_pretty(self) {
            Ok(json) => json,
            Err(e) => {
                tracing::warn!(error = %e, "Failed to serialize health status");
                return;
            }
        };
        let path = dir.join("health.json");
        let written = tokio::task::spawn_blocking({
            let (dir, path) = (dir.to_path_buf(), path.clone());
            move || {
                remove_stale_temps(&dir);
                install(&temp_name(&dir), &path, json.as_bytes())
            }
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|result| result);
        if let Err(e) = written {
            tracing::warn!(error = %e, path = %path.display(), "Could not update health.json; container health checks may see an old status");
        }
    }
}

const TEMP_PREFIX: &str = ".kei-health-";
const TEMP_SUFFIX: &str = ".tmp";
/// A temporary file this old was left by a writer that stopped before
/// renaming it; no writer takes this long.
const STALE_TEMP: std::time::Duration = std::time::Duration::from_secs(3600);

/// A temporary name no other writer uses: two processes can share the data
/// directory, and two containers can both be pid 1.
fn temp_name(dir: &Path) -> std::path::PathBuf {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos());
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    dir.join(format!(
        "{TEMP_PREFIX}{}-{nanos}-{sequence}{TEMP_SUFFIX}",
        std::process::id()
    ))
}

/// Remove temporary files that writers killed before their rename left.
/// Only files older than [`STALE_TEMP`] go, so another process's write in
/// progress is not touched.
fn remove_stale_temps(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.starts_with(TEMP_PREFIX) && name.ends_with(TEMP_SUFFIX)) {
            continue;
        }
        // symlink_metadata: a link is judged, and removed, as itself.
        let stale = std::fs::symlink_metadata(entry.path())
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > STALE_TEMP);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Write `bytes` to the new file `temp` and install it at `path` in one
/// rename. `temp` is created new, so nothing already at its name, a link
/// included, is written through. A temporary file that could not be
/// installed is removed.
fn install(temp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .and_then(|mut file| file.write_all(bytes));
    let result = match written {
        // Nothing was created when the name was taken; leave what is there.
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(error),
        written => written.and_then(|()| crate::fs_util::atomic_install(temp, path)),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

/// A `health.json` with every field set, for `tests/data/public-surface.txt`.
#[cfg(test)]
pub(crate) fn surface_sample() -> String {
    let at = |text: &str| Some(text.parse::<DateTime<Utc>>().unwrap());
    serde_json::to_string_pretty(&HealthStatus {
        last_sync_at: at("2026-04-15T12:00:00Z"),
        last_success_at: at("2026-04-14T12:00:00Z"),
        consecutive_failures: 1,
        last_error: Some("HTTP 503".to_string()),
    })
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_has_no_timestamps() {
        let h = HealthStatus::new();
        assert!(h.last_sync_at.is_none());
        assert!(h.last_success_at.is_none());
        assert_eq!(h.consecutive_failures, 0);
        assert!(h.last_error.is_none());
    }

    #[test]
    fn record_success_sets_timestamps_and_resets_failures() {
        let mut h = HealthStatus::new();
        h.record_failure("boom");
        h.record_failure("boom again");
        h.record_success();

        assert!(h.last_sync_at.is_some());
        assert!(h.last_success_at.is_some());
        assert_eq!(h.consecutive_failures, 0);
        assert!(h.last_error.is_none());
    }

    #[test]
    fn record_failure_increments_and_preserves_last_success() {
        let mut h = HealthStatus::new();
        h.record_success();
        let success_time = h.last_success_at;

        h.record_failure("err1");
        assert_eq!(h.consecutive_failures, 1);
        assert_eq!(h.last_error.as_deref(), Some("err1"));
        assert_eq!(h.last_success_at, success_time);

        h.record_failure("err2");
        assert_eq!(h.consecutive_failures, 2);
        assert_eq!(h.last_error.as_deref(), Some("err2"));
    }

    #[tokio::test]
    async fn write_creates_valid_json() {
        let dir = tempfile::tempdir().unwrap();

        let mut h = HealthStatus::new();
        h.record_success();
        h.write(dir.path()).await;

        let contents = std::fs::read_to_string(dir.path().join("health.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&contents).unwrap();
        assert!(parsed["last_sync_at"].is_string());
        assert!(parsed["last_success_at"].is_string());
        assert_eq!(parsed["consecutive_failures"], 0);
        assert!(parsed["last_error"].is_null());
    }

    /// A later status replaces the file in one rename: the old status is
    /// gone, no temporary file is left, and the file is the new JSON only.
    #[tokio::test]
    async fn write_replaces_the_previous_status_whole() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = HealthStatus::new();
        h.record_failure(&"x".repeat(4096));
        h.write(dir.path()).await;
        let before = std::fs::metadata(dir.path().join("health.json")).unwrap();
        #[cfg(unix)]
        let before_inode = std::os::unix::fs::MetadataExt::ino(&before);

        h.record_success();
        h.write(dir.path()).await;

        let path = dir.path().join("health.json");
        let contents = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&contents).unwrap();
        assert!(parsed["last_error"].is_null(), "{contents}");
        assert!(contents.len() < before.len() as usize, "{contents}");
        // A rename installs a new file; a write in place keeps the inode.
        #[cfg(unix)]
        assert_ne!(
            std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&path).unwrap()),
            before_inode
        );
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["health.json"], "{names:?}");
    }

    /// A temporary file a killed writer left is removed once it is old; a
    /// recent one, maybe another process's write in progress, stays.
    #[tokio::test]
    async fn write_removes_only_stale_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let stale = dir.path().join(".kei-health-1-0-0.tmp");
        let recent = dir.path().join(".kei-health-2-0-0.tmp");
        std::fs::write(&stale, b"{").unwrap();
        std::fs::write(&recent, b"{").unwrap();
        let old = std::time::SystemTime::now() - 2 * STALE_TEMP;
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old)
            .unwrap();

        HealthStatus::new().write(dir.path()).await;

        assert!(!stale.exists());
        assert!(recent.exists());
        assert!(dir.path().join("health.json").is_file());
    }

    #[tokio::test]
    async fn write_nonexistent_dir_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        let h = HealthStatus::new();
        h.write(&dir.path().join("nonexistent_subdir")).await;
    }

    #[tokio::test]
    async fn failure_with_special_chars_produces_valid_json() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = HealthStatus::new();
        h.record_failure("error with \"quotes\" and\nnewlines");
        h.write(dir.path()).await;

        let contents = std::fs::read_to_string(dir.path().join("health.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&contents).unwrap();
        assert_eq!(
            parsed["last_error"].as_str().unwrap(),
            "error with \"quotes\" and\nnewlines"
        );
    }

    #[test]
    fn multiple_failures_increment_correctly() {
        let mut h = HealthStatus::new();
        for _ in 0..5 {
            h.record_failure("err");
        }
        assert_eq!(h.consecutive_failures, 5);
    }

    #[test]
    fn success_after_failures_resets_count() {
        let mut h = HealthStatus::new();
        h.record_failure("e1");
        h.record_failure("e2");
        h.record_failure("e3");
        h.record_success();

        assert_eq!(h.consecutive_failures, 0);
        assert!(h.last_error.is_none());
    }

    #[tokio::test]
    async fn health_json_timestamps_are_iso8601() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = HealthStatus::new();
        h.record_success();
        h.write(dir.path()).await;

        let contents = std::fs::read_to_string(dir.path().join("health.json")).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&contents).unwrap();

        for key in &["last_sync_at", "last_success_at"] {
            let ts = parsed[key].as_str().unwrap();
            assert!(
                chrono::DateTime::parse_from_rfc3339(ts).is_ok(),
                "{key} timestamp is not ISO 8601: {ts}"
            );
        }
    }
}
