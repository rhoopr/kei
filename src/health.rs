use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::dates::Timestamp;
use serde::{Deserialize, Serialize};

/// How `last_error` starts while kei waits for a two-factor code. The
/// commands to run follow it. A wait an earlier run recorded is recognized
/// by it.
pub(crate) const WAITING_FOR_CODE: &str = "iCloud needs a two-factor code.";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct HealthStatus {
    pub(crate) last_sync_at: Option<Timestamp>,
    pub(crate) last_success_at: Option<Timestamp>,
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
        let now = crate::dates::now();
        self.last_sync_at = Some(now);
        self.last_success_at = Some(now);
        self.consecutive_failures = 0;
        self.last_error = None;
    }

    /// Signing in needs a two-factor code; `instructions` say how to send
    /// one. Not the end of a cycle, so `last_sync_at` stays as it was. The
    /// whole wait counts once, also when kei restarts during it.
    fn record_code_wait(&mut self, instructions: &str) {
        if !self.waits_for_code() {
            self.consecutive_failures += 1;
        }
        self.last_error = Some(format!("{WAITING_FOR_CODE} {instructions}"));
    }

    fn waits_for_code(&self) -> bool {
        self.last_error
            .as_deref()
            .is_some_and(|error| error.starts_with(WAITING_FOR_CODE))
    }

    /// Signing in worked, so the wait for a code no longer counts. Problems
    /// from before it still do, with `earlier_error` when it is known.
    fn end_code_wait(&mut self, earlier_error: Option<String>) {
        self.consecutive_failures = self.consecutive_failures.saturating_sub(1);
        self.last_error = (self.consecutive_failures > 0).then(|| {
            earlier_error.unwrap_or_else(|| {
                "A sync before the last sign-in had a problem; see the log.".to_owned()
            })
        });
    }

    pub(crate) fn record_failure(&mut self, error: &str) {
        self.last_sync_at = Some(crate::dates::now());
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
                // Only files older than STALE_TEMP go, so another
                // process's write in progress is not touched.
                crate::fs_util::remove_stale_temps(&dir, TEMP_PREFIX, TEMP_SUFFIX, STALE_TEMP);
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

/// The health this process reports: `health.json` in the data folder and,
/// once the HTTP server runs, `/healthz` and the health gauges. The sync
/// loop records each cycle. A sign-in that needs a two-factor code records
/// that too, so an unattended kei waiting for a code reads as unhealthy.
///
/// Clones share one record. [`Health::default`] reports nothing, for a dry
/// run and for tests that do not look at health.
#[derive(Clone, Default)]
pub(crate) struct Health {
    shared: Option<Arc<Shared>>,
}

impl std::fmt::Debug for Health {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Health")
            .field("dir", &self.shared.as_ref().map(|shared| &shared.dir))
            .finish_non_exhaustive()
    }
}

struct Shared {
    dir: PathBuf,
    record: tokio::sync::Mutex<Record>,
}

struct Record {
    status: HealthStatus,
    metrics: Option<crate::metrics::MetricsHandle>,
    /// `last_error` from before the wait for a code that is under way.
    error_before_wait: Option<String>,
    /// This process ended a cycle, so `/healthz` has one to report.
    cycled: bool,
}

impl Record {
    /// Write `health.json` and update the gauges and `/healthz`.
    async fn publish(&self, dir: &Path) {
        self.status.write(dir).await;
        if let Some(metrics) = &self.metrics {
            if self.cycled || self.status.waits_for_code() {
                metrics.set_health(&self.status).await;
            } else {
                metrics.carry_over_health(&self.status).await;
            }
        }
    }
}

impl Health {
    /// Health kept in `dir/health.json`. It starts from the file an earlier
    /// run left, so a restart keeps the last healthy cycle and the count of
    /// cycles in a row that had a problem.
    pub(crate) async fn load(dir: &Path) -> Self {
        let path = dir.join("health.json");
        let status = match tokio::fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::debug!(%error, path = %path.display(), "Starting health from scratch; health.json could not be read");
                HealthStatus::new()
            }),
            Err(_) => HealthStatus::new(),
        };
        Self {
            shared: Some(Arc::new(Shared {
                dir: dir.to_path_buf(),
                record: tokio::sync::Mutex::new(Record {
                    status,
                    metrics: None,
                    error_before_wait: None,
                    cycled: false,
                }),
            })),
        }
    }

    /// Also report to `/healthz` and the health gauges from now on. The
    /// gauges start with what an earlier run left, so a restart does not
    /// resolve an alert. `/healthz` does not: until this process ends a
    /// cycle or waits for a code it says no cycle has completed, so a tool
    /// that restarts unhealthy containers does not cut the next sync short.
    pub(crate) async fn attach_metrics(&self, metrics: crate::metrics::MetricsHandle) {
        if let Some(shared) = &self.shared {
            let mut record = shared.record.lock().await;
            metrics.carry_over_health(&record.status).await;
            record.metrics = Some(metrics);
        }
    }

    /// A cycle ended: change the record, write `health.json` and update
    /// `/healthz`. Returns the record after the change.
    pub(crate) async fn record(&self, change: impl FnOnce(&mut HealthStatus)) -> HealthStatus {
        let Some(shared) = &self.shared else {
            let mut status = HealthStatus::new();
            change(&mut status);
            return status;
        };
        let mut record = shared.record.lock().await;
        change(&mut record.status);
        record.cycled = true;
        record.publish(&shared.dir).await;
        record.status.clone()
    }

    /// kei needs a two-factor code; `instructions` say how to send one. It
    /// counts as a cycle with a problem until signing in works.
    pub(crate) async fn record_code_wait(&self, instructions: &str) {
        let Some(shared) = &self.shared else {
            return;
        };
        let mut record = shared.record.lock().await;
        if !record.status.waits_for_code() {
            record.error_before_wait = record.status.last_error.clone();
        }
        record.status.record_code_wait(instructions);
        record.publish(&shared.dir).await;
    }

    /// Signing in worked. A wait for a code, in this process or one an
    /// earlier run recorded, no longer counts; the sync that follows can
    /// take hours and must not read as still waiting.
    pub(crate) async fn record_signed_in(&self) {
        let Some(shared) = &self.shared else {
            return;
        };
        let mut record = shared.record.lock().await;
        if !record.status.waits_for_code() {
            return;
        }
        let earlier = record.error_before_wait.take();
        record.status.end_code_wait(earlier);
        record.publish(&shared.dir).await;
    }
}

const TEMP_PREFIX: &str = ".kei-health-";
const TEMP_SUFFIX: &str = ".tmp";
/// A temporary file this old was left by a writer that stopped before
/// renaming it; no writer takes this long.
const STALE_TEMP: std::time::Duration = std::time::Duration::from_secs(3600);

fn temp_name(dir: &Path) -> std::path::PathBuf {
    crate::fs_util::unique_temp_name(dir, TEMP_PREFIX, TEMP_SUFFIX)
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
    let at = |text: &str| Some(text.parse::<Timestamp>().unwrap());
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

    const HOW: &str = "Run `kei login get-code`.";

    fn on_disk(dir: &Path) -> HealthStatus {
        serde_json::from_slice(&std::fs::read(dir.join("health.json")).unwrap()).unwrap()
    }

    /// A restart keeps the last healthy cycle and the count of cycles in a
    /// row with a problem. A wait for a code counts once, however often kei
    /// restarts during it.
    #[tokio::test]
    async fn health_carries_over_a_restart_and_counts_a_code_wait_once() {
        let dir = tempfile::tempdir().unwrap();
        let first = Health::load(dir.path()).await;
        let healthy = first.record(HealthStatus::record_success).await;
        first.record_code_wait(HOW).await;

        let restarted = Health::load(dir.path()).await;
        restarted.record_code_wait(HOW).await;

        let on_disk = on_disk(dir.path());
        assert_eq!(on_disk.consecutive_failures, 1);
        assert_eq!(
            on_disk.last_error.as_deref(),
            Some("iCloud needs a two-factor code. Run `kei login get-code`.")
        );
        assert_eq!(on_disk.last_success_at, healthy.last_success_at);
        assert_eq!(
            on_disk.last_sync_at, healthy.last_sync_at,
            "a wait for a code is not the end of a cycle"
        );
    }

    /// Once signing in works, the wait no longer counts, in this process or
    /// after a restart. A problem from before the wait still does.
    #[tokio::test]
    async fn signing_in_ends_a_code_wait_and_keeps_earlier_problems() {
        for restart in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut health = Health::load(dir.path()).await;
            health.record_code_wait(HOW).await;
            if restart {
                health = Health::load(dir.path()).await;
            }
            health.record_signed_in().await;
            let healthy = on_disk(dir.path());
            assert_eq!(healthy.consecutive_failures, 0, "restart: {restart}");
            assert_eq!(healthy.last_error, None, "restart: {restart}");

            health.record(|h| h.record_failure("no disk")).await;
            health.record_code_wait(HOW).await;
            assert_eq!(on_disk(dir.path()).consecutive_failures, 2);
            if restart {
                health = Health::load(dir.path()).await;
            }
            health.record_signed_in().await;
            let failing = on_disk(dir.path());
            assert_eq!(failing.consecutive_failures, 1, "restart: {restart}");
            let error = failing.last_error.unwrap();
            assert!(!error.starts_with(WAITING_FOR_CODE), "{error}");
            assert_eq!(error == "no disk", !restart, "{error}");
        }
    }

    #[tokio::test]
    async fn unreadable_health_starts_from_scratch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("health.json"), b"not json").unwrap();
        let health = Health::load(dir.path()).await;
        let status = health.record(|_| {}).await;
        assert_eq!(status.consecutive_failures, 0);
        assert!(status.last_success_at.is_none());
    }

    #[tokio::test]
    async fn default_health_writes_nothing() {
        let health = Health::default();
        health.record_code_wait(HOW).await;
        health.record_signed_in().await;
        let status = health.record(|h| h.record_failure("no disk")).await;
        assert_eq!(status.consecutive_failures, 1);
    }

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
                ts.parse::<Timestamp>().is_ok(),
                "{key} timestamp is not ISO 8601: {ts}"
            );
        }
    }
}
