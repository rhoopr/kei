//! One-time upgrade from the previous engine's state database.
//!
//! The old file is opened read-only after its account owner is verified, and
//! is never written. Its verified local copies are carried into a new state
//! file, which is validated before it replaces nothing: it is renamed into
//! its own name. The old file stays as the rollback point until the first
//! cycle finishes a full listing; then it, its SQLite companions and its
//! schema backups are deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Context;
use futures_util::StreamExt;
use rusqlite::{Connection, OptionalExtension};
use tokio_util::sync::CancellationToken;

use crate::account::AccountOwner;

use super::legacy::open_verified_read_only;
use super::state::{ImportedCopy, State};

/// `kv` key naming the old state file while its cleanup is pending.
pub(super) const LEGACY_KEY: &str = "legacy_state";
/// `kv` key set while copies `kei reset state` carried over wait to be
/// taken over.
const RESET_KEY: &str = "reset_carried";
const BUNDLE_PREFIX: &str = ".kei-schema-backup-";
const BUNDLE_MEMBERS: [&str; 5] = [
    "manifest.json",
    "manifest.json.part",
    "config.toml",
    "restore.txt",
    "state.db",
];

/// What the import carried over, and what it left for normal planning.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImportReport {
    /// Verified copies the old state recorded.
    pub(crate) recorded: u64,
    pub(crate) imported: u64,
    /// Carried over although the file is gone or does not have the size
    /// iCloud gave. [`settle_sizes`] sorts out which of them still hold the
    /// recorded bytes; the rest are never taken over.
    pub(crate) changed_on_disk: u64,
    /// The recorded path is outside the current download directory.
    pub(crate) outside: u64,
    /// Another recorded copy already claimed the path.
    pub(crate) duplicates: u64,
    /// Records of a path the old state also gave to another photo whose
    /// recorded bytes the file does not hold. Those photos are downloaded
    /// again rather than credited with another photo's file.
    pub(crate) ambiguous: u64,
    /// Rows whose values could not be read, such as a size stored with a
    /// fraction. They are skipped rather than stopping the upgrade; a file
    /// at a planned path is still adopted after hashing.
    pub(crate) unreadable: u64,
}

/// Build and validate new state from `legacy` when `target` does not exist
/// yet. Returns `None` when there is nothing to upgrade.
// CONTRACT: UPGRADE_KEEPS_SAVED_COPIES
// Every copy the previous state recorded whose file is still in place is
// carried over, so the first cycle after an upgrade takes it over without
// downloading it again or changing the file.
pub(crate) async fn prepare(
    legacy: &Path,
    target: &Path,
    owner: &AccountOwner,
    directory: &Path,
) -> anyhow::Result<Option<ImportReport>> {
    if exists(target).await? || !exists(legacy).await? {
        return Ok(None);
    }
    let (legacy, owner_check, folder) =
        (legacy.to_path_buf(), owner.clone(), directory.to_path_buf());
    let legacy_for_read = legacy.clone();
    let (copies, mut report, provider) = tokio::task::spawn_blocking(move || {
        let conn = open_verified_read_only(&legacy_for_read, &owner_check)?;
        let provider: String =
            conn.query_row("SELECT provider_key FROM account_owner", [], |row| {
                row.get(0)
            })?;
        let (copies, report) = read_copies(&conn, &folder)?;
        anyhow::Ok((copies, report, provider))
    })
    .await??;

    let building = building_path(target);
    remove_sqlite_files(&building).await?;
    let state = State::open(&building).await?;
    super::access::bind(&state, owner.key(), Some(&provider)).await?;
    report.imported = state.insert_imported(copies).await?;
    crate::kill_point::reached("upgrade-copies-carried");
    state.set_kv(LEGACY_KEY, &legacy.to_string_lossy()).await?;
    // CONTRACT: DOWNLOAD_FOLDER_MUST_HOLD_SAVED_COPIES
    // The carried-over paths are relative to this folder. Recording it lets
    // the first cycle stop when the folder looks unmounted, instead of
    // downloading the library into an empty mount point and then removing
    // the previous state after a full listing.
    state
        .set_kv(super::DIRECTORY_KEY, &directory.to_string_lossy())
        .await?;
    state.validate().await?;
    state.close().await?;
    crate::kill_point::reached("upgrade-built-before-installed");
    tokio::fs::rename(&building, target)
        .await
        .with_context(|| format!("Could not install upgraded state at {}", target.display()))?;
    crate::fs_util::fsync_parent_dir_async(target).await?;
    Ok(Some(report))
}

/// How many corrected sizes [`settle_sizes`] saves at once, so a stopped run
/// repeats little.
const SIZE_BATCH: usize = 256;

/// Correct the recorded size of each carried-over copy whose file has
/// another one but still holds the recorded bytes. The old state recorded
/// the size iCloud gave, also for a copy it then wrote metadata into, and
/// everything after this tells an unchanged file by its size. Only a file
/// whose size differs is read. Run before planning, and not by the import:
/// `kei status` may start that.
///
/// Returns the photos, as the copies name them, whose file kei could not
/// check: they must wait, or kei would download them again beside the file.
/// `None` when shutdown stopped the check: nothing may be planned then, for
/// the same reason.
pub(super) async fn settle_sizes(
    state: &State,
    directory: &Path,
    concurrency: usize,
    cancel: &CancellationToken,
) -> anyhow::Result<Option<HashSet<String>>> {
    let copies = state.list_imported().await?;
    let (total, mut checked) = (copies.len(), 0_usize);
    let mut sizes = Vec::new();
    let mut unreadable = HashSet::new();
    let mut example = None;
    let mut progress = super::progress::Progress::start();
    let mut checks = futures_util::stream::iter(copies)
        .take_while(|_| std::future::ready(!cancel.is_cancelled()))
        .map(|copy| async move {
            let size = tokio::select! {
                () = cancel.cancelled() => Ok(None),
                size = rewritten_size(directory, &copy) => size,
            };
            (copy, size)
        })
        .buffer_unordered(concurrency.max(1));
    while let Some((copy, size)) = checks.next().await {
        checked += 1;
        match size {
            Ok(Some(size)) => sizes.push((copy.path, size)),
            Ok(None) => {}
            Err(error) => {
                example.get_or_insert((copy.path, error));
                unreadable.insert(copy.master);
            }
        }
        if sizes.len() >= SIZE_BATCH {
            state.set_imported_sizes(std::mem::take(&mut sizes)).await?;
        }
        if progress.due() {
            tracing::info!(
                checked,
                total,
                "Checking the photos an earlier version of kei saved"
            );
        }
    }
    drop(checks);
    state.set_imported_sizes(sizes).await?;
    if cancel.is_cancelled() {
        return Ok(None);
    }
    if let Some((path, error)) = example {
        tracing::warn!(
            photos = unreadable.len(),
            example = %path,
            error = %format!("{error:#}"),
            "kei could not read some photos an earlier version of kei saved, so they wait. \
             Check that kei can read them. kei tries again next sync."
        );
    }
    Ok(Some(unreadable))
}

/// The size of `copy`'s file when it is not the recorded one and the file
/// holds the recorded bytes.
async fn rewritten_size(directory: &Path, copy: &ImportedCopy) -> anyhow::Result<Option<u64>> {
    let Some(recorded) = &copy.sha256 else {
        return Ok(None);
    };
    let path = directory.join(&copy.path);
    match tokio::fs::symlink_metadata(&path).await {
        Ok(meta) if meta.is_file() && meta.len() != copy.size => {}
        Ok(_) => return Ok(None),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    }
    let hashed = crate::download::core_io::hash_file(&path).await?;
    Ok(hashed
        .filter(|(_, sha256)| sha256 == recorded)
        .map(|(size, _)| size))
}

/// What finishing the upgrade removed and left behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Finished {
    /// The previous release's state file was removed.
    pub(crate) removed_previous: bool,
    /// Bytes of the old state file, its companions and backups.
    pub(crate) freed: u64,
    /// Files the previous release saved, or that `kei reset state` carried
    /// over, that no copy took over. They stay on disk, and `kei status`
    /// lists them until they are dismissed.
    pub(crate) leftovers: u64,
}

/// Whether `report` is a cycle the upgrade cleanup may follow: every zone
/// listed to the end without error, outside indexing, and the cycle neither
/// stopped nor was interrupted. A cycle that stopped because the download
/// folder went away would find none of the carried-over files and lose the
/// list of leftovers.
// CONTRACT: UPGRADE_CLEANUP_REQUIRES_VALIDATED_STATE
pub(crate) fn cycle_allows_cleanup(report: &super::CycleReport) -> bool {
    !report.interrupted
        && report.stopped.is_none()
        && report
            .zones
            .iter()
            .all(|zone| zone.listed_to_end() && !zone.indexing)
}

/// After a cycle that listed every zone completely, delete the old state
/// file, its companions and its schema backups, and record which of the
/// carried-over copies nothing took over. A copy whose photo still waits to
/// be planned in one of `zones`, the selected libraries, stays carried over
/// for a later cycle. Returns `None` when no cleanup was pending, or when
/// the download folder now looks unmounted: then nothing changes and a
/// later cycle tries again.
// CONTRACT: UPGRADE_CLEANUP_REQUIRES_VALIDATED_STATE
// The caller runs this only after a cycle that [`cycle_allows_cleanup`]
// accepts; the new state was integrity-checked before it was used.
pub(crate) async fn finish(
    state: &State,
    directory: &Path,
    zones: &[String],
) -> anyhow::Result<Option<Finished>> {
    let legacy = state.get_kv(LEGACY_KEY).await?.map(PathBuf::from);
    let reset = state.get_kv(RESET_KEY).await?.is_some();
    let retirable = state.retirable_imported(zones.to_vec()).await?;
    if legacy.is_none() && !reset && retirable.is_empty() {
        return Ok(None);
    }
    // The folder may have gone away since the cycle checked it. Missing
    // files would then all be forgotten instead of listed as leftovers.
    if let Some(problem) = super::unmounted_folder_before_cleanup(state, directory).await? {
        tracing::warn!("{problem}");
        return Ok(None);
    }
    let mut freed = 0;
    if let Some(legacy) = &legacy {
        freed += remove_sqlite_files(legacy).await?;
        freed += remove_backups(legacy).await?;
        crate::kill_point::reached("upgrade-previous-removed");
    }
    // Only a file still there is worth reporting; a missing one has nothing
    // to clean up.
    let mut retired = Vec::with_capacity(retirable.len());
    for path in retirable {
        let on_disk = matches!(
            tokio::fs::symlink_metadata(directory.join(&path)).await,
            Ok(meta) if meta.is_file()
        );
        retired.push((path, on_disk));
    }
    let leftovers = state.retire_imported(retired).await?;
    state.delete_kv(LEGACY_KEY).await?;
    state.delete_kv(RESET_KEY).await?;
    Ok(Some(Finished {
        removed_previous: legacy.is_some(),
        freed,
        leftovers,
    }))
}

/// What `kei reset state` kept for the next sync.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResetReport {
    /// Copies handed to the new state. The next sync takes over each one
    /// still in its photo's planned folder, as after an upgrade.
    pub(crate) carried: u64,
    /// Copies of photos deleted in iCloud, kept on record with their photos.
    pub(crate) deleted: u64,
    /// Files already listed as leftovers, still listed.
    pub(crate) leftovers: u64,
}

/// How many copies of deleted photos a reset hands over at once: their
/// photos' records are held in memory meanwhile.
const DELETED_BATCH: usize = 256;

/// Start the account's state over, keeping the record of saved copies
/// (#1168).
///
/// Everything else iCloud reported, every saved position and every album
/// folder is forgotten, so the next sync lists every library again. The
/// copies kei recorded, and the leftover list, go into the new state as
/// carried-over copies, the way an upgrade hands over the previous
/// release's. The next sync takes over a copy still in its photo's planned
/// folder whatever its name, and after a cycle that lists every zone, the
/// rest are listed as leftovers.
///
/// A copy whose photo kei recorded as deleted is not carried over that way.
/// Its row and its photo's records go into the new state as they are, so it
/// stays in the catalog also when iCloud no longer lists the photo (#1479).
///
/// Each saved copy is carried with the size of its file in the download
/// folder (`directory`, or the one the last sync recorded), since a
/// metadata write changes it; one whose file is gone is not carried. A
/// publication kei did not get to record is settled first. A previous release's state is read first when it is
/// the only state; that needs `directory`, and without it nothing is
/// changed.
///
/// The new state is built and checked under its own name, then renamed
/// over the current file. Until that rename the current state is unchanged.
/// The account lock is held throughout, so this refuses while a sync runs.
pub(crate) async fn reset(
    location: &super::access::Location,
    owner: &AccountOwner,
    directory: Option<&Path>,
    lock: super::access::AccountLock<'_>,
) -> anyhow::Result<ResetReport> {
    // CONTRACT: RESTART_RESUMES_OWED_WORK
    // The reset replaces the state file and removes its log, so it holds the
    // account lock throughout and refuses while a sync holds it. A sync
    // waiting between watch cycles has closed the state before letting the
    // lock go, and opens the reset state when it takes the lock back.
    let _guard = lock.take().await?;
    super::access::check_existing(location, owner).await?;
    if !location.current_exists() {
        if !exists(&location.legacy).await? {
            return Ok(ResetReport::default());
        }
        let directory = directory.context(PREVIOUS_NEEDS_DIRECTORY)?;
        super::access::upgrade(location, owner, directory).await?;
    }

    let old = State::open(&location.current).await?;
    super::access::check(&old, owner).await?;
    let provider = super::access::bound_provider(&old).await?;
    let recorded_directory = super::recorded_directory(&old).await?;
    let folder = directory
        .map(Path::to_path_buf)
        .or(recorded_directory.clone());
    if let Some(folder) = &folder {
        // CONTRACT: DOWNLOAD_FOLDER_MUST_HOLD_SAVED_COPIES
        // A copy whose file is not found is not carried, so a folder that
        // looks unmounted would lose the record of every saved copy, and
        // the next sync would download the library again. Nothing has been
        // changed yet.
        if let Some(problem) = super::unmounted_folder_before_reset(&old, folder).await? {
            old.close().await?;
            anyhow::bail!(problem);
        }
        settle_receipts(&old, folder).await?;
    }
    let mut copies = old.saved_copies().await?;
    if let Some(folder) = &folder {
        let mut present = Vec::with_capacity(copies.len());
        for mut copy in copies {
            match tokio::fs::symlink_metadata(folder.join(&copy.path)).await {
                Ok(meta) if meta.is_file() => {
                    copy.size = meta.len();
                    present.push(copy);
                }
                // A copy whose file is gone has nothing to take over or list,
                // and carrying it would keep its path from a new copy.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => present.push(copy),
            }
        }
        copies = present;
    }
    // iCloud never lists a photo again once it removed it for good, so
    // nothing would take over the copy of a deleted photo, which can be its
    // last one (#1479). Such copies keep their rows and their photos' records.
    // Only a deletion kei recorded counts, never absence.
    let deletions = old.read_catalog(|catalog| catalog.deletions()).await?;
    let (of_deleted, mut copies): (Vec<_>, Vec<_>) = copies
        .into_iter()
        .partition(|copy| deletions.of_row(&copy.zone, &copy.master).is_some());
    // A saved copy comes first: its path cannot also be a carried-over one,
    // and the insert keeps the first copy of a path.
    copies.extend(old.list_imported().await?);
    let leftovers = old.leftover_records().await?;
    // An upgrade still waiting for its first full listing leaves the
    // previous release's schema backups for that listing to remove.
    let legacy_pending = old.get_kv(LEGACY_KEY).await?;

    let building = resetting_path(&location.current);
    remove_sqlite_files(&building).await?;
    let state = State::open(&building).await?;
    super::access::bind(&state, owner.key(), provider.as_deref()).await?;
    let mut deleted = 0;
    for batch in of_deleted.chunks(DELETED_BATCH) {
        let paths = batch.iter().map(|copy| copy.path.clone()).collect();
        let photos = old.deleted_photos(paths).await?;
        deleted += state.insert_deleted_photos(photos).await?;
    }
    old.close().await?;
    let carried = state.insert_imported(copies).await?;
    let leftovers = state.insert_leftovers(leftovers).await?;
    if let Some(recorded) = recorded_directory {
        state
            .set_kv(super::DIRECTORY_KEY, &recorded.to_string_lossy())
            .await?;
    }
    if let Some(legacy) = legacy_pending {
        state.set_kv(LEGACY_KEY, &legacy).await?;
    }
    if carried > 0 {
        state.set_kv(RESET_KEY, "1").await?;
    }
    state.validate().await?;
    state.close().await?;
    crate::kill_point::reached("reset-built-before-installed");

    // CONTRACT: UPGRADE_CLEANUP_REQUIRES_VALIDATED_STATE
    // The reset removes the previous release's state file, as asked, once the
    // new state passed its integrity check. Its schema backups wait for the
    // first cycle that lists every zone, through `LEGACY_KEY`.
    // Closing folded the current state's log into its file, so only the file
    // is left to replace. A stale log beside it would be read as the new
    // file's, so the companions go first.
    remove_sqlite_files(&location.legacy).await?;
    remove_companions(&location.current).await?;
    crate::kill_point::reached("reset-previous-removed");
    tokio::fs::rename(&building, &location.current)
        .await
        .with_context(|| {
            format!(
                "Could not install reset state at {}",
                location.current.display()
            )
        })?;
    crate::fs_util::fsync_parent_dir_async(&location.current).await?;
    Ok(ResetReport {
        carried,
        deleted,
        leftovers,
    })
}

/// Why a reset of a previous release's state needs the download folder.
pub(crate) const PREVIOUS_NEEDS_DIRECTORY: &str = "Set [download].directory in the config file \
     so kei can keep the previous release's list of saved files. The state was not changed.";

/// Settle each replacement a stop interrupted, as a sync would. An old
/// version moved aside goes back when nothing took its place, so the copy is
/// carried over instead of forgotten. A copy whose file holds its receipt's
/// bytes takes them as its recorded bytes; any other copy keeps its record.
///
/// A metadata rewrite's temporary file is left alone: the new state does not
/// carry its receipt, so the file stays beside the photo.
async fn settle_receipts(state: &State, directory: &Path) -> anyhow::Result<()> {
    for (id, path, receipt, recorded) in state.receipts().await? {
        let copy = directory.join(&path);
        if let Err(error) =
            crate::download::core_io::recover_replacement(directory, &copy, recorded.as_deref())
                .await
        {
            tracing::warn!(path = %path, error = %format!("{error:#}"), "kei was stopped while replacing this file, and could not check it before the reset. If the file is missing, its previous version may be beside it, in a hidden file whose name starts with .kei-moved-aside-");
        }
        if let Ok(Some((_, sha256))) = crate::download::core_io::hash_file(&copy).await
            && sha256 == receipt
        {
            state.accept_pending(id).await?;
        }
    }
    Ok(())
}

fn resetting_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".resetting");
    PathBuf::from(name)
}

/// Remove a SQLite file's `-wal`, `-shm` and `-journal` companions.
async fn remove_companions(path: &Path) -> anyhow::Result<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let file = PathBuf::from(name);
        match tokio::fs::symlink_metadata(&file).await {
            Ok(meta) if meta.is_file() => tokio::fs::remove_file(&file).await?,
            Ok(_) => anyhow::bail!("{} is not a file, so kei kept it", file.display()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// The files the upgrade left over that are still on disk under
/// `directory`. Without a directory the recorded list is returned as is.
pub(crate) async fn leftovers_on_disk(
    state: &State,
    directory: Option<&Path>,
) -> anyhow::Result<Vec<super::state::Leftover>> {
    let leftovers = state.list_leftovers().await?;
    let Some(directory) = directory else {
        return Ok(leftovers);
    };
    let mut present = Vec::with_capacity(leftovers.len());
    for leftover in leftovers {
        if matches!(
            tokio::fs::symlink_metadata(directory.join(&leftover.path)).await,
            Ok(meta) if meta.is_file()
        ) {
            present.push(leftover);
        }
    }
    Ok(present)
}

fn building_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".importing");
    PathBuf::from(name)
}

/// Remove a SQLite file and its companions; returns the bytes removed.
pub(crate) async fn remove_sqlite_files(path: &Path) -> anyhow::Result<u64> {
    let mut freed = 0;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let file = PathBuf::from(name);
        match tokio::fs::symlink_metadata(&file).await {
            Ok(meta) if meta.is_file() => {
                tokio::fs::remove_file(&file).await?;
                freed += meta.len();
            }
            Ok(_) => anyhow::bail!("{} is not a file, so kei kept it", file.display()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(freed)
}

/// Remove schema backup bundles whose manifest names `legacy`. Bundles for
/// other databases, or with unexpected contents, are left alone.
async fn remove_backups(legacy: &Path) -> anyhow::Result<u64> {
    let Some(parent) = legacy.parent() else {
        return Ok(0);
    };
    let original = std::path::absolute(legacy)?.display().to_string();
    let mut freed = 0;
    let mut entries = match tokio::fs::read_dir(parent).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(BUNDLE_PREFIX) || !entry.file_type().await?.is_dir()
        {
            continue;
        }
        let bundle = entry.path();
        let manifest = match tokio::fs::read(bundle.join("manifest.json")).await {
            Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes).ok(),
            Err(_) => None,
        };
        let Some(manifest) = manifest else {
            continue;
        };
        if manifest
            .get("database_path_display")
            .and_then(serde_json::Value::as_str)
            != Some(original.as_str())
        {
            continue;
        }
        let mut removed = 0;
        for member in BUNDLE_MEMBERS {
            let file = bundle.join(member);
            if let Ok(meta) = tokio::fs::symlink_metadata(&file).await
                && meta.is_file()
            {
                tokio::fs::remove_file(&file).await?;
                removed += meta.len();
            }
        }
        // Anything else in the bundle keeps it in place.
        if tokio::fs::remove_dir(&bundle).await.is_ok() {
            crate::fs_util::fsync_parent_dir_async_best_effort(&bundle).await;
        }
        freed += removed;
    }
    Ok(freed)
}

async fn exists(path: &Path) -> anyhow::Result<bool> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Every verified local copy the old state recorded inside the download
/// directory, counting those whose file is gone or changed size.
fn read_copies(
    conn: &Connection,
    directory: &Path,
) -> anyhow::Result<(Vec<ImportedCopy>, ImportReport)> {
    let mut rows = Vec::new();
    let mut unreadable = 0;
    if has_columns(
        conn,
        "assets",
        &[
            "id",
            "version_size",
            "local_path",
            "size_bytes",
            "checksum",
            "status",
        ],
    )? {
        let library = if has_columns(conn, "assets", &["library"])? {
            "library"
        } else {
            "'PrimarySync'"
        };
        let local = if has_columns(conn, "assets", &["local_checksum"])? {
            "local_checksum"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT {library}, id, version_size, local_path, size_bytes, {local}, checksum, NULL FROM assets
             WHERE status = 'downloaded' AND local_path IS NOT NULL"
        );
        collect(conn, &sql, &mut rows, &mut unreadable)?;
        let joined = if library == "library" {
            "a.library"
        } else {
            library
        };
        if has_columns(
            conn,
            "asset_metadata_paths",
            &[
                "library",
                "id",
                "version_size",
                "local_path",
                "local_checksum",
                "provider_checksum",
            ],
        )? {
            // Only `source_checksum` proves the bytes kei downloaded; older
            // `download_checksum` values may come from rewritten bytes.
            let source = if has_columns(conn, "asset_metadata_paths", &["source_checksum"])? {
                "p.source_checksum"
            } else {
                "NULL"
            };
            collect(
                conn,
                &format!(
                    "SELECT p.library, p.id, p.version_size, p.local_path, a.size_bytes, p.local_checksum, p.provider_checksum, {source}
                     FROM asset_metadata_paths p JOIN assets a
                       ON a.id = p.id AND a.version_size = p.version_size AND {joined} = p.library
                     WHERE a.status = 'downloaded'"
                ),
                &mut rows,
                &mut unreadable,
            )?;
        }
    }
    if has_columns(
        conn,
        "provider_active_destinations",
        &[
            "library",
            "version_size",
            "path",
            "size_bytes",
            "local_checksum",
            "checksum",
            "verified_media",
        ],
    )? {
        let source = if has_columns(conn, "provider_active_destinations", &["source_checksum"])? {
            "source_checksum"
        } else {
            "NULL"
        };
        // `asset_id` is the identity the other tables key copies by: the
        // photo's asset record name, or a legacy master record name.
        let identity = if has_columns(conn, "provider_active_destinations", &["asset_id"])? {
            "asset_id"
        } else if has_columns(conn, "provider_active_destinations", &["master"])? {
            "master"
        } else {
            "NULL"
        };
        let mut destinations = Vec::new();
        collect(
            conn,
            &format!(
                "SELECT library, {identity}, version_size, path, size_bytes, local_checksum, checksum, {source}
                 FROM provider_active_destinations WHERE verified_media = 1"
            ),
            &mut destinations,
            &mut unreadable,
        )?;
        for mut row in destinations {
            match destination_path(&row.3) {
                Some(path) => {
                    row.3 = path;
                    rows.push(row);
                }
                None => unreadable += 1,
            }
        }
    }

    let mut report = ImportReport {
        recorded: u64::try_from(rows.len())? + unreadable,
        unreadable,
        ..ImportReport::default()
    };
    // Group the records by path, keeping the order they were read in.
    let mut order = Vec::new();
    let mut by_path: std::collections::HashMap<String, Vec<ImportedCopy>> =
        std::collections::HashMap::new();
    for (zone, master, rendition, path, size, sha256, checksum, source) in rows {
        let absolute = if Path::new(&path).is_absolute() {
            PathBuf::from(&path)
        } else {
            directory.join(&path)
        };
        let Some(relative) = relative_to(directory, &absolute) else {
            report.outside += 1;
            continue;
        };
        let Ok(size) = u64::try_from(size) else {
            report.unreadable += 1;
            continue;
        };
        let copy = ImportedCopy {
            path: relative.clone(),
            zone,
            master,
            rendition,
            size,
            sha256: sha256.filter(|hash| crate::download::core_io::parse_sha256(hash).is_some()),
            checksum,
            source_sha: source
                .filter(|hash| crate::download::core_io::parse_sha256(hash).is_some()),
            meta_fields: None,
            meta_hash: None,
            // The previous release wrote or adopted these copies itself.
            may_replace: true,
        };
        by_path
            .entry(relative.clone())
            .or_insert_with(|| {
                order.push(relative);
                Vec::new()
            })
            .push(copy);
    }

    let mut copies = Vec::new();
    for relative in order {
        let Some(claims) = by_path.remove(&relative) else {
            continue;
        };
        let absolute = directory.join(&relative);
        let Some(copy) = owner_of(&absolute, claims, &mut report) else {
            continue;
        };
        // Kept either way: the planner takes over only a file with the
        // recorded size, once [`settle_sizes`] corrected it, and verify
        // reports the rest.
        match std::fs::symlink_metadata(&absolute) {
            Ok(meta) if meta.is_file() && meta.len() == copy.size => {}
            _ => report.changed_on_disk += 1,
        }
        copies.push(copy);
    }
    Ok((copies, report))
}

/// The one recorded copy that owns a path. Records of the same photo and
/// rendition from several tables are duplicates; the first is kept. When
/// the old state gave the path to more than one photo, the file is hashed
/// and only a record whose SHA-256 matches keeps it. A stale record must not
/// mark its photo saved with another photo's file; a dropped photo is
/// downloaded again instead.
fn owner_of(
    absolute: &Path,
    claims: Vec<ImportedCopy>,
    report: &mut ImportReport,
) -> Option<ImportedCopy> {
    let identity = |copy: &ImportedCopy| {
        (
            copy.zone.clone(),
            copy.master.clone(),
            copy.rendition.clone(),
        )
    };
    let first = identity(claims.first()?);
    if claims.iter().all(|copy| identity(copy) == first) {
        report.duplicates += u64::try_from(claims.len() - 1).unwrap_or(u64::MAX);
        // Another record of the same copy may prove what the first does not.
        let proof = claims
            .iter()
            .find(|copy| copy.source_sha.is_some() && copy.source_sha == copy.sha256)
            .map(|copy| (copy.sha256.clone(), copy.source_sha.clone()));
        let mut kept = claims.into_iter().next()?;
        if let Some((sha256, source)) = proof
            && (kept.sha256.is_none() || kept.sha256 == sha256)
        {
            kept.sha256 = sha256;
            kept.source_sha = source;
        }
        return Some(kept);
    }
    let actual = legacy_copy_sha256(absolute);
    let mut owner = None;
    for copy in claims {
        if owner.is_none() && actual.is_some() && copy.sha256 == actual {
            owner = Some(copy);
        } else if owner
            .as_ref()
            .is_some_and(|kept: &ImportedCopy| identity(kept) == identity(&copy))
        {
            report.duplicates += 1;
        } else {
            report.ambiguous += 1;
        }
    }
    owner
}

/// SHA-256 of a regular file as lowercase hex, or `None` when it cannot be
/// read. Unlike `core_io::hash_file`, it runs on the blocking upgrade thread
/// and treats any read problem as "no proof".
fn legacy_copy_sha256(path: &Path) -> Option<String> {
    use sha2::Digest;
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut file = crate::fs_util::open_regular_for_reading(path).ok()?;
    let mut hasher = sha2::Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    Some(format!("{:x}", hasher.finalize()))
}

/// A destination path as the previous engine stored it: JSON naming the
/// path's encoding, such as `{"encoding":"utf8","path":"/photos/a.jpg"}`.
/// Older rows hold the plain path. A path that is not valid Unicode cannot
/// be carried over.
pub(super) fn destination_path(stored: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    #[serde(tag = "encoding", content = "path", rename_all = "snake_case")]
    enum Stored {
        Utf8(String),
        UnixBytes(Vec<u8>),
        WindowsUnits(Vec<u16>),
    }
    if !stored.starts_with('{') {
        return Some(stored.to_owned());
    }
    match serde_json::from_str(stored).ok()? {
        Stored::Utf8(path) => Some(path),
        Stored::UnixBytes(bytes) => String::from_utf8(bytes).ok(),
        Stored::WindowsUnits(units) => String::from_utf16(&units).ok(),
    }
}

type Row = (
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    String,
    Option<String>,
);

/// Append the rows `sql` returns. A row whose values do not decode is
/// counted in `unreadable` and skipped.
fn collect(
    conn: &Connection,
    sql: &str,
    rows: &mut Vec<Row>,
    unreadable: &mut u64,
) -> anyhow::Result<()> {
    let mut stmt = conn.prepare(sql)?;
    let found = stmt.query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
            row.get(6)?,
            row.get(7)?,
        ))
    })?;
    for row in found {
        match row {
            Ok(row) => rows.push(row),
            Err(
                rusqlite::Error::InvalidColumnType(..)
                | rusqlite::Error::IntegralValueOutOfRange(..)
                | rusqlite::Error::FromSqlConversionFailure(..),
            ) => *unreadable += 1,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn has_columns(conn: &Connection, table: &str, columns: &[&str]) -> anyhow::Result<bool> {
    let exists: Option<String> = conn
        .query_row(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name = ?1",
            [table],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(false);
    }
    let mut stmt = conn.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
    let present: Vec<String> = stmt
        .query_map([], |row| row.get(1))?
        .collect::<Result<_, _>>()?;
    Ok(columns
        .iter()
        .all(|column| present.iter().any(|name| name == column)))
}

fn relative_to(directory: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(directory).ok()?;
    let parts = relative
        .components()
        .map(|part| match part {
            std::path::Component::Normal(part) => part.to_str().map(ToOwned::to_owned),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}
