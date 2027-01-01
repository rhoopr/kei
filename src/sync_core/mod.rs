//! The v0.30 sync engine: observe, plan, download, report.
//!
//! A zone's position advances with the records it covers and never waits for
//! downloads. Owed copies are rows in `files` that later cycles retry. See
//! `docs/dev/sync-core.md`.

pub(crate) mod access;
pub(crate) mod adjacent;
pub(crate) mod content_match;
pub(crate) mod drain;
mod fold_wait;
mod indexing;
pub(crate) mod legacy;
pub(crate) mod metadata;
pub(crate) mod plan;
mod plan_fingerprint;
mod progress;
pub(crate) mod runner;
pub(crate) mod state;
mod support;
pub(crate) mod upgrade;

pub(crate) use support::support_summary;

use std::path::{Path, PathBuf};

use reqwest::Client;
use rusqlite::OptionalExtension;
use tokio_util::sync::CancellationToken;

use crate::account::AccountOwner;
use crate::download::file::FolderPublication;
use crate::download::filter::PathDerivationConfig;
use crate::icloud::photos::PhotoLibrary;
use crate::icloud::photos::feed::FeedError;
use crate::personality::{Mode, narration};
use crate::retry::RetryConfig;
use crate::selection::{AlbumSelector, SmartFolderSelector};

pub(crate) use state::State;

const PLAN_CONFIG_KEY: &str = "plan_config";
/// Kv key holding the [`LIBRARY_VIEW_RULES`] every merged duplicate and
/// burst frame was last marked for planning under.
const LIBRARY_VIEW_KEY: &str = "library_view_rule";
/// Bumped when the rule for leaving out merged duplicates and burst frames
/// changes, so the next cycle plans every such record again. 1: the library
/// view decides (#1155). 2: and another saved record holds the photo. 3:
/// without a view read in full, a record that may be left out waits instead
/// of being saved (#1372), so records saved that way are decided again. The
/// selected zones are stored with it: a merged copy can stand for a photo
/// in another zone only while that zone is selected.
const LIBRARY_VIEW_RULES: &str = "3";
/// Kv key set once photos deleted in iCloud were marked for planning, so
/// they keep the copies the previous release carried over (#1166).
const DELETED_COPIES_KEY: &str = "deleted_copies_rule";
/// Kv key set once photos without a copy were marked for planning, because
/// earlier builds took a photo without a version to download for one the
/// settings leave out (#1491).
const NO_VERSION_KEY: &str = "no_version_rule";
/// Kv key set once libraries with albums in folders were listed again,
/// because earlier builds kept the old folder of an album or folder moved to
/// the top level (#1489).
const ALBUM_FOLDERS_KEY: &str = "album_folders_rule";
/// Kv key holding the download folder the saved copies were checked against.
const DIRECTORY_KEY: &str = "download_directory";
/// Kv key holding the filesystem id (`st_dev`) the download folder was on
/// at the end of the last cycle that was not stopped. Unix only.
const DEVICE_KEY: &str = "download_device";

/// The download folder the last sync used, which saved paths are relative to.
pub(crate) async fn recorded_directory(state: &State) -> anyhow::Result<Option<PathBuf>> {
    Ok(state
        .get_kv(DIRECTORY_KEY)
        .await?
        .filter(|directory| !directory.is_empty())
        .map(PathBuf::from))
}

/// Settings the sync core reads.
#[derive(Debug, Clone)]
pub(crate) struct CoreConfig {
    pub(crate) directory: PathBuf,
    /// Base path rules. Its `folder_structure` is the unfiled template.
    pub(crate) paths: PathDerivationConfig,
    pub(crate) albums: AlbumSelector,
    pub(crate) smart_folders: SmartFolderSelector,
    pub(crate) unfiled: bool,
    pub(crate) temp_suffix: String,
    pub(crate) concurrency: usize,
    pub(crate) retry: RetryConfig,
    pub(crate) transfer: Transfer,
    /// One shared byte budget for every download, when a limit is set.
    pub(crate) bandwidth: Option<crate::download::BandwidthLimiter>,
    /// Metadata to write after downloads; `None` when none is enabled.
    pub(crate) metadata: Option<crate::download::metadata_pass::Settings>,
    /// Plan every saved copy's metadata again this cycle.
    pub(crate) refresh_metadata: bool,
    /// Stop starting downloads while the download folder's disk has less
    /// than this free.
    pub(crate) min_free_bytes: u64,
    /// Whether long steps also report progress as friendly terminal lines.
    pub(crate) personality: Mode,
}

/// Which owed copies a cycle works on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Transfer {
    /// Download owed copies and adopt matching local files.
    #[default]
    All,
    /// Only adopt local files already at planned paths; download nothing.
    AdoptOnly,
    /// Observe and plan only.
    None,
}

/// What one cycle did, per zone and overall.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct CycleReport {
    pub(crate) zones: Vec<ZoneReport>,
    pub(crate) completeness: state::Completeness,
    /// Photos in a Shared Library that is not selected, counted from the
    /// personal library's stand-ins for them. They are not saved; selecting
    /// that library saves them.
    pub(crate) unselected_shared: u64,
    /// Personal-library stand-ins whose link kei could not read, so which
    /// library holds their photo is unknown. They are not counted above.
    pub(crate) unlinked_stand_ins: u64,
    /// Copies carried over from the previous state that nothing took over,
    /// recorded under a library that is not selected, whose photo the
    /// selected libraries do not hold and whose file is still on disk.
    /// Counted once every selected library has been listed. They stop
    /// syncing; the upgrade's cleanup lists them as leftovers.
    pub(crate) unselected_imported: u64,
    /// Folders that more than one live album shares. An earlier beta fixed
    /// same-named albums to one folder; kei reports it and moves nothing.
    pub(crate) shared_album_folders: u64,
    /// Records iCloud sent that kei skipped as malformed and has not read
    /// since, in any cycle.
    pub(crate) skipped_records: u64,
    /// iCloud refused the session. Sign in again and repeat the cycle;
    /// everything already observed stays recorded.
    pub(crate) session_expired: bool,
    /// A shutdown request stopped the cycle before it finished.
    pub(crate) interrupted: bool,
    /// Why the cycle stopped before reading any library, if it did. kei
    /// could not run the cycle: it counts against health and fails a
    /// one-time sync, whatever state the backup is in.
    pub(crate) stopped: Option<String>,
    /// kei's data folder, when a step stopped early because it is full.
    pub(crate) data_folder_full: Option<PathBuf>,
    /// Times iCloud refused kei as busy during the cycle. kei waited and
    /// retried each; most later succeeded.
    pub(crate) rate_limited: u64,
}

/// Whether the backup is complete after a cycle, and what is left if not.
/// `runs.outcome`, `report.json`, notifications and the cycle log all read
/// it from [`CycleReport::backup`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Backup {
    pub(crate) reasons: Vec<BackupReason>,
}

/// One reason a backup is incomplete, with how many copies or libraries it
/// covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct BackupReason {
    pub(crate) reason: &'static str,
    pub(crate) count: u64,
}

impl Backup {
    pub(crate) fn is_complete(&self) -> bool {
        self.reasons.is_empty()
    }

    /// `complete` or `incomplete`, as reports and notifications write it.
    pub(crate) fn as_str(&self) -> &'static str {
        if self.is_complete() {
            "complete"
        } else {
            "incomplete"
        }
    }

    /// `owed=3,failed=1`: the reasons in one line for notification scripts.
    pub(crate) fn reasons_line(&self) -> String {
        self.reasons
            .iter()
            .map(|reason| format!("{}={}", reason.reason, reason.count))
            .collect::<Vec<_>>()
            .join(",")
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct ZoneReport {
    pub(crate) zone: String,
    pub(crate) pages: u64,
    /// The zone's feed reached the current end of its changes.
    pub(crate) caught_up: bool,
    /// iCloud rejected the saved position, so this cycle started a full listing.
    pub(crate) position_reset: bool,
    /// The zone had no saved position, so this cycle listed it from the start.
    pub(crate) full_listing: bool,
    /// Malformed records left out of the catalog.
    pub(crate) skipped_records: u64,
    /// Records read from the zone's feed this cycle, malformed ones included.
    pub(crate) records: u64,
    /// The zone waits on iCloud's index: iCloud has not finished indexing
    /// it, a listing taken while it may have been has not been repeated yet,
    /// or merged duplicates and burst frames wait for the library view.
    /// Queried smart folders wait while iCloud is indexing.
    pub(crate) indexing: bool,
    pub(crate) plan: plan::PlanStats,
    pub(crate) drain: drain::DrainStats,
    pub(crate) metadata: metadata::MetadataStats,
    /// Why the metadata pass stopped early, if it did.
    pub(crate) metadata_error: Option<String>,
    /// Why observation stopped early, if it did.
    pub(crate) error: Option<String>,
    /// `error` is iCloud refusing kei as busy (HTTP 429 or 503, or a
    /// CloudKit answer to try again later) after kei's retries.
    pub(crate) busy: bool,
}

impl ZoneReport {
    /// The zone's feed was read to its current end without an error.
    pub(crate) fn listed_to_end(&self) -> bool {
        self.caught_up && self.error.is_none()
    }

    /// Record why a step stopped early. The first error is kept, except
    /// that any other error replaces a busy iCloud: running kei again later
    /// may not fix it, so it must decide the message and the exit status.
    fn record_error(&mut self, error: String, busy: bool) {
        if self.error.is_none() || (self.busy && !busy) {
            self.error = Some(error);
            self.busy = busy;
        }
    }
}

/// `error` from a step of a cycle, as its log line and report show it.
/// Records a full data folder in `full`
/// ([`CycleReport::data_folder_full`]), which then ends a one-time sync.
async fn describe(state: &State, error: anyhow::Error, full: &mut Option<PathBuf>) -> String {
    match crate::disk_space::full::check(error, state.folder()).await {
        Ok(found) => {
            let text = found.to_string();
            *full = Some(found.folder);
            text
        }
        Err(error) => format!("{error:#}"),
    }
}

impl CycleReport {
    /// Why this cycle counts against service health, if it does.
    ///
    /// Health tracks whether kei can still read iCloud and save photos. A
    /// copy that keeps failing the same way is reported in the run report
    /// and metrics, but does not count again every cycle. New failures with
    /// nothing saved alongside them do, since nothing is getting through.
    /// A metadata pass that stopped early counts; a failed metadata write
    /// does not, or one bad file would keep health failing.
    pub(crate) fn health_problem(&self) -> Option<String> {
        if let Some(error) = self
            .stopped
            .clone()
            .or_else(|| self.zones.iter().find_map(|zone| zone.error.clone()))
        {
            return Some(error);
        }
        if let Some(zone) = self.zones.iter().find(|zone| zone.metadata_error.is_some()) {
            return Some(format!(
                "Metadata writes for {} stopped early: {}",
                zone.zone,
                zone.metadata_error.as_deref().unwrap_or_default()
            ));
        }
        let newly_failed: u64 = self.zones.iter().map(|zone| zone.drain.newly_failed).sum();
        let saved: u64 = self
            .zones
            .iter()
            .map(|zone| zone.drain.downloaded + zone.drain.adopted)
            .sum();
        (newly_failed > 0 && saved == 0)
            .then(|| format!("{newly_failed} downloads failed and none succeeded"))
    }

    /// The backup is complete when the cycle ran to the end, every zone
    /// finished its listing without an error and is not waiting on iCloud's
    /// index, no photo still in iCloud waits to be planned, such as one whose
    /// master record or album iCloud has not sent, no record iCloud sent was skipped as malformed
    /// since, and no wanted copy is owed, failed or kept from an iCloud
    /// update (a newer version, or an edit that would take over its plain
    /// filename with `edited_as_primary`) until the user acts. A copy whose metadata rewrite was held
    /// does not count: metadata never affects completeness. A held copy is
    /// not a failure either, so the exit status ignores it.
    pub(crate) fn backup(&self) -> Backup {
        let count = |test: fn(&ZoneReport) -> bool| {
            u64::try_from(self.zones.iter().filter(|zone| test(zone)).count()).unwrap_or(u64::MAX)
        };
        let reasons = [
            ("interrupted", u64::from(self.interrupted)),
            ("listing_unfinished", count(|zone| !zone.listed_to_end())),
            ("indexing", count(|zone| zone.indexing)),
            (
                "waiting",
                self.zones
                    .iter()
                    .map(|zone| zone.plan.waits.not_for_album())
                    .sum(),
            ),
            (
                "waiting_for_album",
                self.zones
                    .iter()
                    .map(|zone| zone.plan.waits.for_album())
                    .sum(),
            ),
            ("skipped_records", self.skipped_records),
            ("owed", self.completeness.pending),
            ("failed", self.completeness.failed),
            ("needs_you", self.completeness.needs_you),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(reason, count)| BackupReason { reason, count })
        .collect();
        Backup { reasons }
    }

    /// See [`Self::backup`].
    pub(crate) fn complete(&self) -> bool {
        self.backup().is_complete()
    }

    /// Failed metadata writes, a stopped pass counting as one. Refused and
    /// deferred writes are not failures.
    pub(crate) fn metadata_failed(&self) -> u64 {
        self.zones.iter().map(|zone| zone.metadata.failed).sum()
    }

    /// Something failed, and all of it was iCloud refusing kei as busy:
    /// every library that could not be read, and every failed copy, which
    /// failed this cycle. A copy still failed from an earlier cycle, or a
    /// failed metadata write, may have another cause, so it does not count.
    pub(crate) fn failed_only_because_icloud_was_busy(&self) -> bool {
        let busy_copies: u64 = self.zones.iter().map(|zone| zone.drain.busy).sum();
        let unread = self.zones.iter().filter(|zone| zone.error.is_some());
        let failed = unread.clone().count() > 0 || self.completeness.failed > 0;
        failed
            && self.stopped.is_none()
            && self.metadata_failed() == 0
            && unread.clone().all(|zone| zone.busy)
            && self.completeness.failed == busy_copies
    }
}

/// Run one sync cycle over `libraries`.
///
/// A cycle that fails because the data folder is full fails with
/// [`DataFolderFull`](crate::disk_space::full::DataFolderFull). That is checked
/// here, while the state is still open: closing it removes SQLite's log,
/// which can free enough space that the folder no longer looks full.
pub(crate) async fn run_cycle(
    state: &State,
    libraries: &[PhotoLibrary],
    config: &CoreConfig,
    client: &Client,
    cancel: &CancellationToken,
) -> anyhow::Result<CycleReport> {
    let refusals = crate::busy::refusals();
    match cycle(state, libraries, config, client, cancel).await {
        Err(error) => Err(crate::disk_space::full::explain(error, state.folder()).await),
        Ok(mut report) => {
            report.rate_limited = crate::busy::refusals().saturating_sub(refusals);
            Ok(report)
        }
    }
}

async fn cycle(
    state: &State,
    libraries: &[PhotoLibrary],
    config: &CoreConfig,
    client: &Client,
    cancel: &CancellationToken,
) -> anyhow::Result<CycleReport> {
    let run = state.start_run(now()).await?;
    // CONTRACT: DOWNLOAD_FOLDER_MUST_HOLD_SAVED_COPIES
    // Before anything reads or writes the download folder: planning would
    // owe missing copies again, and downloads would fill the empty mount
    // point. The cycle fails as a whole, not as a library that could not
    // be read: health, the report and a one-time sync's exit status treat
    // it as a cycle kei could not run. No library is listed, so none is
    // caught up. The next cycle checks again.
    // A changed folder setting is checked first, so a mistyped folder is
    // neither probed nor created.
    let change = match directory_change(state, &config.directory, cancel).await? {
        FolderChange::Stop(problem) => return stop_cycle(state, run, libraries, problem).await,
        FolderChange::Interrupted => return interrupted_cycle(state, run, libraries).await,
        change => change,
    };
    let problem = match unmounted_folder(state, &config.directory).await? {
        // CONTRACT: DOWNLOAD_FOLDER_MUST_PUBLISH_WITHOUT_REPLACING
        // Every download would fail on a folder kei cannot publish into
        // without risking an overwrite, so the cycle stops the same way.
        // The test runs on the first cycle, after one that did not pass,
        // and when the folder's filesystem changed.
        None if config.transfer == Transfer::All => {
            match crate::download::file::folder_publication(&config.directory).await {
                Some(FolderPublication::Unsupported(problem)) => Some(problem),
                _ => None,
            }
        }
        problem => problem,
    };
    if let Some(problem) = problem {
        return stop_cycle(state, run, libraries, problem).await;
    }
    follow_directory_change(state, &config.directory, change).await?;
    // The check passed, so a missing folder belongs to a new backup, or to
    // one whose copies are all owed again: create it, as startup does when
    // it could not read the state.
    if config.transfer == Transfer::All
        && !tokio::fs::try_exists(&config.directory)
            .await
            .unwrap_or(false)
    {
        crate::fs_util::create_dir_all_durable_async(&config.directory).await?;
    }
    // Downloads create folders only while the download folder stays on
    // this filesystem.
    let device = crate::fs_util::device_id(&config.directory);
    let fingerprint = config.plan_fingerprint();
    if state.get_kv(PLAN_CONFIG_KEY).await?.as_deref() != Some(fingerprint.as_str()) {
        state.mark_all_dirty().await?;
        state.set_kv(PLAN_CONFIG_KEY, &fingerprint).await?;
    }
    let mut selected: Vec<&str> = libraries.iter().map(PhotoLibrary::zone_name).collect();
    selected.sort_unstable();
    let library_view_rule = format!("{LIBRARY_VIEW_RULES}:{}", selected.join(","));
    if state.get_kv(LIBRARY_VIEW_KEY).await?.as_deref() != Some(library_view_rule.as_str()) {
        let marked = state.mark_foldable_dirty().await?;
        if marked > 0 {
            tracing::info!(
                photos = marked,
                "Checking merged duplicates and burst frames against the Photos library view"
            );
        }
        state.set_kv(LIBRARY_VIEW_KEY, &library_view_rule).await?;
    }
    if state.get_kv(DELETED_COPIES_KEY).await?.is_none() {
        // Only carried-over copies can be kept; without any there is
        // nothing to plan again.
        if state.has_imported().await? {
            state.mark_gone_dirty().await?;
        }
        state.set_kv(DELETED_COPIES_KEY, "1").await?;
    }
    if state.get_kv(NO_VERSION_KEY).await?.is_none() {
        state.mark_without_copies_dirty().await?;
        state.set_kv(NO_VERSION_KEY, "1").await?;
    }
    if state.get_kv(ALBUM_FOLDERS_KEY).await?.is_none() {
        if state.relist_zones_with_folders().await? > 0 {
            tracing::info!(
                "Listing your library again from the start, once, to check which folder each album is in. Saved photos are not downloaded again"
            );
        }
        state.set_kv(ALBUM_FOLDERS_KEY, "1").await?;
    }

    // Observe every zone before planning any: a photo in one zone can be
    // placed by albums in another.
    let mut report = CycleReport::default();
    let mut indexed = Vec::with_capacity(libraries.len());
    for library in libraries {
        if cancel.is_cancelled() {
            break;
        }
        let zone = library.zone_name().to_owned();
        let mut zone_report = ZoneReport {
            zone: zone.clone(),
            ..ZoneReport::default()
        };
        let indexing = indexing::Indexing::check(library).await;
        indexed.push(matches!(
            indexing,
            indexing::Indexing::Finished | indexing::Indexing::Unavailable(_)
        ));
        indexing::before_observe(state, &zone, indexing).await?;
        if let Err(error) =
            observe(state, library, config.personality, cancel, &mut zone_report).await
        {
            report.session_expired |= crate::icloud::photos::session::is_session_error(&error);
            let busy = crate::icloud::photos::session::is_busy_error(&error);
            let error = describe(state, error, &mut report.data_folder_full).await;
            tracing::warn!(zone = %zone, %error, "Could not finish reading iCloud changes; owed downloads continue");
            zone_report.record_error(error, busy);
        }
        zone_report.indexing = indexing::after_observe(
            state,
            &zone,
            indexing,
            zone_report.listed_to_end(),
            zone_report.records > 0,
        )
        .await?;
        // These folders come from iCloud's search index, which may be
        // partial while indexing runs. Their stored members stay.
        let queried = if matches!(
            indexing,
            indexing::Indexing::Finished | indexing::Indexing::Unavailable(_)
        ) {
            plan::queried_smart_folders(&config.smart_folders)
        } else {
            Vec::new()
        };
        for folder in queried {
            if cancel.is_cancelled() {
                break;
            }
            let mut progress = progress::Progress::start();
            let mut on_page = |listed: usize| {
                if progress.due() {
                    tracing::info!(zone = %zone, folder = %folder, listed, "Reading a smart folder");
                }
            };
            match library.smart_folder_members(&folder, &mut on_page).await {
                Ok(members) => {
                    state.replace_smart_members(&zone, &folder, members).await?;
                    state.set_kv(&smart_read_key(&zone, &folder), "1").await?;
                }
                Err(error) => {
                    report.session_expired |=
                        crate::icloud::photos::session::is_session_error(&error);
                    tracing::warn!(zone = %zone, folder = %folder, error = %format!("{error:#}"), "Could not read a smart folder; its copies wait");
                    let busy = crate::icloud::photos::session::is_busy_error(&error);
                    zone_report.record_error(format!("{error:#}"), busy);
                }
            }
        }
        report.zones.push(zone_report);
    }

    let mut all_listed = true;
    for library in libraries {
        all_listed &= state.listed(library.zone_name()).await?;
    }
    // Until every selected zone is listed, a carried-over copy may belong to
    // a photo not observed yet.
    // Photos whose carried-over copy kei could not check, once planning may
    // start.
    let mut unreadable = None;
    if all_listed && !cancel.is_cancelled() {
        // Every album is known now, so a named album that matches none is a
        // mistake in the selection, not one still to arrive. One that was
        // deleted in iCloud must not hold up the other albums.
        let plan::UnmatchedNames { missing, deleted } =
            plan::unmatched_named_albums(state, &config.albums).await?;
        if !missing.is_empty() {
            let pending = state.completeness().await?.pending;
            state
                .finish_run(run, now(), "failed", 0, 0, pending)
                .await?;
            let names = missing
                .iter()
                .map(|name| format!("\"{name}\""))
                .collect::<Vec<_>>()
                .join(", ");
            anyhow::bail!(
                "{} {names} not found in the selected libraries. Check [filters].albums: a name \
                 matches an album's own name, or its full path such as \"Travel/Paris\". \
                 Nothing was downloaded.",
                if missing.len() == 1 {
                    "Album"
                } else {
                    "Albums"
                }
            );
        }
        for name in deleted {
            tracing::warn!(
                "Album \"{name}\" was deleted in iCloud. kei keeps the copies it saved and syncs \
                 everything else. To stop this warning, remove the name from [filters].albums."
            );
        }
        unreadable =
            upgrade::settle_sizes(state, &config.directory, config.concurrency, cancel).await?;
    }
    // Planned without their files, the copies an upgrade carried over would
    // be owed again under other names.
    if unreadable.is_some()
        && config.transfer != Transfer::None
        && folder_gone(&config.directory, device)
    {
        report.stopped = Some(went_away(&config.directory));
        unreadable = None;
    }
    if let Some(unreadable) = &unreadable {
        // Every zone's ordinary photos first: a merged duplicate or burst
        // frame is left out only while another saved record, possibly in
        // another library, holds its photo.
        let mut ready = vec![false; libraries.len()];
        // See `unfinished` in [`plan::plan_zone`].
        let unfinished: std::collections::HashSet<String> = report
            .zones
            .iter()
            .filter(|zone| !zone.caught_up || zone.indexing)
            .map(|zone| zone.zone.clone())
            .collect();
        for ((library, zone_report), ready) in libraries
            .iter()
            .zip(report.zones.iter_mut())
            .zip(ready.iter_mut())
        {
            let zone = library.zone_name();
            if !smart_folders_read(state, zone, config).await? {
                // Placing a photo before its queried folder is known would
                // file it as unfiled, and that copy would stay.
                tracing::warn!(
                    zone,
                    "New photos wait until iCloud's smart folders such as Screenshots can be read"
                );
                continue;
            }
            zone_report.plan = plan::plan_zone(
                state,
                zone,
                config,
                plan::Pass::Ordinary,
                unreadable,
                &unfinished,
            )
            .await?;
            *ready = true;
        }
        let planned: std::collections::HashSet<String> = libraries
            .iter()
            .zip(&ready)
            .filter(|(_, ready)| **ready)
            .map(|(library, _)| library.zone_name().to_owned())
            .collect();
        for (((library, zone_report), indexed), ready) in libraries
            .iter()
            .zip(report.zones.iter_mut())
            .zip(indexed.iter().copied())
            .zip(ready)
        {
            if !ready {
                continue;
            }
            let zone = library.zone_name();
            let view = match library_view(state, library, indexed).await? {
                Ok(view) => view,
                Err(error) => {
                    // Planning waits for a new session rather than save
                    // copies the library view would have left out.
                    report.session_expired = true;
                    tracing::warn!(zone, error = %format!("{error:#}"), "iCloud refused the session while kei was reading the library; kei signs in again and repeats the sync");
                    continue;
                }
            };
            let pass = plan::Pass::Foldable {
                view: view.as_ref(),
                planned: &planned,
            };
            let stats = plan::plan_zone(state, zone, config, pass, unreadable, &unfinished).await?;
            zone_report.indexing |= stats.deferred > 0;
            zone_report.plan.add(stats);
        }
        for zone in &report.zones {
            zone.plan
                .waits
                .warn(&zone.zone, !unfinished.contains(&zone.zone));
        }
    }

    for (library, zone_report) in libraries.iter().zip(report.zones.iter_mut()) {
        if cancel.is_cancelled() || config.transfer == Transfer::None || report.stopped.is_some() {
            break;
        }
        // The drain fills in its counts even when it stops with an error.
        let drained = drain::drain_zone(
            state,
            library,
            config,
            client,
            cancel,
            device,
            &mut zone_report.drain,
        )
        .await;
        if let Err(error) = drained {
            report.session_expired |= crate::icloud::photos::session::is_session_error(&error);
            let busy = crate::icloud::photos::session::is_busy_error(&error);
            let error = describe(state, error, &mut report.data_folder_full).await;
            tracing::warn!(zone = %zone_report.zone, %error, "Downloads stopped early; owed copies are retried next cycle");
            zone_report.record_error(error, busy);
        }
        if folder_gone(&config.directory, device) {
            break;
        }
    }
    // The download folder went away while downloads ran, as an unmounted
    // drive does: stop the cycle as the check before it would have. Copies
    // not saved yet stay owed, and nothing is written there.
    if report.stopped.is_none()
        && config.transfer != Transfer::None
        && folder_gone(&config.directory, device)
    {
        report.stopped = Some(went_away(&config.directory));
    }

    // Metadata comes after every download and never touches a position.
    if let Some(settings) = &config.metadata
        && config.transfer == Transfer::All
        && !cancel.is_cancelled()
        && report.stopped.is_none()
    {
        let key = metadata::prepare(state, settings, config.refresh_metadata).await?;
        for (library, zone_report) in libraries.iter().zip(report.zones.iter_mut()) {
            if cancel.is_cancelled() {
                break;
            }
            let result = metadata::run_zone(
                state,
                library.zone_name(),
                config,
                (settings, &key),
                cancel,
                &mut zone_report.metadata,
            )
            .await;
            if let Err(error) = result {
                let error = describe(state, error, &mut report.data_folder_full).await;
                tracing::warn!(zone = %zone_report.zone, %error, "Metadata writes stopped early; they are retried next cycle");
                zone_report.metadata.failed += 1;
                zone_report.metadata_error = Some(error);
            }
        }
    }

    report.completeness = state.completeness().await?;
    report.shared_album_folders = u64::try_from(
        plan::shared_album_folders(state, Some(&config.directory))
            .await?
            .len(),
    )?;
    let selected: Vec<String> = libraries
        .iter()
        .map(|library| library.zone_name().to_owned())
        .collect();
    // A library no longer selected is not part of this backup.
    report.skipped_records = state.skipped_records(&selected).await?;
    if unreadable.is_some() {
        for (path, size) in state.untaken_outside(selected.clone()).await? {
            // Only a file still there, as the upgrade recorded it, is worth
            // reporting; the cleanup lists the same files as leftovers.
            if matches!(
                tokio::fs::symlink_metadata(config.directory.join(&path)).await,
                Ok(meta) if meta.is_file() && meta.len() == size
            ) {
                report.unselected_imported += 1;
            }
        }
    }
    (report.unselected_shared, report.unlinked_stand_ins) =
        state.uncovered_stand_ins(selected).await?;
    let downloaded = report.zones.iter().map(|zone| zone.drain.downloaded).sum();
    let failed = report.completeness.failed;
    report.interrupted = cancel.is_cancelled();
    let outcome = if report.interrupted {
        "interrupted"
    } else if report.stopped.is_some() {
        "failed"
    } else if report.complete() {
        "complete"
    } else {
        "incomplete"
    };
    state
        .finish_run(
            run,
            now(),
            outcome,
            downloaded,
            failed,
            report.completeness.pending,
        )
        .await?;
    // The filesystem the next cycle compares the folder with.
    if report.stopped.is_none()
        && config.transfer != Transfer::None
        && let Some(device) = crate::fs_util::device_id(&config.directory)
    {
        state.set_kv(DEVICE_KEY, &device.to_string()).await?;
    }
    Ok(report)
}

/// Finish `run` as failed and report the cycle as stopped for `problem`,
/// before any library is listed.
async fn stop_cycle(
    state: &State,
    run: i64,
    libraries: &[PhotoLibrary],
    problem: String,
) -> anyhow::Result<CycleReport> {
    tracing::warn!("{problem}");
    let completeness = state.completeness().await?;
    state
        .finish_run(
            run,
            now(),
            "failed",
            0,
            completeness.failed,
            completeness.pending,
        )
        .await?;
    Ok(CycleReport {
        zones: libraries
            .iter()
            .map(|library| ZoneReport {
                zone: library.zone_name().to_owned(),
                ..ZoneReport::default()
            })
            .collect(),
        completeness,
        stopped: Some(problem),
        ..CycleReport::default()
    })
}

/// Finish `run` as interrupted by shutdown before any library is listed.
async fn interrupted_cycle(
    state: &State,
    run: i64,
    libraries: &[PhotoLibrary],
) -> anyhow::Result<CycleReport> {
    let completeness = state.completeness().await?;
    state
        .finish_run(
            run,
            now(),
            "interrupted",
            0,
            completeness.failed,
            completeness.pending,
        )
        .await?;
    Ok(CycleReport {
        zones: libraries
            .iter()
            .map(|library| ZoneReport {
                zone: library.zone_name().to_owned(),
                ..ZoneReport::default()
            })
            .collect(),
        completeness,
        interrupted: true,
        ..CycleReport::default()
    })
}

/// Saved, wanted copies whose file is missing from `directory`, as relative
/// paths. Copies kept as they were for a hold count as saved.
pub(crate) async fn missing_saved_copies(
    state: &State,
    directory: &std::path::Path,
) -> anyhow::Result<Vec<String>> {
    let mut missing = Vec::new();
    for file in state.copies_to_look_for().await? {
        match tokio::fs::symlink_metadata(directory.join(&file.path)).await {
            Err(error) if is_missing(&error) => missing.push(file.path),
            Err(error) => anyhow::bail!("Could not check {}: {error}", file.path),
            Ok(_) => {}
        }
    }
    Ok(missing)
}

/// Copies carried over by an upgrade or `kei reset state` whose file is
/// missing from `directory`, as relative paths. They are never taken over.
pub(crate) async fn missing_carried_over_copies(
    state: &State,
    directory: &std::path::Path,
) -> anyhow::Result<Vec<String>> {
    let mut missing = Vec::new();
    for copy in state.list_imported().await? {
        match tokio::fs::symlink_metadata(directory.join(&copy.path)).await {
            Err(error) if is_missing(&error) => missing.push(copy.path),
            Err(error) => anyhow::bail!("Could not check {}: {error}", copy.path),
            Ok(_) => {}
        }
    }
    Ok(missing)
}

/// A copy whose path cannot be reached, including through a file where a
/// folder should be, is missing.
fn is_missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Saved copies looked for when the download folder is on another
/// filesystem than in the last cycle.
const FOLDER_SAMPLE: u64 = 8;

/// Why the download folder looks unmounted or emptied, if it does. It
/// applies while the state records saved copies in the configured folder,
/// and is skipped when the folder setting changed, which
/// [`directory_change`] checks. The folder looks unmounted when it
/// is missing, cannot be read, or has no entries at all, as an unmounted
/// mount point or an empty bind mount has; or when it is on another
/// filesystem than the last cycle saw and holds none of a sample of the
/// saved copies, as a mount point that kei or another program wrote into
/// after an unmount is. A folder that still has anything in it on the same
/// filesystem, such as the year folders an importer that moves photos out
/// leaves behind, is not stopped.
pub(crate) async fn unmounted_folder(
    state: &State,
    directory: &Path,
) -> anyhow::Result<Option<String>> {
    recorded_folder_problem(state, directory, NOTHING_DOWNLOADED).await
}

/// What a cycle or startup stopped for the download folder did not do.
const NOTHING_DOWNLOADED: &str = "Nothing was downloaded.";

/// [`unmounted_folder`] for the upgrade cleanup, which records the
/// carried-over files it finds in `directory` as leftovers and forgets the
/// rest. A folder that went away after the cycle ended would lose them all.
pub(crate) async fn unmounted_folder_before_cleanup(
    state: &State,
    directory: &Path,
) -> anyhow::Result<Option<String>> {
    recorded_folder_problem(
        state,
        directory,
        "kei keeps the previous state file and the list of leftover files, and finishes the \
         upgrade after a sync that finds the folder.",
    )
    .await
}

/// [`sampled_folder_problem`] for `directory` when it is the recorded
/// download folder, compared with the filesystem the last cycle saw.
async fn recorded_folder_problem(
    state: &State,
    directory: &Path,
    outcome: &'static str,
) -> anyhow::Result<Option<String>> {
    let recorded = state.get_kv(DIRECTORY_KEY).await?;
    if !same_directory(recorded.as_deref(), directory) {
        return Ok(None);
    }
    let device = parse_device(state.get_kv(DEVICE_KEY).await?.as_deref());
    sampled_folder_problem(state, directory, device, outcome).await
}

/// [`unmounted_folder`] for `kei reset state`, which keeps only the saved
/// copies whose file it finds in `directory`. Run on the folder the reset
/// reads, whether or not the setting changed, so a reset never takes an
/// unmounted folder's copies for deleted ones. `of_deleted` counts the copies
/// of photos deleted in iCloud, which can be the only ones left (#1479). No
/// sync expects their files and `kei reconcile` does not forget them, so
/// they only stop a reset that finds the folder missing, empty or
/// unreadable, and the message has its own way past that.
pub(crate) async fn unmounted_folder_before_reset(
    state: &State,
    directory: &Path,
    of_deleted: u64,
) -> anyhow::Result<Option<String>> {
    const UNCHANGED: &str = "The state database was not changed.";
    let recorded = state.get_kv(DIRECTORY_KEY).await?;
    // The filesystem the last cycle saw says nothing about another folder.
    let device = if same_directory(recorded.as_deref(), directory) {
        parse_device(state.get_kv(DEVICE_KEY).await?.as_deref())
    } else {
        None
    };
    if let Some(problem) = sampled_folder_problem(state, directory, device, UNCHANGED).await? {
        return Ok(Some(problem));
    }
    let directory = directory.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || {
        let emptied = "If you deleted the files on purpose, put any other file in the folder \
                       and run the reset again.";
        folder_problem(&directory, of_deleted, None, &[], emptied, UNCHANGED)
    })
    .await?)
}

/// [`folder_problem`] for the copies `state` records, with a sample of
/// their paths.
async fn sampled_folder_problem(
    state: &State,
    directory: &Path,
    device: Option<u64>,
    outcome: &'static str,
) -> anyhow::Result<Option<String>> {
    let (saved, sample) = state.saved_copy_sample(FOLDER_SAMPLE).await?;
    let directory = directory.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || {
        folder_problem(&directory, saved, device, &sample, RECONCILE, outcome)
    })
    .await?)
}

/// What startup found before signing in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderAtStart {
    /// No state of the account's own records copies in the folder, or the
    /// folder holds them: create and probe it as for a new backup.
    Ready,
    /// [`unmounted_folder`] reports this problem, or the folder setting
    /// changed to a folder that is missing, empty or unreadable while
    /// copies are saved in the recorded one. A changed folder with entries
    /// is left to [`directory_change`], which looks for every copy.
    Stop(String),
    /// The state exists but could not be read. The folder is left alone;
    /// each cycle checks it once the state is open.
    Unknown,
}

/// [`unmounted_folder`], read before sync signs in and opens the state, so
/// startup neither creates nor writes to such a folder. Reads only.
pub(crate) async fn unmounted_folder_before_start(
    location: access::Location,
    owner: AccountOwner,
    directory: PathBuf,
) -> FolderAtStart {
    let data_folder = location.current.parent().map(Path::to_path_buf);
    let read = move || -> anyhow::Result<FolderAtStart> {
        let Some(conn) = access::open_read_only(&location, &owner)? else {
            // Only a previous release's state, if any: its upgrade checks
            // the files itself.
            return Ok(FolderAtStart::Ready);
        };
        let kv = |key: &str| -> anyhow::Result<Option<String>> {
            Ok(conn
                .query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        };
        let recorded = kv(DIRECTORY_KEY)?;
        if !same_directory(recorded.as_deref(), &directory) {
            let Some(previous) = recorded else {
                return Ok(FolderAtStart::Ready);
            };
            let saved = state::saved_or_held_count(&conn)?;
            return Ok(new_folder_problem(&directory, &previous, saved)
                .map_or(FolderAtStart::Ready, FolderAtStart::Stop));
        }
        let device = parse_device(kv(DEVICE_KEY)?.as_deref());
        let (saved, sample) = state::saved_copy_sample(&conn, FOLDER_SAMPLE)?;
        Ok(folder_problem(
            &directory,
            saved,
            device,
            &sample,
            RECONCILE,
            NOTHING_DOWNLOADED,
        )
        .map_or(FolderAtStart::Ready, FolderAtStart::Stop))
    };
    match tokio::task::spawn_blocking(read).await {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => {
            let error = match crate::disk_space::full::check(error, data_folder.as_deref()).await {
                Ok(full) => full.to_string(),
                Err(error) => format!("{error:#}"),
            };
            tracing::warn!(%error, "Could not read the state database before signing in; kei checks the download folder after signing in");
            FolderAtStart::Unknown
        }
        Err(_join) => FolderAtStart::Unknown,
    }
}

fn same_directory(recorded: Option<&str>, directory: &Path) -> bool {
    recorded == Some(directory.to_string_lossy().as_ref())
}

fn parse_device(value: Option<&str>) -> Option<u64> {
    value.and_then(|value| value.parse().ok())
}

/// The download folder is gone, or no longer on the filesystem the cycle
/// started on.
fn folder_gone(directory: &Path, device: Option<u64>) -> bool {
    !directory.is_dir() || (device.is_some() && crate::fs_util::device_id(directory) != device)
}

/// Log and return why a cycle stops when [`folder_gone`] is true.
fn went_away(directory: &Path) -> String {
    let problem = format!(
        "The download folder {} went away during the sync, so it looks unmounted. Check \
         that the drive or share is mounted. Copies not saved yet are downloaded once it \
         is back.",
        directory.display()
    );
    tracing::warn!("{problem}");
    problem
}

/// What to say about a download folder that exists but cannot be read.
/// A permission problem is not an unmounted drive, so it gets no mount or
/// `kei reconcile` advice.
fn unreadable_folder(error: &std::io::Error) -> (String, String) {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        (
            "cannot be read: permission denied".to_owned(),
            "Check that the user kei runs as can read and write it (in Docker, PUID and PGID)."
                .to_owned(),
        )
    } else {
        (
            format!("cannot be read ({error}), so the drive or share may be unavailable"),
            "Check that the drive or share is mounted and responding.".to_owned(),
        )
    }
}

/// What to do about a folder emptied on purpose when a sync expects files
/// in it.
const RECONCILE: &str = "If you deleted it, run `kei reconcile` so the next sync downloads the \
                         missing copies again.";

fn folder_problem(
    directory: &Path,
    saved: u64,
    device: Option<u64>,
    sample: &[String],
    emptied: &str,
    outcome: &str,
) -> Option<String> {
    if saved == 0 {
        return None;
    }
    let mount = "Check that the drive or share is mounted.";
    let moved = format!(
        "If you moved the backup on purpose, set [download].directory to its new location. \
         {emptied}"
    );
    let folder = directory.display();
    let (problem, advice) = match std::fs::read_dir(directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
            "is missing, so it looks unmounted".to_owned(),
            format!("{mount} {moved}"),
        ),
        Err(error) => unreadable_folder(&error),
        Ok(mut entries) => {
            if entries.next().is_none() {
                (
                    "is empty, so it looks unmounted".to_owned(),
                    format!("{mount} {moved}"),
                )
            } else if device.is_some()
                && crate::fs_util::device_id(directory) != device
                && !sample
                    .iter()
                    .any(|path| std::fs::symlink_metadata(directory.join(path)).is_ok())
            {
                (
                    format!(
                        "is on another filesystem than in the last sync and holds none of the {} \
                         saved copies kei checked, so it looks unmounted",
                        sample.len()
                    ),
                    format!("{mount} {moved}"),
                )
            } else {
                return None;
            }
        }
    };
    Some(format!(
        "The download folder {folder} {problem}: kei has {saved} saved copies recorded there. \
         {advice} {outcome}"
    ))
}

/// What a cycle does about the download folder setting.
#[derive(Debug)]
enum FolderChange {
    /// The folder is the one recorded.
    Same,
    /// Record the folder, owe again the saved copies missing from it, and
    /// count the copies whose file there differs as locally modified.
    Follow(FolderLook),
    /// The setting changed to a folder that does not hold the saved copies,
    /// or kei could not look for one of them there.
    Stop(String),
    /// Shutdown was asked for while kei looked for the copies. Nothing is
    /// recorded, so the next run looks again.
    Interrupted,
}

/// What a changed download folder holds of the saved copies, each looked
/// for at the same path relative to the folder.
#[derive(Debug, Default)]
pub(crate) struct FolderLook {
    /// Copies with no file at their path.
    pub(crate) missing: Vec<String>,
    /// Copies whose file is not the one kei saved: it has another length or
    /// other bytes, or is not a regular file.
    pub(crate) changed: Vec<String>,
    /// Copies whose file is the one kei saved, by its length or its bytes.
    matched: usize,
    /// Copies with a regular file kei has not compared: kei rewrote it or
    /// found it in place, so only its bytes tell.
    unchecked: Vec<Unchecked>,
}

/// A copy in [`FolderLook::unchecked`], ordered by the file's length.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Unchecked {
    size: u64,
    path: String,
    sha256: Option<String>,
}

/// How many copies kei rewrote or found in place are hashed in a changed
/// folder.
const HASH_SAMPLE: usize = 8;

/// Saved copies are recorded relative to the download folder. When the
/// folder setting changes, the copies are looked for in the new folder.
/// When it holds them, the backup was moved: copies that were not moved
/// along are owed again, so the new folder ends up complete instead of
/// only receiving new photos. Names such as `2023/01/IMG_0001.JPG` are
/// common, so a file at a copy's path counts only when it is the copy kei
/// saved: it has the length iCloud gave, or, for a copy kei rewrote or
/// found in place, the bytes kei recorded. Only [`HASH_SAMPLE`] of the
/// rewritten copies are hashed. When all of those match, the rest count as
/// matching; when half or more differ, the rest count as differing;
/// otherwise the rest do not count. When the folder holds none of the
/// copies, or more files that differ than files that match, the setting
/// more likely names the wrong folder, such as a mistyped path, another
/// photo folder or a drive that is not mounted, and the cycle stops
/// without owing anything or recording the folder. `kei reconcile` against
/// the configured folder applies the change as it is, so the next cycle has
/// nothing to look for.
async fn directory_change(
    state: &State,
    directory: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<FolderChange> {
    let Some(previous) = state.get_kv(DIRECTORY_KEY).await? else {
        return Ok(FolderChange::Follow(FolderLook::default()));
    };
    if same_directory(Some(previous.as_str()), directory) {
        return Ok(FolderChange::Same);
    }
    // Carried-over copies are looked for too: right after an upgrade or
    // `kei reset state` they are the only record of the backup.
    let mut copies = state.copies_to_look_for().await?;
    copies.extend(state.carried_over_to_look_for().await?);
    if copies.is_empty() {
        return Ok(FolderChange::Follow(FolderLook::default()));
    }
    let count = copies.len();
    let saved = u64::try_from(count).unwrap_or(u64::MAX);
    tracing::info!(
        previous = %previous,
        directory = %directory.display(),
        saved,
        "The download folder changed; checking which saved copies are in the new folder"
    );
    let problem = {
        let (directory, previous) = (directory.to_path_buf(), previous.clone());
        tokio::task::spawn_blocking(move || new_folder_problem(&directory, &previous, saved))
            .await?
    };
    if let Some(problem) = problem {
        return Ok(FolderChange::Stop(problem));
    }
    let stop = |problem: &str, advice: Option<&str>| {
        FolderChange::Stop(new_folder_stop(
            directory, &previous, saved, problem, advice,
        ))
    };
    let mut look = match scan_folder(directory, copies, cancel).await? {
        Scan::Looked(look) => look,
        Scan::Interrupted => return Ok(FolderChange::Interrupted),
        Scan::CannotCheck(path, error) => {
            return Ok(stop(
                &cannot_check(directory, &path, &error),
                Some(&cannot_check_advice(&error, &previous)),
            ));
        }
    };
    // Copies kei rewrote with embedded metadata or found in place have no
    // length to compare, so a sample of them is always hashed, smallest
    // first so a slow share is not read through. Lengths alone cannot
    // vouch for them.
    let mut unchecked = std::mem::take(&mut look.unchecked);
    unchecked.sort_unstable();
    let rest = unchecked.len().saturating_sub(HASH_SAMPLE);
    let (mut hashed_matched, mut hashed_changed) = (0, 0);
    for copy in unchecked.into_iter().take(HASH_SAMPLE) {
        let path = directory.join(&copy.path);
        let result = tokio::select! {
            () = cancel.cancelled() => return Ok(FolderChange::Interrupted),
            result = crate::download::core_io::hash_file(&path) => result,
        };
        match result {
            Ok(None) => look.missing.push(copy.path),
            Ok(Some((_size, sha256))) if Some(&sha256) == copy.sha256.as_ref() => {
                look.matched += 1;
                hashed_matched += 1;
            }
            Ok(Some(_)) => {
                look.changed.push(copy.path);
                hashed_changed += 1;
            }
            Err(error) => {
                return Ok(stop(
                    &cannot_check(directory, &copy.path, error.root_cause()),
                    Some(&unreachable_file_advice(&previous)),
                ));
            }
        }
    }
    let found = count - look.missing.len();
    let changed = look.changed.len();
    let changed_advice = changed_folder_advice(directory, &previous);
    if look.matched == 0 {
        if changed == 0 {
            return Ok(stop("holds none of them", None));
        }
        let compared = if changed == found {
            "those files are".to_owned()
        } else {
            format!("the {changed} kei compared are")
        };
        return Ok(stop(
            &format!(
                "holds none of them. It has files at {found} of their paths, but {compared} \
                 different from the copies kei saved"
            ),
            Some(&changed_advice),
        ));
    }
    let matched = look.matched;
    let looks_moved = if hashed_matched > 0 && hashed_changed == 0 {
        matched + rest >= changed
    } else if hashed_changed >= hashed_matched {
        matched >= changed + rest
    } else {
        matched >= changed
    };
    if !looks_moved {
        let verb = if matched == 1 { "matches" } else { "match" };
        let mut problem = format!(
            "does not look like the same backup. Of the {found} files it has at the saved \
             copies' paths, {changed} differ from the copies kei saved and only {matched} \
             {verb}"
        );
        if rest > 0 {
            let read = hashed_matched + hashed_changed;
            problem.push_str(&format!(
                ". kei did not compare the other {rest}. Of the {read} files like them that it \
                 did compare, {hashed_changed} differ"
            ));
        }
        return Ok(stop(&problem, Some(&changed_advice)));
    }
    Ok(FolderChange::Follow(look))
}

/// What a look through a folder found.
enum Scan {
    Looked(FolderLook),
    /// Shutdown was asked for.
    Interrupted,
    /// A copy's path that could not be looked at, and why.
    CannotCheck(String, std::io::Error),
}

/// Look for each saved copy in `directory`, and compare the length of each
/// file found with the length of the copy kei saved, where it is known.
async fn scan_folder(
    directory: &Path,
    copies: Vec<state::SavedCopy>,
    cancel: &CancellationToken,
) -> anyhow::Result<Scan> {
    let directory = directory.to_path_buf();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || scan_folder_blocking(&directory, copies, &cancel))
        .await
        .map_err(Into::into)
}

fn scan_folder_blocking(
    directory: &Path,
    copies: Vec<state::SavedCopy>,
    cancel: &CancellationToken,
) -> Scan {
    let saved = copies.len();
    let mut look = FolderLook::default();
    let mut progress = progress::Progress::start();
    for (checked, copy) in copies.into_iter().enumerate() {
        // A slow share can take minutes to look through: stop as soon as
        // shutdown is asked for.
        if cancel.is_cancelled() {
            return Scan::Interrupted;
        }
        match std::fs::symlink_metadata(directory.join(&copy.path)) {
            Err(error) if is_missing(&error) => look.missing.push(copy.path),
            Err(error) => return Scan::CannotCheck(copy.path, error),
            // kei saves regular files; a folder or a link at the path is
            // something else.
            Ok(meta) if !meta.is_file() => look.changed.push(copy.path),
            Ok(meta) if copy.downloaded => {
                if meta.len() == copy.size {
                    look.matched += 1;
                } else {
                    look.changed.push(copy.path);
                }
            }
            // Ordered by the file's own length: for a copy kept from an
            // iCloud update, `copy.size` is the newer version's.
            Ok(meta) => look.unchecked.push(Unchecked {
                size: meta.len(),
                path: copy.path,
                sha256: copy.sha256,
            }),
        }
        if progress.due() {
            tracing::info!(
                checked = checked + 1,
                saved,
                "Checking saved copies in the new download folder"
            );
        }
    }
    Scan::Looked(look)
}

/// The problem for a path in `directory` kei could not look at.
fn cannot_check(directory: &Path, path: &str, error: impl std::fmt::Display) -> String {
    format!(
        "has a file kei cannot check ({}: {error})",
        directory.join(path).display()
    )
}

/// Advice for a path kei could not look at: a permission problem gets its
/// own; any other error gets [`unreachable_file_advice`].
fn cannot_check_advice(error: &std::io::Error, previous: &str) -> String {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        unreadable_folder(error).1
    } else {
        unreachable_file_advice(previous)
    }
}

/// Advice for a file in a changed folder kei could not check. `kei
/// reconcile` would stop on the same file, so it is not offered.
fn unreachable_file_advice(previous: &str) -> String {
    format!(
        "Check that the drive or share is mounted and responding, and that \
         [download].directory points to your backup. To keep using the old folder, set \
         [download].directory back to {previous}. kei checks the folder again on the next sync."
    )
}

/// Advice for a changed folder with files at the saved copies' paths that
/// are not the copies kei saved.
fn changed_folder_advice(directory: &Path, previous: &str) -> String {
    let folder = directory.display();
    format!(
        "Check that [download].directory points to your backup, or set it back to {previous}. \
         If {folder} is your backup and its files were changed on purpose, run `kei reconcile` \
         to use it as it is: kei keeps the files that differ, counts them as locally modified, \
         and downloads the missing copies again. Stop kei's background service first if you \
         use one."
    )
}

/// `kei reconcile` against a download folder setting that changed: the
/// folder recorded before, and what the configured folder holds of the
/// saved copies. `None` when the setting did not change or there is nothing
/// to look for.
pub(crate) async fn changed_folder(
    state: &State,
    directory: &Path,
) -> anyhow::Result<Option<(String, FolderLook)>> {
    let Some(previous) = state.get_kv(DIRECTORY_KEY).await? else {
        return Ok(None);
    };
    if same_directory(Some(previous.as_str()), directory) {
        return Ok(None);
    }
    let copies = state.copies_to_look_for().await?;
    if copies.is_empty() {
        return Ok(None);
    }
    match scan_folder(directory, copies, &CancellationToken::new()).await? {
        Scan::Looked(look) => Ok(Some((previous, look))),
        Scan::Interrupted => anyhow::bail!("The look through the download folder was stopped"),
        Scan::CannotCheck(path, error) => anyhow::bail!("Could not check {path}: {error}"),
    }
}

/// Why the folder the setting changed to from `previous` cannot hold any
/// of the `saved` copies without looking for each: it is missing, empty
/// or cannot be read.
fn new_folder_problem(directory: &Path, previous: &str, saved: u64) -> Option<String> {
    if saved == 0 {
        return None;
    }
    let (problem, advice) = match std::fs::read_dir(directory) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ("does not exist".to_owned(), None)
        }
        Err(error) => {
            // A permission problem gets its own advice. Any other error may
            // be a mistyped path or a drive that is not mounted, so it keeps
            // the advice to fix the path or set the old folder back.
            let (problem, advice) = unreadable_folder(&error);
            let advice = (error.kind() == std::io::ErrorKind::PermissionDenied).then_some(advice);
            (problem, advice)
        }
        Ok(mut entries) => {
            if entries.next().is_some() {
                return None;
            }
            ("is empty".to_owned(), None)
        }
    };
    Some(new_folder_stop(
        directory,
        previous,
        saved,
        &problem,
        advice.as_deref(),
    ))
}

/// The stop for a folder setting that changed to a folder without the
/// saved copies. `advice` replaces the advice for a wrong or unmounted
/// folder.
fn new_folder_stop(
    directory: &Path,
    previous: &str,
    saved: u64,
    problem: &str,
    advice: Option<&str>,
) -> String {
    let folder = directory.display();
    let advice = advice.map_or_else(
        || {
            format!(
                "If you moved the backup, check that [download].directory points to it and \
                 that the drive or share is mounted. To keep using the old folder, set \
                 [download].directory back to {previous}. To start over in {folder} and \
                 download everything again, run `kei reconcile`, then sync. Stop kei's \
                 background service first if you use one."
            )
        },
        ToOwned::to_owned,
    );
    format!(
        "The download folder changed from {previous} to {folder}, but {folder} {problem}. \
         kei has {saved} saved copies recorded in {previous}. Nothing was downloaded. {advice}"
    )
}

/// Record the folder a cycle checked, owe again the copies a moved backup
/// is missing and count the files that differ as locally modified, in one
/// transaction.
async fn follow_directory_change(
    state: &State,
    directory: &Path,
    change: FolderChange,
) -> anyhow::Result<()> {
    let FolderChange::Follow(look) = change else {
        return Ok(());
    };
    let moved = state.get_kv(DIRECTORY_KEY).await?.is_some();
    let missing = look.missing.len();
    let changed = look.changed.len();
    use_folder(state, directory, look.missing, look.changed).await?;
    crate::kill_point::reached("folder-move-recorded");
    if moved {
        tracing::info!(
            missing,
            "The download folder changed; saved copies not found in the new folder will be downloaded again"
        );
    }
    if changed > 0 {
        tracing::warn!(
            changed,
            "Some files in the new download folder differ from the copies kei saved; kei keeps them as they are and counts them as locally modified"
        );
    }
    Ok(())
}

/// Record `directory` as the download folder, owe again the `missing`
/// copies and count the `changed` ones as locally modified, in one
/// transaction. Returns how many copies are owed again.
pub(crate) async fn use_folder(
    state: &State,
    directory: &Path,
    missing: Vec<String>,
    changed: Vec<String>,
) -> anyhow::Result<u64> {
    state
        .owe_again_or_keep_at(
            missing,
            changed,
            vec![
                // The filesystem the old folder was on says nothing about
                // the new one.
                (DEVICE_KEY, String::new()),
                (DIRECTORY_KEY, directory.to_string_lossy().into_owned()),
            ],
        )
        .await
}

/// The Photos app's library view for a zone, read only when a marked photo
/// may be a merged duplicate or a burst frame, and only once iCloud's index
/// is ready. With `Ok(None)`, records that may be left out wait for a later
/// cycle and the rest are planned, so a view that cannot be read in full
/// never leaves a photo out and never saves one the Photos app hides
/// (#1372). After a failed read the view waits a day, or until more records
/// wait (see [`fold_wait`]). The inner error is an expired session.
async fn library_view(
    state: &State,
    library: &PhotoLibrary,
    indexed: bool,
) -> anyhow::Result<Result<Option<std::collections::HashSet<String>>, anyhow::Error>> {
    let zone = library.zone_name();
    if !state.foldable_waiting(zone).await? {
        return Ok(Ok(None));
    }
    if !indexed {
        tracing::warn!(
            zone,
            "iCloud's library index is not ready. Merged duplicates and burst frames wait until it is"
        );
        return Ok(Ok(None));
    }
    if fold_wait::backing_off(state, zone, now()).await? {
        tracing::debug!(
            zone,
            "Not reading iCloud's library view again yet after a failed read"
        );
        return Ok(Ok(None));
    }
    let mut progress = progress::Progress::start();
    let mut on_page = |listed: usize, counted: u64| {
        if progress.due() {
            tracing::info!(zone, listed, counted, "Reading the Photos library view");
        }
    };
    match library.library_view_members(&mut on_page).await {
        Ok(view) => {
            fold_wait::read_ok(state, zone).await?;
            Ok(Ok(Some(view)))
        }
        Err(error) if crate::icloud::photos::session::is_session_error(&error) => Ok(Err(error)),
        Err(error) => {
            tracing::warn!(
                zone,
                error = %format!("{error:#}"),
                "Could not read iCloud's library view. Merged duplicates and burst frames wait, and kei tries again within a day. Until then the library is reported as waiting on iCloud's index, even when iCloud has finished indexing"
            );
            fold_wait::read_failed(state, zone, now()).await?;
            Ok(Ok(None))
        }
    }
}

fn smart_read_key(zone: &str, folder: &str) -> String {
    format!("smart_read:{zone}:{folder}")
}

/// Every selected queried smart folder's members were read at least once.
async fn smart_folders_read(
    state: &State,
    zone: &str,
    config: &CoreConfig,
) -> anyhow::Result<bool> {
    for folder in plan::queried_smart_folders(&config.smart_folders) {
        if state
            .get_kv(&smart_read_key(zone, &folder))
            .await?
            .is_none()
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Read the zone's feed to its current end, storing each page with its position.
async fn observe(
    state: &State,
    library: &PhotoLibrary,
    personality: Mode,
    cancel: &CancellationToken,
    report: &mut ZoneReport,
) -> anyhow::Result<()> {
    let zone = library.zone_name();
    let mut position = state.position(zone).await?;
    report.full_listing = position.is_none();
    if report.full_listing {
        tracing::info!(
            zone,
            "Listing the whole library; a first listing of a large library can take a while"
        );
        narration::line_to_stderr(
            personality,
            "Listing the whole library; this can take a while",
        );
    }
    let mut reset = false;
    let mut progress = progress::Progress::start();
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let from_start = position.is_none();
        let page = match library.feed_page(position.as_deref()).await {
            Ok(page) => page,
            Err(FeedError::PositionRejected(reason)) if !reset => {
                tracing::warn!(zone, reason = %reason, "iCloud rejected the saved sync position; listing the whole library again");
                state.reset_position(zone).await?;
                position = None;
                reset = true;
                report.position_reset = true;
                continue;
            }
            Err(FeedError::Request(error)) => return Err(error.into()),
            Err(FeedError::Other(error)) => return Err(error),
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(
            !(page.more_coming && position.as_deref() == Some(page.sync_token.as_str())),
            "iCloud kept sending the same list of changes; kei stops reading this library and tries again on the next sync"
        );
        let caught_up = !page.more_coming;
        let next = page.sync_token.clone();
        let skipped = u64::try_from(page.skipped.len())?;
        report.records += u64::try_from(page.observations.len())? + skipped;
        report.skipped_records += skipped;
        state
            .commit_listing_page(
                zone,
                page.observations,
                page.sync_token,
                caught_up,
                state::PageRecords {
                    skipped: page.skipped,
                    read: page.read,
                    from_start,
                },
            )
            .await?;
        report.pages += 1;
        position = Some(next);
        if caught_up {
            report.caught_up = true;
            return Ok(());
        }
        crate::kill_point::reached("listing-page-committed");
        if progress.due() {
            // Each page is saved before this line, so a restart resumes here.
            tracing::info!(
                zone,
                pages = report.pages,
                records = report.records,
                "Listing library: progress saved"
            );
            narration::line_to_stderr(
                personality,
                &format!("Read {} library entries so far", report.records),
            );
        }
    }
}

fn now() -> i64 {
    crate::dates::now_unix_seconds()
}

#[cfg(test)]
mod tests;
