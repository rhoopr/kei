//! Download owed copies from the work queue.
//!
//! Download URLs come from a record lookup made just before each batch, so
//! nothing depends on URLs the catalog saw hours ago. Downloads run in one
//! queue with a fixed number of slots, and the next batch is looked up while
//! earlier ones download, so no slot waits for a lookup or a slow file. A URL that still
//! expires gets one fresh lookup in the same cycle. Every outcome is written
//! back to the copy's row; nothing here touches a zone's position.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use anyhow::Context as _;
use futures_util::StreamExt;
use futures_util::stream::FuturesUnordered;
use reqwest::Client;
use tokio_util::sync::CancellationToken;

use crate::download::core_io::{self, Expected, ExpectedFile, Fetch, FetchError, Recorded};
use crate::icloud::photos::PhotoLibrary;
use crate::icloud::photos::feed::{LOOKUP_BATCH, current_asset};
use crate::personality::{Mode, narration};

use super::CoreConfig;
use super::state::{FileRow, FileState, Hold, State};

/// Distinct assets per lookup: each needs its asset and master record.
pub(crate) const ASSETS_PER_BATCH: usize = LOOKUP_BATCH / 2;
pub(super) const ROWS_PER_QUERY: usize = 200;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrainStats {
    pub(crate) downloaded: u64,
    /// Bytes transferred by this cycle's downloads.
    pub(crate) bytes: u64,
    pub(crate) adopted: u64,
    pub(crate) failed: u64,
    /// Failures of copies that had not failed before this cycle. A copy
    /// that fails the same way every cycle does not count again.
    pub(crate) newly_failed: u64,
    pub(crate) modified: u64,
    /// Copies whose photo or version iCloud did not return, or whose new
    /// version waits for a file an interrupted replacement left; still owed.
    pub(crate) waiting: u64,
    /// Copies owed a new version that kei kept as they are, because kei
    /// did not write them or they are read-only. They need the user.
    pub(crate) held: u64,
    /// Of `failed`, copies that failed because iCloud refused them as busy
    /// (HTTP 429 or 503) after kei's retries.
    pub(crate) busy: u64,
}

pub(crate) async fn drain_zone(
    state: &State,
    library: &PhotoLibrary,
    config: &CoreConfig,
    client: &Client,
    cancel: &CancellationToken,
    device: Option<u64>,
    report: &mut DrainStats,
) -> anyhow::Result<()> {
    let zone = library.zone_name().to_owned();
    release_holds(state, &zone, &config.directory).await?;
    release_restored(state, &zone, &config.directory, cancel).await?;
    let mut stats = Tally::start(&zone, state.owed(&zone).await?, config.personality);
    let ctx = Ctx {
        state,
        library,
        config,
        client,
        cancel,
        device,
    };
    let slots = config.concurrency.max(1);
    let mut source = Source::default();
    let mut retry = Vec::new();
    let mut expired_once = HashSet::new();
    // Downloads and adoptions ready to start, in work order.
    let mut ready: VecDeque<Work> = VecDeque::new();
    let mut running = FuturesUnordered::new();
    let mut transfers = 0;
    let mut preparing = false;
    let mut failure: Option<anyhow::Error> = None;
    loop {
        if !cancel.is_cancelled() && failure.is_none() {
            // Look up the next batch while earlier downloads run, so the
            // slots never wait for a lookup or for a batch's slowest file.
            // At most one batch waits ahead of the downloads, so its URLs
            // stay fresh.
            if !preparing && ready.len() < slots.max(ASSETS_PER_BATCH) {
                match next_batch(
                    state,
                    &zone,
                    config.transfer,
                    &mut source,
                    &mut retry,
                    &mut ready,
                )
                .await
                {
                    Ok(Some(batch)) => {
                        running.push(step(Work::Prepare(batch), &ctx));
                        preparing = true;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        failure = Some(error);
                    }
                }
            }
            while transfers < slots
                && failure.is_none()
                && let Some(work) = ready.pop_front()
            {
                running.push(step(work, &ctx));
                transfers += 1;
            }
        }
        // Nothing running means nothing is left to start, or work stopped.
        let Some(done) = running.next().await else {
            break;
        };
        match done {
            Done::Prepared(result) => {
                preparing = false;
                match result {
                    Ok(prepared) => {
                        stats.waiting += prepared.waiting;
                        stats.modified += prepared.modified;
                        stats.held += prepared.held;
                        stats.downloaded += prepared.accepted;
                        for was in prepared.failed {
                            stats.fail(was);
                        }
                        ready.extend(prepared.jobs.into_iter().map(Work::Download));
                    }
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            Done::Downloaded(row, result) => {
                transfers -= 1;
                match result {
                    Ok(Ok(bytes)) => {
                        stats.downloaded += 1;
                        stats.bytes += bytes;
                        stats.tick();
                    }
                    Ok(Err(FetchError::Expired)) => {
                        if expired_once.insert(row.id) {
                            retry.push(row);
                        } else if let Err(error) = state
                            .mark_failed(row.id, "iCloud refused the download URL twice")
                            .await
                        {
                            failure.get_or_insert(error);
                        } else {
                            stats.fail(row.state);
                        }
                    }
                    Ok(Err(FetchError::Interrupted)) => {}
                    Ok(Err(FetchError::ReadOnly)) => {
                        stats.held += 1;
                        stats.tick();
                    }
                    Ok(Err(FetchError::Failed(error))) => {
                        stats.fail(row.state);
                        if crate::icloud::photos::session::is_busy_error(&error) {
                            stats.busy += 1;
                        }
                        stats.tick();
                    }
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            Done::Adopted(row, result) => {
                transfers -= 1;
                match result {
                    Ok(Adopted::Done) => {
                        stats.adopted += 1;
                        stats.tick();
                    }
                    Ok(Adopted::Failed) => stats.fail(row.state),
                    Ok(Adopted::Held) => {
                        stats.held += 1;
                        stats.tick();
                    }
                    Ok(Adopted::Missing) => {}
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
        }
    }
    // Report what was counted even when the drain stopped, so the cycle
    // counts the copies it marked failed before the error.
    *report = stats.stats;
    if let Some(error) = failure {
        return Err(error);
    }
    stats.finish();
    if stats.held > 0 {
        tracing::warn!(
            zone = %zone,
            copies = stats.held,
            "Some copies have a new version in iCloud, but kei did not write them or they are \
             read-only, so they were kept as they are. `kei status` counts them."
        );
    }
    Ok(())
}

/// Why a copy owed a new version was not downloaded this cycle.
pub(crate) const BLOCKED_BY_MOVED_ASIDE: &str = "An interrupted replacement left a file beside this one that kei cannot identify. Check it, then delete it; kei then downloads the new version";

/// Owe again the kept copies whose reason went away: a read-only file that
/// is writable now, or any kept file that is gone, so kei saves it again.
/// Each is still replaced only while it holds the bytes kei recorded.
async fn release_holds(state: &State, zone: &str, directory: &Path) -> anyhow::Result<()> {
    for (id, path, hold) in state.held(zone).await? {
        let release = match core_io::read_only(&directory.join(&path)).await {
            Ok(None) => true,
            Ok(Some(read_only)) => hold == Hold::ReadOnly && !read_only,
            Err(error) => {
                tracing::debug!(path = %path, error = %format!("{error:#}"), "Could not check a copy kept as it was");
                false
            }
        };
        if release {
            state.release_hold(id).await?;
        }
    }
    Ok(())
}

/// Owe again the locally modified copies whose files hold the bytes kei
/// recorded again, such as a file the user restored from a backup. Only
/// these copies are hashed each cycle; a file that still differs, is gone or
/// cannot be read stays locally modified. Each is still replaced only while
/// it holds the bytes kei recorded.
async fn release_restored(
    state: &State,
    zone: &str,
    directory: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    for (id, path, recorded) in state.locally_modified(zone).await? {
        if cancel.is_cancelled() {
            break;
        }
        let found = match core_io::hash_file(&directory.join(&path)).await {
            Ok(found) => found,
            Err(error) => {
                tracing::debug!(path = %path, error = %format!("{error:#}"), "Could not check a locally modified copy");
                continue;
            }
        };
        if found.is_some_and(|(_size, sha256)| sha256 == recorded)
            && state.release_restored(id, &recorded).await?
        {
            tracing::info!(path = %path, "A file you changed holds what kei saved again; kei keeps it up to date from now on");
        }
    }
    Ok(())
}

/// Why kei may not replace or rewrite the copy at `path` in place, if it
/// may not.
// CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
// A read-only copy is never replaced or rewritten in place, whoever wrote
// it; it is kept and reported. Hardlinks are not checked: a replacement
// renames over one link and the other links keep their bytes.
pub(crate) async fn hold_for(may_replace: bool, path: &Path) -> anyhow::Result<Option<Hold>> {
    if !may_replace {
        return Ok(Some(Hold::NotWritten));
    }
    Ok(match core_io::read_only(path).await? {
        Some(true) => Some(Hold::ReadOnly),
        _ => None,
    })
}

/// What a drain step needs, shared by every step.
struct Ctx<'a> {
    state: &'a State,
    library: &'a PhotoLibrary,
    config: &'a CoreConfig,
    client: &'a Client,
    cancel: &'a CancellationToken,
    /// The filesystem the download folder was on when the cycle started.
    device: Option<u64>,
}

enum Work {
    /// Look up current records for a batch and turn its rows into downloads.
    Prepare(Vec<FileRow>),
    Download(Job),
    Adopt(FileRow),
}

enum Done {
    Prepared(anyhow::Result<Prepared>),
    /// The outer error is a state write; the inner result is the transfer.
    Downloaded(FileRow, anyhow::Result<Result<u64, FetchError>>),
    Adopted(FileRow, anyhow::Result<Adopted>),
}

struct Job {
    row: FileRow,
    url: String,
    replace: Option<Recorded>,
    /// Modification time for the published file.
    modified: i64,
}

#[derive(Default)]
struct Prepared {
    jobs: Vec<Job>,
    waiting: u64,
    modified: u64,
    held: u64,
    /// Replacements a crash interrupted after publishing; now recorded.
    accepted: u64,
    /// Copies whose file could not be checked, by their state before.
    failed: Vec<FileState>,
}

enum Adopted {
    Done,
    /// The file no longer has the size iCloud gives: kept as not written
    /// by kei.
    Held,
    Failed,
    /// The file went away; the copy is downloaded instead.
    Missing,
}

/// Owed rows, read a page at a time and grouped into lookup batches.
#[derive(Default)]
struct Source {
    after: i64,
    done: bool,
    batches: VecDeque<Vec<FileRow>>,
}

/// The next batch to look up. Adoptions found on the way go straight to
/// `ready`. Returns `None` when there is no batch to look up right now.
async fn next_batch(
    state: &State,
    zone: &str,
    transfer: super::Transfer,
    source: &mut Source,
    retry: &mut Vec<FileRow>,
    ready: &mut VecDeque<Work>,
) -> anyhow::Result<Option<Vec<FileRow>>> {
    // A URL that expired gets one more lookup in this cycle.
    if !retry.is_empty() {
        source.batches.extend(by_asset(std::mem::take(retry)));
    }
    loop {
        if let Some(batch) = source.batches.pop_front() {
            return Ok(Some(batch));
        }
        if source.done {
            return Ok(None);
        }
        let rows = state.work(zone, source.after, ROWS_PER_QUERY).await?;
        let Some(last) = rows.last() else {
            source.done = true;
            continue;
        };
        source.after = last.id;
        let mut downloads = Vec::new();
        for row in rows {
            if row.state == FileState::Adopt || found_claim(&row) {
                ready.push_back(Work::Adopt(row));
            } else if transfer == super::Transfer::All {
                downloads.push(row);
            }
        }
        source.batches.extend(by_asset(downloads));
        if source.batches.is_empty() && !ready.is_empty() {
            // Let the adoptions run before reading further.
            return Ok(None);
        }
    }
}

async fn step(work: Work, ctx: &Ctx<'_>) -> Done {
    match work {
        Work::Prepare(rows) => Done::Prepared(prepare(ctx, rows).await),
        Work::Download(job) => {
            let row = job.row.clone();
            Done::Downloaded(row, download(ctx, job).await)
        }
        Work::Adopt(row) => {
            let result = adopt(ctx.state, ctx.config, &row).await;
            Done::Adopted(row, result)
        }
    }
}

/// Drain counters plus periodic progress lines for one zone.
struct Tally {
    stats: DrainStats,
    zone: String,
    /// Copies owed when the step started.
    owed: u64,
    progress: super::progress::Progress,
    personality: Mode,
}

impl Tally {
    fn start(zone: &str, owed: u64, personality: Mode) -> Self {
        if owed > 0 {
            tracing::info!(zone, owed, "Saving owed copies");
            narration::line_to_stderr(personality, &format!("Saving {}", narration::files(owed)));
        }
        Self {
            stats: DrainStats::default(),
            zone: zone.to_owned(),
            owed,
            progress: super::progress::Progress::start(),
            personality,
        }
    }

    /// Count a copy that failed this cycle, given its state before.
    fn fail(&mut self, was: FileState) {
        self.stats.failed += 1;
        if was != FileState::Failed {
            self.stats.newly_failed += 1;
        }
    }

    /// Report progress when a line is due.
    fn tick(&mut self) {
        if self.progress.due() {
            self.report("Saving copies");
            narration::line_to_stderr(self.personality, &self.progress_line());
        }
    }

    /// How far the step is, for the friendly display.
    fn progress_line(&self) -> String {
        let s = self.stats;
        let failed = if s.failed > 0 {
            format!(", {} failed", s.failed)
        } else {
            String::new()
        };
        format!(
            "Saved {} of {} ({} downloaded{failed})",
            s.downloaded + s.adopted,
            narration::files(self.owed),
            crate::sync_stats::approximate_size(s.bytes),
        )
    }

    fn finish(&self) {
        if self.owed > 0 {
            self.report("Saved copies");
        }
    }

    fn report(&self, message: &'static str) {
        let s = self.stats;
        let settled = s.downloaded + s.adopted + s.failed + s.modified + s.held;
        tracing::info!(
            zone = %self.zone,
            downloaded = s.downloaded,
            adopted = s.adopted,
            failed = s.failed,
            locally_modified = s.modified,
            needs_you = s.held,
            bytes = s.bytes,
            remaining = self.owed.saturating_sub(settled),
            "{message}"
        );
    }
}

impl std::ops::Deref for Tally {
    type Target = DrainStats;
    fn deref(&self) -> &DrainStats {
        &self.stats
    }
}

impl std::ops::DerefMut for Tally {
    fn deref_mut(&mut self) -> &mut DrainStats {
        &mut self.stats
    }
}

/// Whether `row` claims a file found at its path that kei has not hashed
/// yet: planning took the file by name and size, and nothing recorded its
/// bytes since. Such a row stays a claim when a new version arrives first,
/// and is adopted, never downloaded over the file.
fn found_claim(row: &FileRow) -> bool {
    row.sha256.is_none() && !row.may_replace
}

/// Hash a file already at a new copy's path and take ownership of it.
///
/// When the file's bytes match iCloud's `0x01` `fileChecksum`, ownership is
/// proven (`source_sha = sha256`, `may_replace = 1`). Otherwise, `kei
/// import-existing` grants replacement permission while a file sync found on
/// its own stays the user's (`may_replace = 0`, `source_sha = NULL`).
async fn adopt(state: &State, config: &CoreConfig, row: &FileRow) -> anyhow::Result<Adopted> {
    let grant = config.transfer == super::Transfer::AdoptOnly;
    let full = config.directory.join(&row.path);
    Ok(
        match core_io::hash_file_for_adoption(&config.directory, &full).await {
            Ok(Some(hashed)) if hashed.size == row.size => {
                let proven = crate::download::file::IcloudChecksum::parse(&row.checksum)
                    .is_some_and(|expected| expected == hashed.icloud_checksum);
                state
                    .mark_adopted(row.id, &hashed.sha256, grant, proven)
                    .await?;
                Adopted::Done
            }
            // CONTRACT: ADOPTED_COPY_REPLACE_REQUIRES_EXPLICIT_IMPORT
            // The file no longer has the size iCloud gives, as when a new
            // version arrived before kei hashed the file it found. It is
            // kept and recorded as not written by kei, as a found file with
            // a new version is, instead of failing a download over it every
            // cycle. Only the user hands it to kei.
            Ok(Some(hashed)) => {
                state.hold_found(row.id, &hashed.sha256).await?;
                Adopted::Held
            }
            Ok(None) => {
                // The file went away; download it instead.
                state.mark_pending(row.id).await?;
                Adopted::Missing
            }
            Err(error) => {
                state.mark_failed(row.id, &format!("{error:#}")).await?;
                Adopted::Failed
            }
        },
    )
}

/// Group rows so each batch covers at most [`ASSETS_PER_BATCH`] assets.
fn by_asset(rows: Vec<FileRow>) -> Vec<Vec<FileRow>> {
    let mut batches: Vec<Vec<FileRow>> = Vec::new();
    let mut assets = 0;
    let mut previous: Option<String> = None;
    for row in rows {
        if previous.as_deref() != Some(row.asset.as_str()) {
            if assets == ASSETS_PER_BATCH || batches.is_empty() {
                batches.push(Vec::new());
                assets = 0;
            }
            assets += 1;
            previous = Some(row.asset.clone());
        }
        if let Some(batch) = batches.last_mut() {
            batch.push(row);
        }
    }
    batches
}

/// Look up current records for a batch and turn its rows into downloads.
async fn prepare(ctx: &Ctx<'_>, rows: Vec<FileRow>) -> anyhow::Result<Prepared> {
    let Ctx {
        state,
        library,
        config,
        ..
    } = *ctx;
    let zone = library.zone_name();
    let mut out = Prepared::default();
    let mut pending = Vec::new();
    let mut assets: Vec<String> = rows.iter().map(|row| row.asset.clone()).collect();
    assets.dedup();
    let masters = state.masters_of(zone, assets.clone()).await?;
    let mut names = assets.clone();
    names.extend(masters.values().cloned());
    names.sort();
    names.dedup();
    let records: HashMap<String, _> = library
        .lookup_records(&names)
        .await?
        .into_iter()
        .map(|record| (record.record_name.clone(), record))
        .collect();

    let mut current: HashMap<String, Vec<ExpectedFile>> = HashMap::new();
    for asset in &assets {
        let (Some(asset_record), Some(master_record)) = (
            records.get(asset),
            masters.get(asset).and_then(|master| records.get(master)),
        ) else {
            continue;
        };
        let photo = current_asset(master_record.clone(), asset_record);
        let files = match core_io::expected_files(&photo, &config.paths) {
            Expected::Files(files) => files,
            // Every owed copy waits below: iCloud offers no version of it.
            Expected::LeftOut | Expected::NoVersion => Vec::new(),
        };
        current.insert(asset.clone(), files);
    }

    for row in rows {
        let Some(files) = current.get(&row.asset) else {
            state
                .note_waiting(row.id, "iCloud did not return this photo")
                .await?;
            out.waiting += 1;
            continue;
        };
        let Some(file) = files.iter().find(|file| file.rendition == row.rendition) else {
            state
                .note_waiting(row.id, "iCloud no longer offers this version")
                .await?;
            out.waiting += 1;
            continue;
        };
        let mut row = row;
        match prepare_row(ctx, &mut row, file).await {
            Ok(Ready::Download(replace)) => pending.push((row, file.url.clone(), replace)),
            Ok(Ready::Waiting) => out.waiting += 1,
            Ok(Ready::Held) => out.held += 1,
            Ok(Ready::Modified) => out.modified += 1,
            Ok(Ready::Accepted) => out.accepted += 1,
            // CONTRACT: FAILED_COPY_NEVER_BLOCKS_OTHERS
            // A copy whose file cannot be checked, such as a saved copy
            // replaced by a link or a folder, fails on its own and the
            // rest of the batch goes on. Only a download folder that went
            // away stops the drain.
            Err(error) => {
                if super::folder_gone(&config.directory, ctx.device) {
                    return Err(error.context(format!(
                        "The download folder {} is missing or on another filesystem",
                        config.directory.display()
                    )));
                }
                tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Could not check this copy; kei tries it again later");
                state.mark_failed(row.id, &format!("{error:#}")).await?;
                out.failed.push(row.state);
            }
        }
    }

    let modified = |row: &FileRow, replacing: bool| -> i64 {
        let fields = records.get(&row.asset).map(|record| &record.fields);
        // A primary-naming slot that changes hands gets the edit's time, or
        // the current time for a revert, so library scanners notice it.
        // Every other copy carries the capture time.
        if replacing && matches!(row.slot.as_str(), "still" | "motion") {
            let edited = row.rendition.contains("adjusted");
            return fields
                .filter(|_| edited)
                .and_then(crate::icloud::photos::enc::decode_adjustment_timestamp)
                .map_or_else(crate::dates::now_unix_seconds, crate::dates::unix_seconds);
        }
        // A photo without a capture date keeps its download time.
        fields
            .and_then(capture_seconds)
            .unwrap_or_else(crate::dates::now_unix_seconds)
    };
    out.jobs = pending
        .into_iter()
        .map(|(row, url, replace)| {
            let modified = modified(&row, replace.is_some());
            Job {
                row,
                url,
                replace,
                modified,
            }
        })
        .collect();
    Ok(out)
}

/// How one owed row is to be saved, once its file was checked.
enum Ready {
    Download(Option<Recorded>),
    Waiting,
    Held,
    Modified,
    Accepted,
}

/// Check the file at an owed row's path against what kei recorded and
/// decide whether to download, keep or accept it. An error concerns this
/// copy alone.
async fn prepare_row(
    ctx: &Ctx<'_>,
    row: &mut FileRow,
    file: &ExpectedFile,
) -> anyhow::Result<Ready> {
    let Ctx { state, config, .. } = *ctx;
    if file.checksum != row.checksum || file.size != row.size {
        state
            .refresh_version(row.id, file.size, &file.checksum)
            .await?;
        row.checksum.clone_from(&file.checksum);
        row.size = file.size;
    }
    let path = config.directory.join(&row.path);
    if row.sha256.is_some() {
        // Settle a replacement a crash interrupted before comparing bytes.
        core_io::recover_replacement(&config.directory, &path, row.sha256.as_deref()).await?;
        if let Some(receipt) = &row.meta_temp {
            // A metadata rewrite stopped beside this copy. Its temporary
            // file goes only while it is still the one kei wrote.
            if let Err(error) = super::metadata::settle_temp(
                state,
                &config.directory,
                &path,
                (row.id, &row.path, row.sha256.as_deref()),
                receipt,
            )
            .await
            {
                tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Could not clean up a temporary metadata file beside this file; kei checks it again next cycle");
            }
        }
    }
    let replace = match &row.sha256 {
        None => None,
        Some(recorded) => match untouched(&path, recorded, row.pending_sha.as_deref()).await? {
            Untouched::Missing => None,
            Untouched::Same(recorded) => {
                // CONTRACT: ADOPTED_COPY_REPLACE_REQUIRES_EXPLICIT_IMPORT
                // A file sync found in place is not replaced until
                // `kei import-existing` or `kei reconcile --confirm-damage`
                // hands it to kei. Like a locally modified copy it
                // leaves the queue, so nothing is downloaded for it.
                if let Some(hold) = hold_for(row.may_replace, &path).await? {
                    state.hold(row.id, hold).await?;
                    return Ok(Ready::Held);
                }
                // The replacement would be refused, so download nothing
                // until the file left beside the copy is gone. Recovery
                // above already warned about it.
                if core_io::replacement_blocked(&path).await? {
                    state.note_waiting(row.id, BLOCKED_BY_MOVED_ASIDE).await?;
                    return Ok(Ready::Waiting);
                }
                Some(recorded)
            }
            Untouched::AlreadyReplaced => {
                // The replacement finished before kei last stopped, maybe
                // before the copy it displaced was removed from its
                // staging path. That copy goes only while it holds the
                // bytes this row recorded. A failure leaves it, as a
                // failed removal after a replacement does.
                if let Err(error) = core_io::remove_displaced_copies(
                    &config.directory,
                    &path,
                    &config.temp_suffix,
                    recorded,
                )
                .await
                {
                    tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Could not remove the old copy an interrupted replacement left");
                }
                // CONTRACT: RESTART_RESUMES_OWED_WORK
                // The replacement's rename may not have reached the disk
                // before kei stopped: its folder is synced before the copy
                // stops being owed, as after any publication.
                crate::fs_util::fsync_parent_dir_async(&path)
                    .await
                    .with_context(|| {
                        format!("Could not write the folder of {} to disk", row.path)
                    })?;
                state.accept_pending(row.id).await?;
                return Ok(Ready::Accepted);
            }
            Untouched::Changed => {
                state.mark_modified(row.id).await?;
                return Ok(Ready::Modified);
            }
        },
    };
    Ok(Ready::Download(replace))
}

/// Download one copy and record the outcome on its row.
async fn download(ctx: &Ctx<'_>, job: Job) -> anyhow::Result<Result<u64, FetchError>> {
    let Ctx {
        state,
        config,
        client,
        cancel,
        ..
    } = *ctx;
    let Job {
        row,
        url,
        replace,
        modified,
    } = job;
    // A nearly full disk stops the drain, as it stops startup: every copy
    // left would fail and wait longer for its retry. They stay owed instead.
    // One file too big for the space left fails on its own and stops nothing.
    let directory = config.directory.clone();
    let free =
        crate::fs_util::run_blocking(move || crate::disk_space::available_disk_space(&directory))
            .await?;
    if let Some(free) = free.filter(|free| *free < config.min_free_bytes) {
        anyhow::bail!(
            "Not enough disk space: only {} MiB is free in {}. kei stopped downloading and \
             saves the rest in a later sync, once at least 1 GiB is free",
            free / (1024 * 1024),
            config.directory.display()
        );
    }
    let path = config.directory.join(&row.path);
    // Folders are created only below the download folder, and synced into
    // their parents, so a power loss cannot drop a folder whose file was
    // synced and marked saved.
    let parent_ready = match path.parent() {
        Some(parent) => {
            crate::fs_util::create_dir_below_async(&config.directory, parent, ctx.device).await
        }
        None => Ok(()),
    };
    // The download folder went away mid-cycle, as an unmounted drive does,
    // or an empty mount point took its place. Creating folders there would
    // put copies on another disk. The copy stays owed and the drain stops.
    if parent_ready.is_err() && super::folder_gone(&config.directory, ctx.device) {
        anyhow::bail!(
            "The download folder {} is missing or on another filesystem, so {} was not downloaded",
            config.directory.display(),
            row.path
        );
    }
    let result = match parent_ready {
        Err(error) => Err(FetchError::Failed(error.into())),
        Ok(()) => {
            core_io::fetch(
                Fetch {
                    client,
                    url: &url,
                    root: &config.directory,
                    path: &path,
                    checksum: &row.checksum,
                    size: row.size,
                    temp_suffix: &config.temp_suffix,
                    retry: &config.retry,
                    replace,
                    modified,
                    cancel,
                    bandwidth: config.bandwidth.as_ref(),
                },
                async |sha256: &str| state.set_pending(row.id, sha256, None).await,
            )
            .await
        }
    };
    Ok(match result {
        Ok(fetched) => {
            crate::kill_point::reached("published-before-recorded");
            state.mark_done(row.id, &fetched.sha256).await?;
            Ok(fetched.bytes)
        }
        Err(FetchError::ReadOnly) => {
            state.hold(row.id, Hold::ReadOnly).await?;
            Err(FetchError::ReadOnly)
        }
        Err(FetchError::Failed(error)) => {
            tracing::warn!(path = %row.path, error = %format!("{error:#}"), "Download failed; it will be retried");
            state.mark_failed(row.id, &format!("{error:#}")).await?;
            Err(FetchError::Failed(error))
        }
        Err(other) => Err(other),
    })
}

enum Untouched {
    Missing,
    Same(Recorded),
    /// The file holds the bytes kei recorded just before replacing it.
    AlreadyReplaced,
    Changed,
}

/// Compare a local file with the hash kei recorded when it wrote it.
// CONTRACT: REPLACE_REQUIRES_RECORDED_BYTES
// A copy is replaced only while its bytes still hash to what kei recorded;
// anything else is kept and reported as locally modified.
async fn untouched(
    path: &Path,
    recorded: &str,
    pending: Option<&str>,
) -> anyhow::Result<Untouched> {
    let Some(expected) = core_io::parse_sha256(recorded) else {
        return Ok(Untouched::Changed);
    };
    Ok(match core_io::hash_file(path).await? {
        None => Untouched::Missing,
        Some((size, sha256)) if sha256 == recorded => Untouched::Same(Recorded {
            size,
            sha256: expected,
        }),
        Some((_, sha256)) if pending == Some(sha256.as_str()) => Untouched::AlreadyReplaced,
        Some(_) => Untouched::Changed,
    })
}

/// Capture time of a `CPLAsset` in whole seconds.
/// The capture time in seconds, read as [`PhotoAsset::created`] reads it:
/// `None` when iCloud sent no usable capture date.
///
/// [`PhotoAsset::created`]: crate::icloud::photos::PhotoAsset::created
fn capture_seconds(fields: &serde_json::Value) -> Option<i64> {
    let millis = fields.get("assetDate")?.get("value")?.as_f64()?;
    crate::icloud::photos::asset::f64_to_millis_datetime(millis).map(crate::dates::unix_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, asset: &str) -> FileRow {
        FileRow {
            id,
            zone: "Z".into(),
            asset: asset.into(),
            rendition: "original".into(),
            album: String::new(),
            path: format!("{id}.jpg"),
            size: 1,
            checksum: "c".into(),
            sha256: None,
            source_sha: None,
            state: FileState::Pending,
            attempts: 0,
            pending_sha: None,
            slot: String::new(),
            wanted: true,
            may_replace: true,
            meta_temp: None,
            held: false,
        }
    }

    #[test]
    fn batches_keep_an_assets_copies_together() {
        let mut rows = Vec::new();
        for index in 0..(ASSETS_PER_BATCH + 1) {
            rows.push(row(index as i64 * 2, &format!("A{index:03}")));
            rows.push(row(index as i64 * 2 + 1, &format!("A{index:03}")));
        }
        let batches = by_asset(rows);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].len(), ASSETS_PER_BATCH * 2);
        assert_eq!(batches[1].len(), 2);
    }
}
