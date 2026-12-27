//! Drive sync core cycles for the `sync` command and watch mode.

use std::path::PathBuf;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::account::AccountOwner;
use crate::auth::SharedSession;
use crate::config::Config;
use crate::download::filter::PathDerivationConfig;
use crate::icloud::photos::{PRIMARY_ZONE_NAME, PhotoLibrary};
use crate::personality::narration;
use crate::retry::RetryConfig;

use super::{CoreConfig, CycleReport, run_cycle};

pub(crate) struct Run<'a> {
    pub(crate) config: &'a Config,
    pub(crate) libraries: Vec<PhotoLibrary>,
    pub(crate) session: SharedSession,
    pub(crate) owner: &'a AccountOwner,
    pub(crate) retry: RetryConfig,
    pub(crate) shutdown: &'a CancellationToken,
    pub(crate) notifier: &'a crate::notifications::Notifier,
    /// Present in watch mode, where `/metrics` and `/healthz` are served.
    pub(crate) metrics: Option<&'a crate::metrics::MetricsHandle>,
    /// Used to sign in again when iCloud refuses the session.
    pub(crate) password: &'a crate::password::PasswordProvider,
    pub(crate) input_mode: crate::InputMode,
    pub(crate) systemd: crate::systemd::SystemdNotifier,
    /// `kei service run`: a requested stop is clean even for a dry run.
    pub(crate) service_mode: bool,
}

/// Run one cycle, or cycles at the watch interval until shutdown.
pub(crate) async fn run(run: Run<'_>) -> anyhow::Result<()> {
    let config = run.config;
    let location = super::access::Location::resolve(
        &config.auth.cookie_directory,
        &config.auth.username,
        config.auth.domain.as_str(),
    )
    .await?;
    if config.runtime.dry_run {
        preview(&run, &location).await?;
        if run.shutdown.is_cancelled() {
            return crate::shutdown::stop_result(run.service_mode);
        }
        return Ok(());
    }
    let mut state =
        super::access::open_or_create(&location, run.owner, &config.download.directory).await?;
    let core = core_config(config, run.retry);
    anyhow::ensure!(!run.libraries.is_empty(), "No library is selected.");

    let status_command =
        crate::cli::command_for_config("status", config.runtime.config_path.as_deref());
    let mut reauth_attempts = 0;
    loop {
        run.notifier.notify(
            crate::notifications::Event::SyncStarted,
            "Sync cycle starting",
            &config.auth.username,
            None,
            None,
        );
        crate::support::begin(crate::support::runtime_configuration(config));
        let started = std::time::Instant::now();
        let client = run.session.read().await.download_client().clone();
        let report = run_cycle(&state, &run.libraries, &core, &client, run.shutdown).await?;
        let scope = cycle_scope(config, &state, &run.libraries, &report).await;
        log_report(&report, &scope);
        if let Some(line) = result_line(&report, &status_command) {
            narration::line_to_stderr(config.ui.personality_mode, &line);
        }
        publish(&run, &state, &report, &scope, started.elapsed()).await;
        if config.watch.interval.is_none()
            && !report.interrupted
            && let Some(error) = cycle_failure(&report)
        {
            return Err(error);
        }
        if report.session_expired && !run.shutdown.is_cancelled() {
            if let Some(metrics) = run.metrics {
                metrics.record_session_expiration();
            }
            // Everything observed so far is recorded; sign in again and
            // repeat the cycle from the saved positions. Signing in again
            // lets the account lock go, so the state is closed until then.
            close_before_letting_go(state).await;
            if !crate::startup::session::recover_cycle_unless_stopped(&run, &mut reauth_attempts)
                .await?
            {
                return crate::shutdown::stop_result(
                    config.watch.interval.is_some() || run.service_mode,
                );
            }
            state = super::access::open_or_create(&location, run.owner, &config.download.directory)
                .await?;
            continue;
        }
        reauth_attempts = 0;
        // A shutdown after the cycle ended also waits for the next one.
        if !run.shutdown.is_cancelled()
            && super::upgrade::cycle_allows_cleanup(&report)
            && let Some(finished) =
                super::upgrade::finish(&state, &core.directory, &zone_names(&run.libraries)).await?
        {
            if finished.removed_previous {
                tracing::info!(
                    freed_bytes = finished.freed,
                    "Removed the previous state file and its backups"
                );
            }
            if finished.leftovers > 0 {
                tracing::warn!(
                    files = finished.leftovers,
                    "Some files saved before the upgrade or the state reset were not taken over, \
                     usually because kei now places them in another folder or under another \
                     name. They stay on disk and kei no longer tracks them. One can be the only \
                     copy of a photo, so check before you delete any. \
                     `kei status --leftovers` lists them; `kei reset leftovers` dismisses the list."
                );
            }
        }
        let Some(interval) = config.watch.interval else {
            // The cycle's own record of the stop, as publish and the run's
            // outcome read it; a signal after the cycle finished does not
            // turn a finished run into a stopped one.
            return one_shot_end(&report);
        };
        // Let another kei process use the session while this one sleeps.
        // CONTRACT: RESTART_RESUMES_OWED_WORK
        // A command that takes the lock meanwhile, such as `kei reset
        // state`, may replace the state file and remove its log. The state
        // is closed first, with everything recorded, and opened again once
        // the lock is back, so no record goes to a file that was replaced.
        close_before_letting_go(state).await;
        // A stop during the cycle does not start a wait.
        if run.shutdown.is_cancelled() {
            return crate::shutdown::stop_result(true);
        }
        if let Err(error) = run.session.read().await.release_lock() {
            tracing::warn!(error = %error, "Could not release the session lock before waiting");
        }
        run.systemd
            .notify_status(&format!("Waiting {interval} seconds..."));
        tracing::info!(interval_secs = interval, "Waiting before next cycle");
        narration::line_to_stderr(config.ui.personality_mode, &next_sync_line(interval));
        tokio::select! {
            () = run.shutdown.cancelled() => return crate::shutdown::stop_result(true),
            () = wait_out(Duration::from_secs(interval), crate::dates::now) => {}
        }
        if !crate::startup::session::reacquire_session_unless_stopped(&run).await? {
            return crate::shutdown::stop_result(true);
        }
        state =
            super::access::open_or_create(&location, run.owner, &config.download.directory).await?;
    }
}

/// Close the state before the sync lets the account lock go. Every record
/// is already committed, so a close that fails, for example because `kei
/// verify` has the file open and SQLite cannot fold its log in, is not
/// fatal: the connection is dropped either way and the next cycle opens the
/// state again.
async fn close_before_letting_go(state: super::State) {
    if let Err(error) = state.close().await {
        tracing::warn!(
            error = %format!("{error:#}"),
            "Could not tidy up the state database, usually because another kei command has it open. Nothing is lost; kei opens it again for the next sync"
        );
    }
}

/// Report one cycle to the health file, metrics, the notification script,
/// the JSON report and support history. Failures here are logged, never fatal.
async fn publish(
    run: &Run<'_>,
    state: &super::State,
    report: &CycleReport,
    scope: &crate::config::Scope,
    elapsed: Duration,
) {
    let config = run.config;
    let interrupted = report.interrupted;
    let status = cycle_status(report, interrupted);
    let ok = status == "success";
    let assets_seen = match state.asset_count().await {
        Ok(count) => count,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Could not count the photos in the state database; this sync reports 0 photos seen");
            0
        }
    };
    let stats = crate::sync_stats::SyncStats {
        assets_seen,
        downloaded: usize::try_from(
            report
                .zones
                .iter()
                .map(|zone| zone.drain.downloaded)
                .sum::<u64>(),
        )
        .unwrap_or(usize::MAX),
        failed: usize::try_from(report.completeness.failed).unwrap_or(usize::MAX),
        bytes_downloaded: report.zones.iter().map(|zone| zone.drain.bytes).sum(),
        exif_failures: usize::try_from(
            report
                .zones
                .iter()
                .map(|zone| zone.metadata.failed + zone.metadata.refused + zone.metadata.deferred)
                .sum::<u64>(),
        )
        .unwrap_or(usize::MAX),
        failed_this_cycle: report.zones.iter().map(|zone| zone.drain.failed).sum(),
        metadata_failed: report.metadata_failed(),
        elapsed_secs: elapsed.as_secs_f64(),
        interrupted,
        rate_limited: report.rate_limited,
        full_enumeration_reason: if report.zones.iter().any(|zone| zone.position_reset) {
            Some(crate::sync_stats::FullEnumerationReason::PositionRejected)
        } else if report.zones.iter().any(|zone| zone.full_listing) {
            Some(crate::sync_stats::FullEnumerationReason::NoStoredToken)
        } else {
            None
        },
    };
    let problem = report.health_problem();
    let health = run
        .notifier
        .health()
        .record(|health| {
            if !interrupted {
                match problem {
                    None => health.record_success(),
                    Some(problem) => health.record_failure(&problem),
                }
            }
        })
        .await;
    if let Some(metrics) = run.metrics {
        metrics.update(&stats, &health).await;
        metrics.update_db_stats(&report.completeness, assets_seen);
    }
    let backup = report.backup();
    if let Some(path) = &config.report.json {
        let failed = state
            .list_files(&[super::state::FileState::Failed])
            .await
            .unwrap_or_default();
        let needs_you = match state.held_copies().await {
            Ok(held) => Some(held),
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "Could not count the copies that need you; the report leaves that count out");
                None
            }
        };
        let outcome = Outcome {
            status,
            backup: &backup,
            scope,
            metadata: metadata_backlog(config, state, &run.libraries).await,
            needs_you,
        };
        write_report(config, path, &stats, &outcome, &failed).await;
    }
    run.notifier.notify(
        if ok {
            crate::notifications::Event::SyncComplete
        } else {
            crate::notifications::Event::SyncFailed
        },
        if ok {
            "Sync cycle completed"
        } else {
            "Sync cycle finished with failures"
        },
        &config.auth.username,
        Some(&crate::notifications::SyncNotificationData::new(
            &stats, &backup,
        )),
        config.report.json.as_deref(),
    );
    crate::support::complete(&stats, status);
}

/// Metadata writes still due, when a metadata output is enabled. Read from
/// durable state; a read failure leaves the field out of the report.
async fn metadata_backlog(
    config: &Config,
    state: &super::State,
    libraries: &[PhotoLibrary],
) -> Option<super::state::MetadataBacklog> {
    if !config.metadata.writes_anything() {
        return None;
    }
    match super::metadata::backlog(state, zone_names(libraries)).await {
        Ok(backlog) => Some(backlog),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Could not count owed metadata writes for the report");
            None
        }
    }
}

fn zone_names(libraries: &[PhotoLibrary]) -> Vec<String> {
    libraries
        .iter()
        .map(|library| library.zone_name().to_owned())
        .collect()
}

/// What the backup covers after a cycle. The libraries kei knows of are the
/// ones selected now and the ones the state recorded earlier.
async fn cycle_scope(
    config: &Config,
    state: &super::State,
    libraries: &[PhotoLibrary],
    report: &CycleReport,
) -> crate::config::Scope {
    let mut known = zone_names(libraries);
    match state.zones().await {
        Ok(zones) => known.extend(zones.into_iter().map(|zone| zone.zone)),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Could not read which libraries earlier syncs saved; the backup summary may miss a library you stopped selecting");
        }
    }
    config.backup_scope(report.unselected_shared, &known)
}

/// The cycle's outcome as the JSON report states it.
struct Outcome<'a> {
    status: &'static str,
    backup: &'a super::Backup,
    scope: &'a crate::config::Scope,
    metadata: Option<super::state::MetadataBacklog>,
    needs_you: Option<super::state::HeldCopies>,
}

/// Plan a cycle against a scratch copy of the state and report what a sync
/// would download. Real state and media are not changed.
async fn preview(run: &Run<'_>, location: &super::access::Location) -> anyhow::Result<()> {
    let config = run.config;
    let scratch = location.current.with_extension("preview.db");
    super::upgrade::remove_sqlite_files(&scratch).await?;
    let prepared = async {
        // The real state is only read: a dry run changes nothing it records.
        let copied = super::access::copy_unchanged(location, run.owner, &scratch).await?;
        if !copied && location.legacy.exists() {
            super::upgrade::prepare(
                &location.legacy,
                &scratch,
                run.owner,
                &config.download.directory,
            )
            .await?;
        }
        super::State::open(&scratch).await
    }
    .await;
    let state = match prepared {
        Ok(state) => state,
        Err(error) => {
            // A copy that failed partway is not left in the data folder.
            if let Err(cleanup) = super::upgrade::remove_sqlite_files(&scratch).await {
                tracing::debug!(error = %format!("{cleanup:#}"), "Could not remove the dry run's scratch copy of the state");
            }
            return Err(error);
        }
    };
    let mut core = core_config(config, run.retry);
    core.transfer = super::Transfer::None;
    let client = run.session.read().await.download_client().clone();
    let result = run_cycle(&state, &run.libraries, &core, &client, run.shutdown).await;
    let (owed, scope) = match &result {
        Ok(report) => (
            state.list_files(&[super::state::FileState::Pending]).await,
            Some(cycle_scope(config, &state, &run.libraries, report).await),
        ),
        Err(_) => (Ok(Vec::new()), None),
    };
    state.close().await?;
    super::upgrade::remove_sqlite_files(&scratch).await?;
    let report = result?;
    // A dry run of a cycle that would stop fails as the sync would.
    if let Some(problem) = &report.stopped {
        anyhow::bail!("{problem}");
    }
    let owed: Vec<_> = owed?.into_iter().filter(|file| file.wanted).collect();
    if config.runtime.only_print_filenames {
        for file in &owed {
            crate::output::println!("{}", config.download.directory.join(&file.path).display());
        }
    } else {
        log_report(&report, &scope.unwrap_or_default());
        let totals = crate::sync_stats::PlannedDownloads::of(
            owed.iter().map(|file| (file.rendition.as_str(), file.size)),
        );
        tracing::info!(
            would_download = owed.len(),
            would_download_bytes = totals.bytes,
            size = %crate::sync_stats::approximate_size(totals.bytes),
            originals = totals.originals,
            edits = totals.edits,
            raw_jpeg_alternatives = totals.alternatives,
            live_photo_videos = totals.live_videos,
            other = totals.other,
            "Dry run: no files or state were changed"
        );
        // A library kei could not list has its own warning; the totals would
        // read as the whole answer.
        if report.zones.iter().all(super::ZoneReport::listed_to_end) {
            narration::line_to_stderr(config.ui.personality_mode, &totals.summary());
        }
    }
    Ok(())
}

/// Write the JSON report for one cycle. Failures are logged, never fatal.
async fn write_report(
    config: &Config,
    path: &std::path::Path,
    stats: &crate::sync_stats::SyncStats,
    outcome: &Outcome<'_>,
    failed: &[super::state::ListedFile],
) {
    let shown = failed.len().min(crate::report::FAILED_ASSETS_CAP);
    let document = crate::report::SyncReport {
        version: crate::report::REPORT_VERSION,
        kei_version: env!("CARGO_PKG_VERSION"),
        timestamp: crate::dates::now().to_string(),
        status: outcome.status.to_owned(),
        backup: outcome.backup.as_str(),
        backup_reasons: outcome.backup.reasons.clone(),
        scope: outcome.scope.as_str(),
        scope_reasons: crate::report::ScopeReasonEntry::list(outcome.scope),
        metadata: outcome.metadata,
        options: crate::report::RunOptions::from_config(config),
        stats: stats.clone(),
        failed_assets: failed
            .iter()
            .take(shown)
            .map(crate::report::FailedAssetEntry::from_listed)
            .collect(),
        failed_assets_truncated: failed.len() - shown,
        needs_you: outcome.needs_you,
    };
    if let Err(error) = crate::report::write_report(path, &document).await {
        tracing::warn!(error = %format!("{error:#}"), "Could not write the sync report");
    }
}

/// Debug-only seam for the offline binary-boundary report test: write a
/// fixed report and exit before authentication. Release builds never skip
/// authentication from an environment variable.
#[cfg(debug_assertions)]
pub(crate) async fn maybe_write_offline_fake_report(config: &Config) -> anyhow::Result<bool> {
    const ENV: &str = "KEI_UNSTABLE_FAKE_SYNC_REPORT_FOR_TESTS";
    if std::env::var(ENV).as_deref() != Ok("1") {
        return Ok(false);
    }
    let Some(path) = config.report.json.as_deref() else {
        anyhow::bail!("{ENV}=1 requires [report].json");
    };
    tracing::warn!(
        env = ENV,
        "Offline fake sync report test seam enabled; exiting before authentication"
    );
    crate::support::begin(crate::support::runtime_configuration(config));
    let stats = crate::sync_stats::SyncStats {
        assets_seen: 3,
        downloaded: 2,
        bytes_downloaded: 4096,
        elapsed_secs: 0.125,
        ..crate::sync_stats::SyncStats::default()
    };
    let outcome = Outcome {
        status: "success",
        backup: &super::Backup::default(),
        scope: &config.backup_scope(0, &[]),
        metadata: None,
        needs_you: Some(Default::default()),
    };
    write_report(config, path, &stats, &outcome, &[]).await;
    crate::support::complete(&stats, "success");
    anyhow::ensure!(
        path.is_file(),
        "offline fake sync did not write {}",
        path.display()
    );
    Ok(true)
}

fn core_config(config: &Config, retry: RetryConfig) -> CoreConfig {
    let directory: PathBuf = config.download.directory.clone();
    let paths = PathDerivationConfig {
        directory: std::sync::Arc::from(directory.as_path()),
        folder_structure: config.download.folder_structure.clone(),
        folder_structure_albums: config.download.folder_structure_albums.as_str().into(),
        folder_structure_smart_folders: config
            .download
            .folder_structure_smart_folders
            .as_str()
            .into(),
        media: config.filters.media,
        skip_created_before: config.filters.skip_created_before,
        skip_created_after: config.filters.skip_created_after,
        live_photo_mode: config.photos.live_photo_mode,
        live_photo_mov_filename_policy: config.photos.live_photo_mov_filename_policy,
        edited_naming: config.photos.edited_naming,
        file_match_policy: config.photos.file_match_policy,
        keep_unicode_in_filenames: config.photos.keep_unicode_in_filenames,
        album_name: None,
        library: PRIMARY_ZONE_NAME.into(),
    };
    CoreConfig {
        directory,
        paths,
        albums: config.filters.selection.albums.clone(),
        smart_folders: config.filters.selection.smart_folders.clone(),
        unfiled: config.filters.selection.unfiled,
        temp_suffix: crate::download::PARTIAL_SUFFIX.to_owned(),
        concurrency: usize::from(config.download.threads_num.max(1)),
        retry,
        transfer: super::Transfer::All,
        bandwidth: config
            .download
            .bandwidth_limit
            .map(crate::download::BandwidthLimiter::new),
        metadata: crate::download::metadata_pass::Settings::from_config(
            &config.metadata,
            if config.runtime.repair_capture_timestamps {
                crate::download::CaptureTimestampRepair::ReplaceWithCaptureLocal
            } else {
                crate::download::CaptureTimestampRepair::Preserve
            },
            crate::download::PARTIAL_SUFFIX,
        ),
        refresh_metadata: config.runtime.refresh_metadata,
        min_free_bytes: crate::disk_space::MIN_FREE_BYTES,
        personality: config.ui.personality_mode,
    }
}

/// How a one-shot run ends after its cycle: stopped by a signal, partial
/// when copies or metadata writes failed or a library could not be read,
/// otherwise success, even with copies still owed. The stop is the cycle's
/// own record of it, as the report and `runs.outcome` read it.
pub(super) fn one_shot_end(report: &CycleReport) -> anyhow::Result<()> {
    if report.interrupted {
        return crate::shutdown::stop_result(false);
    }
    // Ends like a full data folder found outside a cycle: one plain message.
    if let Some(folder) = &report.data_folder_full {
        return Err(crate::disk_space::full::DataFolderFull {
            folder: folder.clone(),
        }
        .into());
    }
    match exit_problem(report) {
        Some(message) if report.failed_only_because_icloud_was_busy() => {
            Err(crate::BusySyncError(format!(
                "{message}. iCloud was busy and refused kei {} times; run kei again later",
                report.rate_limited
            ))
            .into())
        }
        Some(message) => Err(crate::PartialSyncError(message).into()),
        None => Ok(()),
    }
}

/// The cycle's `status` in the JSON report and support history.
pub(super) fn cycle_status(report: &CycleReport, interrupted: bool) -> &'static str {
    if interrupted {
        "interrupted"
    } else if report.stopped.is_some()
        || report.zones.iter().any(|zone| zone.error.is_some())
        || report.completeness.failed > 0
        || report.metadata_failed() > 0
    {
        "partial_failure"
    } else {
        "success"
    }
}

/// A cycle kei could not run, such as one stopped because the download
/// folder looks unmounted, fails a one-time sync with exit status 1, ahead
/// of [`exit_problem`]: no library was read, so the run is not partial.
pub(super) fn cycle_failure(report: &CycleReport) -> Option<anyhow::Error> {
    report
        .stopped
        .as_ref()
        .map(|problem| anyhow::anyhow!("{problem}"))
}

/// Why a one-shot sync exits unsuccessfully, if it does: a library that
/// could not be read or written comes first, since it says more than a
/// download count, then failed downloads, then metadata. A refused or
/// deferred metadata write is not a failure.
fn exit_problem(report: &CycleReport) -> Option<String> {
    if let Some(zone) = report.zones.iter().find(|zone| zone.error.is_some()) {
        return Some(format!(
            "Sync of {} did not finish: {}. Saved progress is kept and the next run continues from it",
            zone.zone,
            zone.error.as_deref().unwrap_or_default()
        ));
    }
    if report.completeness.failed > 0 {
        return Some(format!(
            "Sync finished with {} failed downloads; they are retried every run at first, then up to once a day",
            report.completeness.failed
        ));
    }
    let failed = report.metadata_failed();
    (failed > 0).then(|| {
        format!(
            "Sync finished with {failed} failed metadata writes; the copies are saved and the next run retries their metadata"
        )
    })
}

/// Wait for `interval`, counting time the computer spent asleep. The timer
/// alone stops during sleep, so a laptop would sync days late; the clock
/// alone can be set back. The wait ends when either says it is over.
async fn wait_out(interval: Duration, now: impl Fn() -> jiff::Timestamp) {
    const CHECK_EVERY: Duration = Duration::from_secs(60);
    let (started, clock) = (tokio::time::Instant::now(), now());
    loop {
        let by_clock = Duration::try_from(now().duration_since(clock)).unwrap_or_default();
        let left = interval.saturating_sub(started.elapsed().max(by_clock));
        if left.is_zero() {
            return;
        }
        tokio::time::sleep(left.min(CHECK_EVERY)).await;
    }
}

/// When the next watch-mode cycle starts, for the friendly display.
fn next_sync_line(interval: u64) -> String {
    crate::dates::now()
        .checked_add(Duration::from_secs(interval))
        .and_then(|next| crate::dates::LocalTime::in_host_zone(next).render("%Y-%m-%d %H:%M"))
        .map_or_else(
            |_| "Waiting for the next sync".to_owned(),
            |next| format!("Next sync: {next}. Press Ctrl+C to stop"),
        )
}

/// The cycle's result for the friendly display, which shows no INFO lines.
/// `None` when the cycle stopped early or repeats after a new sign-in: an
/// error or another cycle follows and says more.
fn result_line(report: &CycleReport, status_command: &str) -> Option<String> {
    if report.stopped.is_some() || report.session_expired {
        return None;
    }
    let downloaded = report.zones.iter().map(|zone| zone.drain.downloaded).sum();
    let c = report.completeness;
    let counts = format!(
        "downloaded {}, {} saved in total",
        narration::files(downloaded),
        c.done
    );
    if report.complete() {
        return Some(format!("✓ Sync complete: {counts}"));
    }
    let state = if report.interrupted {
        "Sync stopped"
    } else {
        "Sync finished, but the backup is not complete"
    };
    Some(format!(
        "{state}: {counts}, {} still to download, {} failed. Run `{status_command}` for details.",
        c.pending, c.failed
    ))
}

fn log_report(report: &CycleReport, scope: &crate::config::Scope) {
    for zone in &report.zones {
        // A cycle stopped before reading this library did not sync it.
        if report.stopped.is_some()
            && zone.pages == 0
            && zone.drain == super::drain::DrainStats::default()
        {
            continue;
        }
        tracing::info!(
            zone = %zone.zone,
            pages = zone.pages,
            caught_up = zone.caught_up,
            listed_again = zone.position_reset,
            indexing = zone.indexing,
            planned = zone.plan.planned,
            merged_or_burst_left_out = zone.plan.folded,
            merged_or_burst_kept = zone.plan.unmatched,
            merged_or_burst_waiting = zone.plan.deferred,
            downloaded = zone.drain.downloaded,
            adopted = zone.drain.adopted,
            failed = zone.drain.failed,
            locally_modified = zone.drain.modified,
            needs_you = zone.drain.held,
            "Library synced"
        );
        if zone.plan.undated > 0 {
            tracing::info!(
                zone = %zone.zone,
                photos = zone.plan.undated,
                "Some photos have no capture date from iCloud; they were placed in unknown-date \
                 folders and no capture date was written to them"
            );
        }
        if zone.plan.unknown_type > 0 {
            tracing::warn!(
                zone = %zone.zone,
                items = zone.plan.unknown_type,
                "kei cannot tell whether some items are photos or videos, so [filters].exclude \
                 does not leave them out; you do not need to do anything"
            );
        }
        if zone.skipped_records > 0 {
            tracing::warn!(
                zone = %zone.zone,
                records = zone.skipped_records,
                "iCloud sent some photo or album entries kei could not read; kei skipped them and synced the rest of the library"
            );
        }
        let m = zone.metadata;
        if m != super::metadata::MetadataStats::default() {
            tracing::info!(
                zone = %zone.zone,
                written = m.written,
                unchanged = m.unchanged,
                locally_modified = m.modified,
                needs_you = m.held,
                failed = m.failed,
                refused = m.refused,
                waiting = m.deferred,
                "Metadata updated"
            );
        }
    }
    if report.shared_album_folders > 0 {
        tracing::warn!(
            folders = report.shared_album_folders,
            "Some albums with the same name share one folder, so their copies are mixed. kei \
             leaves them as they are; `kei status` lists the folders."
        );
    }
    if report.unselected_shared > 0 {
        tracing::warn!(
            photos = report.unselected_shared,
            "Some photos are in a Shared Library this config does not select, so this config \
             does not save them. To save them here, add the library to [filters].libraries, for \
             example libraries = [\"primary\", \"shared\"]."
        );
    }
    if report.unlinked_stand_ins > 0 {
        tracing::warn!(
            photos = report.unlinked_stand_ins,
            "Some photos in the personal library link to a Shared Library in a form kei cannot \
             read, so kei cannot tell which library holds them. They are saved only if that \
             library is selected."
        );
    }
    if report.unselected_imported > 0 {
        tracing::warn!(
            copies = report.unselected_imported,
            "Some copies the previous release saved are in libraries this config does not \
             select, so kei no longer syncs them. The files stay on disk and are listed as \
             leftovers once the previous release's state is removed. To keep syncing a library, \
             add it to [filters].libraries, for example libraries = [\"all\"]. kei keeps files \
             already where it would save them and downloads the rest again. \
             `kei list libraries` shows the libraries."
        );
    }
    if report.rate_limited > 0 {
        tracing::info!(
            rate_limited = report.rate_limited,
            "iCloud was busy and refused kei {} times this sync (HTTP 429 or 503). kei \
             tries each request a few times; anything still not done is tried again next sync",
            report.rate_limited
        );
    }
    let c = report.completeness;
    let backup = report.backup();
    tracing::info!(
        saved = c.done,
        owed = c.pending,
        failed = c.failed,
        locally_modified = c.modified,
        needs_you = c.needs_you,
        backup = backup.as_str(),
        reasons = %backup.reasons_line(),
        scope = %scope,
        "Backup status"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_core::ZoneReport;

    /// How long the timer runs in a one-hour wait whose clock reads `clock`
    /// seconds after `timer` seconds.
    async fn timer_time(clock: fn(i64) -> i64) -> u64 {
        let started = tokio::time::Instant::now();
        let now = move || {
            let timer = i64::try_from(started.elapsed().as_secs()).unwrap();
            jiff::Timestamp::from_second(1_800_000_000 + clock(timer)).unwrap()
        };
        wait_out(Duration::from_secs(3600), now).await;
        started.elapsed().as_secs()
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_counts_time_asleep() {
        assert_eq!(timer_time(|timer| timer).await, 3600);
        // Asleep for two hours after ten minutes: over at the next check.
        let slept = |timer| if timer < 600 { timer } else { timer + 7200 };
        assert_eq!(timer_time(slept).await, 600);
        // A clock set back a day does not make the wait longer.
        let set_back = |timer| if timer < 600 { timer } else { timer - 86_400 };
        assert_eq!(timer_time(set_back).await, 3600);
    }

    #[test]
    fn the_result_line_says_how_the_cycle_ended() {
        let mut report = CycleReport::default();
        report.zones.push(ZoneReport {
            caught_up: true,
            ..ZoneReport::default()
        });
        report.zones[0].drain.downloaded = 1;
        report.completeness.done = 7;
        let line = |report: &CycleReport| result_line(report, "kei status");
        assert_eq!(
            line(&report).unwrap(),
            "✓ Sync complete: downloaded 1 file, 7 saved in total"
        );

        report.completeness.failed = 2;
        assert_eq!(
            line(&report).unwrap(),
            "Sync finished, but the backup is not complete: downloaded 1 file, 7 saved in total, \
             0 still to download, 2 failed. Run `kei status` for details."
        );
        report.interrupted = true;
        assert!(line(&report).unwrap().starts_with("Sync stopped: "));

        // The error, or the repeated cycle, that follows says more.
        report.stopped = Some("The download folder is missing".into());
        assert_eq!(line(&report), None);
        report.stopped = None;
        report.session_expired = true;
        assert_eq!(line(&report), None);
    }

    /// A step that found the data folder full ends a one-time sync with the
    /// same plain message and exit status as a full folder found outside a
    /// cycle, not as a partial sync quoting the zone's error.
    #[test]
    fn a_full_data_folder_ends_a_one_time_sync_with_the_plain_message() {
        let folder = PathBuf::from("/config");
        let mut report = CycleReport::default();
        report.zones.push(ZoneReport {
            zone: "PrimarySync".into(),
            error: Some("kei's data folder /config is full".into()),
            ..ZoneReport::default()
        });
        report.completeness.failed = 1;
        report.data_folder_full = Some(folder.clone());

        let error = one_shot_end(&report).unwrap_err();

        assert!(error.downcast_ref::<crate::PartialSyncError>().is_none());
        assert_eq!(
            error.to_string(),
            crate::disk_space::full::DataFolderFull { folder }.to_string()
        );
    }

    #[test]
    fn an_unreadable_library_is_named_before_the_download_count() {
        let mut report = CycleReport::default();
        report.zones.push(ZoneReport {
            zone: "PrimarySync".into(),
            error: Some("iCloud sent an unreadable list of library changes".into()),
            ..ZoneReport::default()
        });
        let message = exit_problem(&report).unwrap();
        assert!(
            message.contains("Sync of PrimarySync did not finish"),
            "{message}"
        );
        assert!(
            message.contains("unreadable list of library changes"),
            "{message}"
        );
        assert!(!message.contains("failed downloads"), "{message}");

        report.zones[0].error = None;
        assert_eq!(exit_problem(&report), None);
        report.completeness.failed = 2;
        assert!(
            exit_problem(&report)
                .unwrap()
                .contains("2 failed downloads")
        );
        // Metadata comes after downloads (#1117).
        report.zones[0].metadata.failed = 3;
        assert!(
            exit_problem(&report)
                .unwrap()
                .contains("2 failed downloads")
        );
        report.completeness.failed = 0;
        let message = exit_problem(&report).unwrap();
        assert!(message.contains("3 failed metadata writes"), "{message}");
    }

    /// A one-shot run exits 0 with copies still owed, 5 when the cycle ran
    /// but copies or metadata writes failed or a library could not be read,
    /// and 128 + the signal when a signal stopped it.
    #[test]
    fn a_one_shot_run_ends_with_the_documented_exit_code() {
        let code = |report: &CycleReport, stopped: bool| {
            let mut report = report.clone();
            report.interrupted = stopped;
            one_shot_end(&report)
                .err()
                .map_or(0, |error| crate::classify_exit_error(&error).exit_code())
        };
        let mut report = CycleReport::default();
        report.completeness.pending = 3;
        assert_eq!(code(&report, false), 0, "owed copies still exit 0");
        report.completeness.failed = 1;
        assert_eq!(code(&report, false), 5);
        report.completeness.failed = 0;
        report.zones.push(ZoneReport {
            zone: "PrimarySync".into(),
            error: Some("iCloud sent an unreadable list of library changes".into()),
            ..ZoneReport::default()
        });
        assert_eq!(code(&report, false), 5);
        assert_eq!(code(&report, true), 130, "a stop outranks failures");
        // #1117: failed metadata writes exit 5; refused or waiting ones,
        // and copies held from a metadata write, do not.
        report.zones[0].error = None;
        report.zones[0].metadata.refused = 1;
        report.zones[0].metadata.deferred = 1;
        report.zones[0].metadata.held = 1;
        assert_eq!(code(&report, false), 0);
        assert_eq!(cycle_status(&report, false), "success");
        report.zones[0].metadata.failed = 1;
        assert_eq!(code(&report, false), 5);
        assert_eq!(cycle_status(&report, false), "partial_failure");
    }

    /// A one-time sync whose only failures were iCloud refusing kei as busy
    /// exits 6, so a scheduler can wait and run it again. Any other failure
    /// alongside them keeps exit 5.
    #[test]
    fn a_one_shot_run_failed_only_by_a_busy_icloud_exits_6() {
        let code = |report: &CycleReport| {
            one_shot_end(report)
                .err()
                .map_or(0, |error| crate::classify_exit_error(&error).exit_code())
        };
        let mut report = CycleReport {
            rate_limited: 7,
            ..CycleReport::default()
        };
        report.zones.push(ZoneReport {
            zone: "PrimarySync".into(),
            ..ZoneReport::default()
        });
        report.zones[0].drain.busy = 2;
        report.completeness.failed = 2;
        assert_eq!(code(&report), 6);
        let message = one_shot_end(&report).unwrap_err().to_string();
        assert!(message.contains("refused kei 7 times"), "{message}");

        report.completeness.failed = 3;
        assert_eq!(code(&report), 5, "a copy that failed for another reason");
        report.completeness.failed = 2;

        report.zones[0].error = Some("iCloud is busy (HTTP 503)".into());
        report.zones[0].busy = true;
        assert_eq!(code(&report), 6, "a library iCloud was too busy to list");
        report.zones[0].busy = false;
        assert_eq!(code(&report), 5, "a library unread for another reason");
        report.zones[0].busy = true;

        report.zones[0].metadata.failed = 1;
        assert_eq!(code(&report), 5, "a failed metadata write");
        report.zones[0].metadata.failed = 0;
        report.stopped = Some("the download folder looks unmounted".into());
        assert_ne!(code(&report), 6, "a stopped cycle");
    }

    /// A library that fails first because iCloud is busy and then for
    /// another reason exits 5 and names the other reason, whichever came
    /// first: running kei again later may not fix it.
    #[test]
    fn another_error_in_a_library_outranks_a_busy_icloud() {
        let busy = ("iCloud is busy (HTTP 503)", true);
        let other = ("could not write the state", false);
        for (errors, expected_code, expected_text) in [
            ([busy, other], 5, other.0),
            ([other, busy], 5, other.0),
            ([busy, busy], 6, busy.0),
        ] {
            let mut zone = ZoneReport {
                zone: "PrimarySync".into(),
                ..ZoneReport::default()
            };
            for (error, is_busy) in errors {
                zone.record_error(error.into(), is_busy);
            }
            let report = CycleReport {
                zones: vec![zone],
                ..CycleReport::default()
            };
            let error = one_shot_end(&report).unwrap_err();
            assert_eq!(
                crate::classify_exit_error(&error).exit_code(),
                expected_code,
                "{errors:?}"
            );
            assert!(error.to_string().contains(expected_text), "{error}");
        }
    }
}
