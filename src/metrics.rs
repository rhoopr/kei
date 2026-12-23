//! HTTP observability server (watch-mode only).
//!
//! In watch mode, spawns an axum HTTP server on `[server] port` (default 9090) that serves:
//! - `GET /healthz`  — liveness JSON; after the first cycle, same data as `health.json`
//! - `GET /metrics`  — Prometheus text format
//!
//! Metrics are updated after every sync cycle by calling [`MetricsHandle::update`].
//! All counters are cumulative across cycles (they never reset while the process
//! is running), matching Prometheus conventions.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use prometheus_client::encoding::text::encode;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::registry::Registry;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use crate::download::SyncStats;
use crate::health::HealthStatus;

const UNHEALTHY_CONSECUTIVE_FAILURES: u32 = 1;
const STARTING_HEALTH_BODY: &str = r#"{"status":"no sync cycle completed yet"}"#;

// ── Label types ──────────────────────────────────────────────────────────────

/// Label set for the `kei_sync_full_enumeration_reason_total` counter family.
#[derive(Debug, Clone, Hash, PartialEq, Eq, prometheus_client::encoding::EncodeLabelSet)]
struct FullEnumerationLabels {
    reason: &'static str,
}

/// Label set for the `kei_db_assets_total` and `kei_db_assets_size_bytes` gauge families.
#[derive(Clone, Debug, Hash, PartialEq, Eq, prometheus_client::encoding::EncodeLabelSet)]
struct StatusLabels {
    status: &'static str,
}

// ── State shared between the HTTP handlers and the sync loop ─────────────────

/// Health snapshot read by the /healthz handler. The registry is immutable
/// after construction so it lives directly on MetricsHandle behind an Arc,
/// letting /metrics encode without taking the lock.
#[derive(Debug)]
struct Inner {
    health_snapshot: Option<HealthStatus>,
    /// Maximum age of `last_success_at` before /healthz returns 503. `None`
    /// disables the staleness check (e.g. one-shot syncs where a single
    /// success is final). Set at construction time from `watch_interval * 2`
    /// so a single missed cycle is tolerable but two consecutive misses flip
    /// the endpoint to failing.
    staleness_threshold: Option<jiff::SignedDuration>,
}

/// Cheap-to-clone handle passed to the sync loop and into axum state.
#[derive(Clone)]
pub(crate) struct MetricsHandle {
    /// Prometheus registry — immutable after new(), so no lock needed for reads.
    registry: Arc<Registry>,
    /// Protects the /healthz snapshot only.
    inner: Arc<Mutex<Inner>>,
    // Metric handles use atomics internally; no lock needed for updates.
    downloaded: Counter,
    failed: Counter,
    bytes_downloaded: Counter,
    exif_failures: Counter,
    full_enumeration_reasons: Family<FullEnumerationLabels, Counter>,
    session_expirations: Counter,
    cycle_duration_seconds: Gauge<f64, AtomicU64>,
    consecutive_failures: Gauge,
    last_success_timestamp: Gauge<f64, AtomicU64>,
    interrupted_cycles: Counter,
    // DB-backed gauges (only populated when --metrics-port is set).
    db_assets_total: Family<StatusLabels, Gauge>,
    db_assets_size_bytes: Family<StatusLabels, Gauge>,
    db_last_sync_assets_seen: Gauge,
    db_summary_read_failures: Counter,
}

impl MetricsHandle {
    /// Build the registry and register all metrics.
    pub(crate) fn new(staleness_threshold: Option<jiff::SignedDuration>) -> Self {
        let mut registry = Registry::default();

        let downloaded = Counter::default();
        registry.register(
            "kei_sync_downloaded",
            "Total number of assets successfully downloaded",
            downloaded.clone(),
        );

        let failed = Counter::default();
        registry.register(
            "kei_sync_failed",
            "Total number of copies kei could not save",
            failed.clone(),
        );

        let bytes_downloaded = Counter::default();
        registry.register(
            "kei_sync_bytes_downloaded",
            "Total bytes received over the network",
            bytes_downloaded.clone(),
        );

        let exif_failures = Counter::default();
        registry.register(
            "kei_sync_exif_failures",
            "Total number of metadata writes that failed, not counting refused or waiting writes",
            exif_failures.clone(),
        );

        let full_enumeration_reasons: Family<FullEnumerationLabels, Counter> = Family::default();
        registry.register(
            "kei_sync_full_enumeration_reason",
            "Total number of full-enumeration sync cycles, by bounded reason",
            full_enumeration_reasons.clone(),
        );
        let session_expirations = Counter::default();
        registry.register(
            "kei_sync_session_expirations",
            "Total number of sync cycles aborted due to an expired iCloud session",
            session_expirations.clone(),
        );

        let cycle_duration_seconds: Gauge<f64, AtomicU64> = Gauge::default();
        registry.register(
            "kei_sync_cycle_duration_seconds",
            "Wall-clock duration of the most recent sync cycle in seconds",
            cycle_duration_seconds.clone(),
        );

        let consecutive_failures: Gauge = Gauge::default();
        registry.register(
            "kei_health_consecutive_failures",
            "Number of consecutive sync cycle failures",
            consecutive_failures.clone(),
        );

        let last_success_timestamp: Gauge<f64, AtomicU64> = Gauge::default();
        registry.register(
            "kei_health_last_success_timestamp_seconds",
            "Unix timestamp of the last successful sync cycle (0 if never succeeded)",
            last_success_timestamp.clone(),
        );

        let interrupted_cycles = Counter::default();
        registry.register(
            "kei_sync_interrupted_cycles",
            "Total number of sync cycles interrupted by a shutdown signal",
            interrupted_cycles.clone(),
        );

        let db_assets_total: Family<StatusLabels, Gauge> = Family::default();
        registry.register(
            "kei_db_assets_total",
            "Current number of assets in the database, by status",
            db_assets_total.clone(),
        );

        let db_assets_size_bytes: Family<StatusLabels, Gauge> = Family::default();
        registry.register(
            "kei_db_assets_size_bytes",
            "Current total size in bytes of assets in the database, by status",
            db_assets_size_bytes.clone(),
        );

        let db_last_sync_assets_seen: Gauge = Gauge::default();
        registry.register(
            "kei_db_last_sync_assets_seen",
            "Number of assets enumerated from iCloud in the most recent sync cycle",
            db_last_sync_assets_seen.clone(),
        );

        let db_summary_read_failures = Counter::default();
        registry.register(
            "kei_db_summary_read_failures",
            "Total number of failed attempts to read the DB summary for metrics",
            db_summary_read_failures.clone(),
        );

        Self {
            registry: Arc::new(registry),
            inner: Arc::new(Mutex::new(Inner {
                health_snapshot: None,
                staleness_threshold,
            })),
            downloaded,
            failed,
            bytes_downloaded,
            exif_failures,
            full_enumeration_reasons,
            session_expirations,
            cycle_duration_seconds,
            consecutive_failures,
            last_success_timestamp,
            interrupted_cycles,
            db_assets_total,
            db_assets_size_bytes,
            db_last_sync_assets_seen,
            db_summary_read_failures,
        }
    }

    /// Update all metrics from the latest completed sync cycle.
    ///
    /// Counters are incremented by this cycle's values; gauges are set to the
    /// latest value. Call this after every cycle that actually ran.
    pub(crate) async fn update(&self, stats: &SyncStats, health: &HealthStatus) {
        // Counters — increment by this cycle's values.
        self.downloaded.inc_by(stats.downloaded as u64);
        self.failed.inc_by(stats.failed_this_cycle);
        self.bytes_downloaded.inc_by(stats.bytes_downloaded);
        self.exif_failures.inc_by(stats.metadata_failed);
        if let Some(reason) = stats.full_enumeration_reason {
            self.full_enumeration_reasons
                .get_or_create(&FullEnumerationLabels {
                    reason: reason.as_str(),
                })
                .inc();
        }

        if stats.interrupted {
            self.interrupted_cycles.inc();
        }

        // Gauges — set to latest value.
        self.cycle_duration_seconds.set(stats.elapsed_secs);

        self.set_health(health).await;
    }

    /// Increment the session expiration counter.
    ///
    /// Call this whenever a sync cycle is aborted due to an expired iCloud
    /// session, in addition to the normal health update.
    pub(crate) fn record_session_expiration(&self) {
        self.session_expirations.inc();
    }

    /// Update state-backed gauges from the sync core's backup completeness.
    /// The `status` label uses `kei status`'s words: `saved`, `owed`,
    /// `failed` and `locally_modified`.
    pub(crate) fn update_db_stats(
        &self,
        completeness: &crate::sync_core::state::Completeness,
        assets_seen: u64,
    ) {
        for ((status, count), bytes) in [
            ("saved", completeness.done),
            ("owed", completeness.pending),
            ("failed", completeness.failed),
            ("locally_modified", completeness.modified),
            ("needs_you", completeness.needs_you),
        ]
        .into_iter()
        .zip(completeness.bytes)
        {
            self.db_assets_total
                .get_or_create(&StatusLabels { status })
                .set(i64::try_from(count).unwrap_or(i64::MAX));
            self.db_assets_size_bytes
                .get_or_create(&StatusLabels { status })
                .set(i64::try_from(bytes).unwrap_or(i64::MAX));
        }
        self.db_last_sync_assets_seen
            .set(i64::try_from(assets_seen).unwrap_or(i64::MAX));
    }

    /// Increment the counter for failed DB summary reads.
    ///
    /// Call this whenever reading the state for a metrics update fails, so
    /// the failure is visible in `/metrics` rather than only in the log.
    pub(crate) fn record_db_summary_failure(&self) {
        self.db_summary_read_failures.inc();
    }

    /// Serve `health` from `/healthz` and the health gauges.
    pub(crate) async fn set_health(&self, health: &HealthStatus) {
        self.set_health_gauges(health);
        self.inner.lock().await.health_snapshot = Some(health.clone());
    }

    /// Serve `health`, which an earlier run left, from the gauges only.
    /// `/healthz` says no cycle has completed yet.
    pub(crate) async fn carry_over_health(&self, health: &HealthStatus) {
        self.set_health_gauges(health);
        self.inner.lock().await.health_snapshot = None;
    }

    fn set_health_gauges(&self, health: &HealthStatus) {
        self.consecutive_failures
            .set(i64::from(health.consecutive_failures));
        let last_success_ts = health
            .last_success_at
            .map(|t| {
                #[allow(clippy::cast_precision_loss, reason = "OpenMetrics timestamp format is f64 seconds; precision loss at the second level is below the metric's granularity")]
                let ts = t.as_second() as f64;
                ts
            })
            .unwrap_or(0.0);
        self.last_success_timestamp.set(last_success_ts);
    }
}

// ── HTTP handlers ─────────────────────────────────────────────────────────────

async fn handle_metrics(State(handle): State<MetricsHandle>) -> impl IntoResponse {
    let mut buf = String::new();
    encode(&mut buf, &handle.registry).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "Failed to encode Prometheus metrics");
    });

    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/openmetrics-text; version=1.0.0; charset=utf-8"),
        )],
        buf,
    )
}

async fn handle_healthz(State(handle): State<MetricsHandle>) -> impl IntoResponse {
    let inner = handle.inner.lock().await;
    let staleness_threshold = inner.staleness_threshold;
    match &inner.health_snapshot {
        Some(h) => {
            let consecutive_failures = h.consecutive_failures;
            let stale = match (staleness_threshold, h.last_success_at) {
                (Some(max_age), Some(last_success)) => {
                    crate::dates::now().duration_since(last_success) > max_age
                }
                _ => false,
            };
            match serde_json::to_string_pretty(h) {
                Ok(json) => {
                    let status = if consecutive_failures >= UNHEALTHY_CONSECUTIVE_FAILURES || stale
                    {
                        StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        StatusCode::OK
                    };
                    (
                        status,
                        [(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        )],
                        json,
                    )
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to serialize health status for /healthz");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        [(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        )],
                        r#"{"error":"serialization failed"}"#.to_string(),
                    )
                }
            }
        }
        None => (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            STARTING_HEALTH_BODY.to_string(),
        ),
    }
}

#[cfg(test)]
pub(crate) async fn render_metrics_for_test(handle: &MetricsHandle) -> String {
    let response = handle_metrics(State(handle.clone())).await;
    let body = axum::body::to_bytes(
        axum::response::IntoResponse::into_response(response).into_body(),
        usize::MAX,
    )
    .await
    .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

/// Every metric `/metrics` serves, one line per series without its value,
/// after each family's type, for `tests/data/public-surface.txt`.
#[cfg(test)]
pub(crate) async fn surface_sample() -> String {
    let handle = MetricsHandle::new(None);
    let mut health = HealthStatus::new();
    health.last_sync_at = "2026-04-15T12:00:00Z".parse().ok();
    health.last_success_at = health.last_sync_at;
    use crate::sync_stats::FullEnumerationReason as Reason;
    const REASONS: [Reason; 2] = [Reason::NoStoredToken, Reason::PositionRejected];
    // A new reason has to be added to REASONS above.
    match REASONS[0] {
        Reason::NoStoredToken | Reason::PositionRejected => {}
    }
    for reason in REASONS {
        let stats = SyncStats {
            full_enumeration_reason: Some(reason),
            interrupted: true,
            ..SyncStats::default()
        };
        handle.update(&stats, &health).await;
    }
    handle.record_session_expiration();
    handle.record_db_summary_failure();
    handle.update_db_stats(&crate::sync_core::state::Completeness::default(), 0);
    // Families keep the order they are served in. The series of a family
    // come out in no fixed order, so they are sorted.
    let mut families: Vec<(String, Vec<String>)> = Vec::new();
    for line in render_metrics_for_test(&handle).await.lines() {
        if let Some(family) = line.strip_prefix("# TYPE ") {
            families.push((format!("TYPE {family}"), Vec::new()));
        } else if !line.starts_with('#')
            && let Some((_, series)) = families.last_mut()
        {
            let name = line.rsplit_once(' ').map_or(line, |(name, _)| name);
            series.push(format!("  {name}"));
        }
    }
    let mut out = String::new();
    for (family, mut series) in families {
        series.sort();
        out.push_str(&family);
        out.push('\n');
        for name in series {
            out.push_str(&name);
            out.push('\n');
        }
    }
    out
}

// ── Server entrypoint ─────────────────────────────────────────────────────────

/// Bind and spawn the metrics HTTP server as a background tokio task.
///
/// Binds synchronously so that a misconfigured port fails at startup rather
/// than silently. Returns a `MetricsHandle` the sync loop uses to push metrics
/// after each cycle and a `JoinHandle` so the sync loop can await graceful
/// shutdown before the runtime drops. The server shuts down gracefully when
/// `shutdown_token` is cancelled.
pub(crate) fn spawn_server(
    bind: std::net::IpAddr,
    port: u16,
    shutdown_token: CancellationToken,
    staleness_threshold: Option<jiff::SignedDuration>,
) -> anyhow::Result<(MetricsHandle, tokio::task::JoinHandle<()>, SocketAddr)> {
    let handle = MetricsHandle::new(staleness_threshold);
    let app = Router::new()
        .route("/metrics", get(handle_metrics))
        .route("/healthz", get(handle_healthz))
        .with_state(handle.clone());

    let addr = SocketAddr::new(bind, port);
    let std_listener = std::net::TcpListener::bind(addr)
        .map_err(|e| anyhow::anyhow!("Could not start the /metrics and /healthz server on {bind}:{port}: {e}. If another program uses the port, set [server].port to a free one."))?;
    let local_addr = std_listener.local_addr()?;
    std_listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(std_listener)?;

    tracing::info!(
        bind = %local_addr.ip(),
        port = local_addr.port(),
        "HTTP server listening (serving /healthz and /metrics)"
    );

    let task = tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(async move { shutdown_token.cancelled().await })
            .await
        {
            tracing::warn!(error = %e, "The /metrics and /healthz server stopped with an error");
        }
        tracing::info!(port = local_addr.port(), "HTTP server stopped");
    });

    Ok((handle, task, local_addr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;

    fn healthy_status(consecutive_failures: u32) -> HealthStatus {
        let mut h = HealthStatus::new();
        if consecutive_failures == 0 {
            h.record_success();
        } else {
            for i in 0..consecutive_failures {
                h.record_failure(&format!("error {i}"));
            }
        }
        h
    }

    fn stats_with(downloaded: usize, failed: u64, bytes: u64) -> SyncStats {
        SyncStats {
            downloaded,
            failed_this_cycle: failed,
            bytes_downloaded: bytes,
            ..SyncStats::default()
        }
    }

    async fn render_metrics(handle: &MetricsHandle) -> String {
        super::render_metrics_for_test(handle).await
    }

    async fn render_healthz(handle: &MetricsHandle) -> (axum::http::StatusCode, String) {
        let response = axum::response::IntoResponse::into_response(
            handle_healthz(State(handle.clone())).await,
        );
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    // ── /metrics content-type ─────────────────────────────────────────────────

    #[tokio::test]
    async fn metrics_response_has_openmetrics_content_type() {
        let handle = MetricsHandle::new(None);
        let response =
            axum::response::IntoResponse::into_response(handle_metrics(State(handle)).await);
        let content_type = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(
            content_type.contains("application/openmetrics-text"),
            "unexpected content-type: {content_type}"
        );
    }

    // ── counter accumulation ──────────────────────────────────────────────────

    #[tokio::test]
    async fn counters_reflect_single_cycle() {
        let handle = MetricsHandle::new(None);
        let stats = stats_with(5, 2, 1024);
        handle.update(&stats, &healthy_status(0)).await;

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_sync_downloaded_total 5"),
            "output:\n{output}"
        );
        assert!(
            output.contains("kei_sync_failed_total 2"),
            "output:\n{output}"
        );
        assert!(
            output.contains("kei_sync_bytes_downloaded_total 1024"),
            "output:\n{output}"
        );
    }

    #[tokio::test]
    async fn counters_accumulate_across_cycles() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&stats_with(3, 1, 500), &healthy_status(0))
            .await;
        handle
            .update(&stats_with(4, 0, 300), &healthy_status(0))
            .await;

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_sync_downloaded_total 7"),
            "output:\n{output}"
        );
        assert!(
            output.contains("kei_sync_failed_total 1"),
            "output:\n{output}"
        );
        assert!(
            output.contains("kei_sync_bytes_downloaded_total 800"),
            "output:\n{output}"
        );
    }

    /// The counters add what happened this cycle, not the totals the report
    /// carries: copies still failing from earlier cycles, the library size,
    /// and metadata writes refused or waiting.
    #[tokio::test]
    async fn counters_add_this_cycles_events_not_backlog_totals() {
        let handle = MetricsHandle::new(None);
        let stats = SyncStats {
            assets_seen: 5000,
            failed: 40,
            failed_this_cycle: 3,
            exif_failures: 9,
            metadata_failed: 2,
            ..SyncStats::default()
        };
        handle.update(&stats, &healthy_status(0)).await;
        handle.update(&stats, &healthy_status(0)).await;

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_sync_failed_total 6"),
            "output:\n{output}"
        );
        assert!(
            output.contains("kei_sync_exif_failures_total 4"),
            "output:\n{output}"
        );
        assert!(
            !output.contains("kei_sync_assets_seen_total"),
            "output:\n{output}"
        );
    }

    /// Counters the v0.30 engine never set are not exported.
    #[tokio::test]
    async fn counters_the_sync_core_never_sets_are_not_exported() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;

        let output = render_metrics(&handle).await;
        for retired in [
            "kei_sync_skipped",
            "kei_sync_disk_bytes_written",
            "kei_sync_state_write_failures",
            "kei_sync_enumeration_errors",
            "kei_sync_pagination_shortfall",
            "kei_sync_token_blocked_cycles",
            "kei_sync_tail_probes",
            "kei_sync_count_undercount_assets",
            "kei_sync_same_cycle_recovery",
        ] {
            assert!(!output.contains(retired), "{retired} in:\n{output}");
        }
    }

    #[tokio::test]
    async fn full_enumeration_reason_counter_uses_bounded_label() {
        let handle = MetricsHandle::new(None);
        let stats = SyncStats {
            full_enumeration_reason: Some(
                crate::sync_stats::FullEnumerationReason::PositionRejected,
            ),
            ..SyncStats::default()
        };
        handle.update(&stats, &healthy_status(0)).await;

        let output = render_metrics(&handle).await;
        assert!(
            output
                .contains("kei_sync_full_enumeration_reason_total{reason=\"position_rejected\"} 1"),
            "output:\n{output}"
        );
    }

    // ── interrupted counter ───────────────────────────────────────────────────

    #[tokio::test]
    async fn non_interrupted_cycle_does_not_increment_counter() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;

        let output = render_metrics(&handle).await;
        assert!(
            !output.contains("kei_sync_interrupted_cycles_total 1"),
            "output:\n{output}"
        );
    }

    // ── session expiration counter ────────────────────────────────────────────

    #[tokio::test]
    async fn session_expiration_counter_increments() {
        let handle = MetricsHandle::new(None);
        handle.record_session_expiration();
        handle.record_session_expiration();

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_sync_session_expirations_total 2"),
            "output:\n{output}"
        );
    }

    // ── health gauges ─────────────────────────────────────────────────────────

    #[tokio::test]
    async fn consecutive_failures_gauge_tracks_health() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(3))
            .await;

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_health_consecutive_failures 3"),
            "output:\n{output}"
        );
    }

    #[tokio::test]
    async fn consecutive_failures_gauge_resets_on_success() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(3))
            .await;
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_health_consecutive_failures 0"),
            "output:\n{output}"
        );
    }

    // ── /healthz endpoint ─────────────────────────────────────────────────────

    #[tokio::test]
    async fn healthz_returns_200_before_first_cycle() {
        let handle = MetricsHandle::new(None);
        let (status, body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let json: serde_json::Value =
            serde_json::from_str(&body).expect("healthz body should be valid JSON");
        assert_eq!(json["status"], "no sync cycle completed yet");
    }

    #[tokio::test]
    async fn healthz_returns_200_after_successful_cycle() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;

        let (status, body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        serde_json::from_str::<serde_json::Value>(&body)
            .expect("healthz body should be valid JSON");
    }

    #[tokio::test]
    async fn healthz_returns_503_when_consecutive_failures_reaches_threshold() {
        let handle = MetricsHandle::new(None);
        handle
            .update(
                &SyncStats::default(),
                &healthy_status(UNHEALTHY_CONSECUTIVE_FAILURES),
            )
            .await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    /// kei waiting for a two-factor code reads as unhealthy at once, after
    /// a healthy cycle and before the first one, and says why.
    #[tokio::test]
    async fn healthz_returns_503_while_kei_waits_for_a_two_factor_code() {
        let dir = tempfile::tempdir().unwrap();
        let health = crate::health::Health::load(dir.path()).await;
        let handle = MetricsHandle::new(Some(jiff::SignedDuration::from_hours(48)));
        health.attach_metrics(handle.clone()).await;
        let (status, _) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK, "nothing pushed yet");

        health.record_code_wait("Run `kei login get-code`.").await;
        let (status, body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            json["last_error"],
            "iCloud needs a two-factor code. Run `kei login get-code`."
        );
        assert_eq!(json["consecutive_failures"], 1);
        assert!(
            render_metrics_for_test(&handle)
                .await
                .contains("kei_health_consecutive_failures 1")
        );

        // The first sync can take hours; it must not read as still waiting.
        health.record_signed_in().await;
        let (status, body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(body.contains("no sync cycle completed yet"), "{body}");

        health
            .record(crate::health::HealthStatus::record_success)
            .await;
        let (status, _) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    /// After a restart the gauges keep the count and the last healthy sync,
    /// so an alert does not resolve. `/healthz` starts over, so the sync
    /// that could fix it is not cut short by a restart of an unhealthy
    /// container.
    #[tokio::test]
    async fn a_restart_keeps_the_health_gauges_and_starts_healthz_over() {
        let dir = tempfile::tempdir().unwrap();
        let before = crate::health::Health::load(dir.path()).await;
        before.record(|h| h.record_success()).await;
        let status = before.record(|h| h.record_failure("no disk")).await;

        let health = crate::health::Health::load(dir.path()).await;
        let handle = MetricsHandle::new(None);
        health.attach_metrics(handle.clone()).await;

        let metrics = render_metrics_for_test(&handle).await;
        assert!(
            metrics.contains("kei_health_consecutive_failures 1"),
            "{metrics}"
        );
        #[allow(clippy::cast_precision_loss, reason = "a recent Unix time fits")]
        let last_success = status.last_success_at.unwrap().as_second() as f64;
        assert!((handle.last_success_timestamp.get() - last_success).abs() < 1.0);
        let (status, body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    }

    #[tokio::test]
    async fn healthz_returns_200_when_consecutive_failures_below_threshold() {
        let handle = MetricsHandle::new(None);
        handle
            .update(
                &SyncStats::default(),
                &healthy_status(UNHEALTHY_CONSECUTIVE_FAILURES - 1),
            )
            .await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn healthz_body_contains_expected_fields() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;

        let (_status, body) = render_healthz(&handle).await;
        let json: serde_json::Value =
            serde_json::from_str(&body).expect("healthz body should be valid JSON");
        assert!(
            json.get("consecutive_failures").is_some(),
            "missing consecutive_failures"
        );
        assert!(json.get("last_sync_at").is_some(), "missing last_sync_at");
        assert!(
            json.get("last_success_at").is_some(),
            "missing last_success_at"
        );
        assert!(
            json.get("unattributed_legacy_assets").is_none()
                && json.get("unattributed_legacy_pending").is_none(),
            "{json}"
        );
    }

    // ── /healthz staleness threshold ───────────────────────────────────────

    async fn set_threshold(handle: &MetricsHandle, max_age: Option<jiff::SignedDuration>) {
        handle.inner.lock().await.staleness_threshold = max_age;
    }

    async fn backdate_last_success(handle: &MetricsHandle, secs_ago: i64) {
        let mut inner = handle.inner.lock().await;
        if let Some(snap) = inner.health_snapshot.as_mut() {
            let past = crate::dates::now() - jiff::SignedDuration::from_secs(secs_ago);
            snap.last_sync_at = Some(past);
            snap.last_success_at = Some(past);
        }
    }

    #[tokio::test]
    async fn healthz_returns_503_when_last_success_is_stale() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;
        // 600s threshold; backdate last_success to 1200s ago
        set_threshold(&handle, Some(jiff::SignedDuration::from_secs(600))).await;
        backdate_last_success(&handle, 1200).await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn healthz_returns_200_when_last_success_is_fresh() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;
        set_threshold(&handle, Some(jiff::SignedDuration::from_secs(600))).await;
        backdate_last_success(&handle, 100).await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn healthz_staleness_disabled_when_threshold_is_none() {
        let handle = MetricsHandle::new(None);
        handle
            .update(&SyncStats::default(), &healthy_status(0))
            .await;
        // No threshold set, last_success 10 years ago — must still be 200
        backdate_last_success(&handle, 10 * 365 * 24 * 3600).await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn healthz_staleness_tripped_also_when_failures_high() {
        // Both conditions at once -> 503
        let handle = MetricsHandle::new(None);
        handle
            .update(
                &SyncStats::default(),
                &healthy_status(UNHEALTHY_CONSECUTIVE_FAILURES),
            )
            .await;
        set_threshold(&handle, Some(jiff::SignedDuration::from_secs(60))).await;
        backdate_last_success(&handle, 120).await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn healthz_staleness_ignored_when_last_success_never_set() {
        // First cycle failed -> no last_success_at. Staleness must not trip
        // because we have no anchor timestamp yet; failures alone drive 503.
        let handle = MetricsHandle::new(None);
        let mut h = HealthStatus::new();
        handle.update(&SyncStats::default(), &h).await;
        set_threshold(&handle, Some(jiff::SignedDuration::from_secs(1))).await;

        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        h.record_failure("first ever");
        handle.update(&SyncStats::default(), &h).await;
        let (status, _body) = render_healthz(&handle).await;
        assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }

    // ── DB-backed gauges ──────────────────────────────────────────────────────

    #[tokio::test]
    async fn db_metric_names_present_in_output() {
        let handle = MetricsHandle::new(None);
        handle.update_db_stats(
            &crate::sync_core::state::Completeness {
                done: 1,
                pending: 2,
                failed: 3,
                modified: 4,
                needs_you: 5,
                bytes: [1024, 0, 0, 0, 0],
            },
            1,
        );

        let output = render_metrics(&handle).await;
        for (status, count) in [
            ("saved", 1),
            ("owed", 2),
            ("failed", 3),
            ("locally_modified", 4),
            ("needs_you", 5),
        ] {
            let line = format!("kei_db_assets_total{{status=\"{status}\"}} {count}");
            assert!(output.contains(&line), "missing {line:?} in:\n{output}");
        }
        assert!(
            !output.contains("status=\"downloaded\"") && !output.contains("status=\"pending\""),
            "{output}"
        );
        assert!(
            output.contains("kei_db_assets_total"),
            "kei_db_assets_total missing from /metrics output:\n{output}"
        );
        assert!(
            output.contains("kei_db_assets_size_bytes"),
            "kei_db_assets_size_bytes missing from /metrics output:\n{output}"
        );
        assert!(
            output.contains("kei_db_last_sync_assets_seen"),
            "kei_db_last_sync_assets_seen missing from /metrics output:\n{output}"
        );
    }

    #[tokio::test]
    async fn db_summary_failure_counter_increments() {
        let handle = MetricsHandle::new(None);
        handle.record_db_summary_failure();
        handle.record_db_summary_failure();

        let output = render_metrics(&handle).await;
        assert!(
            output.contains("kei_db_summary_read_failures_total 2"),
            "db_summary_read_failures counter missing or wrong:\n{output}"
        );
    }

    /// Regression test for https://github.com/rhoopr/kei/issues/248
    ///
    /// `spawn_server()` must not panic when called from within a tokio runtime
    /// with a `staleness_threshold` set. Before the fix, `blocking_lock()` was
    /// used inside the tokio runtime, which panics unconditionally regardless
    /// of lock contention.
    #[tokio::test]
    async fn spawn_server_with_staleness_threshold_does_not_panic_inside_runtime() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "spawn_server_with_staleness_threshold_does_not_panic_inside_runtime",
        ) {
            return;
        }
        let token = CancellationToken::new();
        // Port 0 lets the OS pick a free ephemeral port.
        let result = spawn_server(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
            token.clone(),
            Some(jiff::SignedDuration::from_secs(3600)),
        );
        assert!(
            result.is_ok(),
            "spawn_server panicked or errored inside tokio runtime: {:?}",
            result.err()
        );
        token.cancel();
    }

    /// Full end-to-end smoke test: the real axum stack, a real TCP socket, and a
    /// real HTTP client. Catches regressions anywhere between `spawn_server` and
    /// the response body that the handler unit tests (which call `handle_*`
    /// directly against a `State`) cannot see.
    #[tokio::test]
    async fn spawn_server_serves_metrics_and_healthz_over_http() {
        if crate::test_helpers::skip_if_loopback_bind_blocked(
            "spawn_server_serves_metrics_and_healthz_over_http",
        ) {
            return;
        }
        let token = CancellationToken::new();
        let (_handle, task, addr) = spawn_server(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            0,
            token.clone(),
            Some(jiff::SignedDuration::from_secs(3600)),
        )
        .expect("spawn_server should bind and spawn");

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();

        // Test binds loopback explicitly; dial the same. (Prod binds 0.0.0.0
        // by default, but keeping the test on loopback sidesteps Windows'
        // AddrNotAvailable-on-connect behavior for 0.0.0.0.)
        let base = format!("http://127.0.0.1:{}", addr.port());

        let metrics_resp = client
            .get(format!("{base}/metrics"))
            .send()
            .await
            .expect("GET /metrics should succeed");
        assert_eq!(metrics_resp.status(), reqwest::StatusCode::OK);
        let ct = metrics_resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            ct.contains("application/openmetrics-text"),
            "unexpected content-type: {ct}"
        );
        let body = metrics_resp.text().await.unwrap();
        assert!(
            body.contains("kei_sync_downloaded_total"),
            "expected kei_sync_* counters in body:\n{body}"
        );

        let healthz_resp = client
            .get(format!("{base}/healthz"))
            .send()
            .await
            .expect("GET /healthz should succeed");
        assert_eq!(healthz_resp.status(), reqwest::StatusCode::OK);
        let body = healthz_resp.text().await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&body).expect("healthz body should be valid JSON");
        assert_eq!(json["status"], "no sync cycle completed yet");

        token.cancel();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), task).await;
    }
}
