//! Opt-in full-folder content matching and adoption, verified offline against
//! iCloud's `fileChecksum`.
//!
//! Used by `kei import-existing --match-content` (online or `--offline`) to
//! recognize existing local files anywhere below `[download].directory` by
//! their bytes, regardless of filename or folder layout, without moving,
//! renaming, copying or deleting files.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::download::core_io::{self, ConfinedFileHash};
use crate::download::file::IcloudChecksum;
use crate::download::paths;

use super::CoreConfig;
use super::progress::Progress;
use super::state::{ContentCandidateRow, PathKeyOwner, State};

/// Number of pending copies fetched per keyset page from the state database.
const PAGE_SIZE: usize = 256;

/// A pending copy verified against an existing local file by iCloud's checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MatchedCopy {
    /// The path kei originally planned for the copy.
    pub(crate) planned: String,
    /// The existing local file that matched iCloud's checksum.
    pub(crate) candidate: String,
    pub(crate) size: u64,
    /// Whether the copy was in `failed` state rather than `pending` before adoption.
    pub(crate) was_failed: bool,
}

/// A pending copy that matched more than one untracked local file with
/// identical bytes. Left pending so kei never guesses or deletes duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AmbiguousMatch {
    pub(crate) planned: String,
    pub(crate) candidates: Vec<String>,
}

/// Outcome of a checksum-verified candidate adoption pass over pending copies.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct MatchReport {
    /// Verified matches (adopted unless `dry_run`).
    pub(crate) matched: Vec<MatchedCopy>,
    /// Total bytes across `matched`.
    pub(crate) matched_bytes: u64,
    /// Additional wanted copies (such as a photo in multiple albums) that
    /// matched a single local file adopted for another copy, left pending.
    pub(crate) extra_copies: u64,
    /// Copies that matched two or more byte-identical untracked local files.
    pub(crate) ambiguous: Vec<AmbiguousMatch>,
    /// Copies with untracked size-matched files where none matched iCloud's checksum.
    pub(crate) mismatched: u64,
    /// Copies whose iCloud checksum has an unrecognized format (fail closed).
    pub(crate) unverifiable: u64,
    /// Unmatched copies whose same-size candidate files were already recorded elsewhere.
    pub(crate) already_tracked: u64,
    /// Candidate folders or files that could not be read or were refused as links.
    pub(crate) unreadable: u64,
    /// Stopped early because cancellation was requested.
    pub(crate) interrupted: bool,
}

#[cfg(test)]
impl MatchReport {
    /// Number of verified matches that were in `pending` state (excluding `failed` rows).
    pub(crate) fn matched_pending(&self) -> usize {
        self.matched.iter().filter(|m| !m.was_failed).count()
    }
}

/// Verify that `directory` matches the recorded download folder in `state` and
/// does not look unmounted or emptied.
pub(super) async fn check_import_folder(state: &State, directory: &Path) -> anyhow::Result<()> {
    if let Some(recorded) = state
        .get_kv(super::DIRECTORY_KEY)
        .await?
        .filter(|dir| !dir.is_empty())
        && !super::same_directory(Some(&recorded), directory)
    {
        anyhow::bail!(
            "The state database tracks {}, but [download].directory is set to {}. Point [download].directory at the recorded folder, or run `kei sync` or `kei reconcile` to handle the folder change first.",
            recorded,
            directory.display()
        );
    }
    if let Some(problem) = super::unmounted_folder(state, directory).await? {
        anyhow::bail!("{problem}");
    }
    Ok(())
}

/// Check that `dir` below `root` is reachable with no symlink or Windows
/// junction traversal (`PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER`), flattening the
/// blocking-task result so filesystem rejections can never be dropped.
pub(super) async fn check_confined_folder(root: &Path, dir: &Path) -> std::io::Result<()> {
    let root = root.to_path_buf();
    let probe = dir.join("probe");
    crate::fs_util::run_blocking(move || {
        crate::fs_util::refuse_linked_folders(&root, &probe, "read")
    })
    .await?
}

/// Whether `name` is a temporary, staging, probe, or moved-aside file written
/// by kei itself. Such files are never adopted as permanent photos.
pub(super) fn is_kei_internal_file(name: &str, temp_suffix: &str) -> bool {
    name.ends_with(".kei-tmp")
        || name.ends_with(".kei-part")
        || (!temp_suffix.is_empty() && name.ends_with(temp_suffix))
        || name.starts_with(".kei-moved-aside-")
        || name.starts_with(".kei-publish-probe-")
        || name.starts_with("kei-metadata-")
        || name.starts_with(".kei-metadata-")
        || (name.starts_with("kei-v1-")
            && (name.ends_with(".repair-backup") || name.ends_with(".repair-backup-1")))
}

/// Whether a subdirectory name should be skipped during recursive scans
/// (Synology metadata/thumbnail folders and kei's legacy replacement journals).
fn is_skipped_scan_dir(name: &str) -> bool {
    name == "@eaDir" || name.starts_with(".kei-replace-")
}

/// An on-disk file whose size matched at least one wanted pending copy.
#[derive(Debug, Clone)]
struct DiskCandidate {
    rel_path: String,
    /// `Some(id)` when this file's folded `path_key` is held solely by one
    /// unmaterialized pending/failed row `id`; `None` when completely untracked.
    owner_row: Option<i64>,
}

/// Scan `config.directory` recursively and verify local candidates against
/// pending copies' iCloud checksums for `zones`.
///
/// Only files whose byte length equals that of a wanted pending copy are
/// opened and hashed, and each candidate file is read at most once.
/// When `dry_run` is false, each uniquely verified match updates its pending
/// `files` row in place (`path`, `path_key`, `state = 'done'`, `sha256`,
/// `source_sha`, `may_replace = 1`) without touching any file on disk.
/// When `dry_run` is true, state is never modified.
// CONTRACT: CONTENT_ADOPTION_REQUIRES_ICLOUD_CHECKSUM
// A pending copy is adopted at an existing path anywhere below the download
// folder only when the file is a regular file reached with no symlink or
// junction traversal, is not a kei internal temporary or staging file, is
// listed under its exact spelling, has an untracked folded path key (or one
// held solely by that unmaterialized row), matches the expected byte length,
// and hashes to the copy's parsed `0x01` iCloud `fileChecksum` uniquely.
// Unknown checksum formats, mismatched bytes, and two or more byte-identical
// matching files fail closed and leave copies pending. When one verified file
// matches several wanted copies, kei adopts it for the closest matching copy
// and leaves the rest pending.
pub(crate) async fn match_by_content(
    state: &State,
    config: &CoreConfig,
    zones: &[String],
    dry_run: bool,
    cancel: &CancellationToken,
) -> anyhow::Result<MatchReport> {
    check_import_folder(state, &config.directory).await?;

    let mut wanted_by_size: BTreeMap<u64, BTreeMap<IcloudChecksum, Vec<ContentCandidateRow>>> =
        BTreeMap::new();
    let mut unverifiable_by_size: HashMap<u64, Vec<i64>> = HashMap::new();
    let mut eligible_row_ids: HashSet<i64> = HashSet::new();
    let mut total_rows = 0_u64;

    for zone in zones {
        let mut after_id = 0_i64;
        loop {
            let page = state
                .pending_content_candidates_page(zone, after_id, PAGE_SIZE)
                .await?;
            if page.is_empty() {
                break;
            }
            for row in page {
                after_id = row.id;
                total_rows += 1;
                eligible_row_ids.insert(row.id);
                match IcloudChecksum::parse(&row.checksum) {
                    Some(checksum) => {
                        wanted_by_size
                            .entry(row.size)
                            .or_default()
                            .entry(checksum)
                            .or_default()
                            .push(row);
                    }
                    None => {
                        unverifiable_by_size
                            .entry(row.size)
                            .or_default()
                            .push(row.id);
                    }
                }
            }
        }
    }

    let mut report = MatchReport::default();
    if wanted_by_size.is_empty() && unverifiable_by_size.is_empty() {
        return Ok(report);
    }

    let mut candidates_by_size: HashMap<u64, Vec<DiskCandidate>> = HashMap::new();
    let mut already_tracked_sizes: HashSet<u64> = HashSet::new();
    let mut unverifiable_hit_rows: HashSet<i64> = HashSet::new();

    scan_download_folder(
        state,
        config,
        &wanted_by_size,
        &unverifiable_by_size,
        &eligible_row_ids,
        &mut candidates_by_size,
        &mut already_tracked_sizes,
        &mut unverifiable_hit_rows,
        &mut report,
        cancel,
    )
    .await?;

    report.unverifiable += unverifiable_hit_rows.len() as u64;
    if report.interrupted {
        return Ok(report);
    }

    let mut claimed_keys: HashSet<String> = HashSet::new();
    let mut progress = Progress::start();
    let mut checked = 0_u64;
    let mut hashed_files = 0_u64;

    'sizes: for (size, checksum_groups) in wanted_by_size {
        if cancel.is_cancelled() {
            report.interrupted = true;
            break;
        }
        let mut candidates = candidates_by_size.remove(&size).unwrap_or_default();
        candidates.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));

        if candidates.is_empty() {
            let group_rows: u64 = checksum_groups.values().map(|rows| rows.len() as u64).sum();
            if already_tracked_sizes.contains(&size) {
                report.already_tracked += group_rows;
            }
            checked += group_rows;
            continue;
        }

        let mut hashed_by_checksum: HashMap<
            IcloudChecksum,
            Vec<(DiskCandidate, ConfinedFileHash)>,
        > = HashMap::new();
        let mut hashed_candidates: Vec<(String, Option<i64>)> = Vec::new();
        let mut saw_unreadable = false;

        for cand in candidates {
            if cancel.is_cancelled() {
                report.interrupted = true;
                break 'sizes;
            }
            if progress.due() && (checked > 0 || hashed_files > 0) {
                tracing::info!(
                    checked,
                    total = total_rows,
                    matched = report.matched.len(),
                    "Checking candidate files against iCloud's checksum"
                );
            }
            let full = config.directory.join(&cand.rel_path);
            match core_io::hash_confined_with_icloud_checksum(&config.directory, &full).await {
                Ok(Some(hashed)) if hashed.size == size => {
                    hashed_files += 1;
                    hashed_candidates.push((paths::path_key(&cand.rel_path), cand.owner_row));
                    hashed_by_checksum
                        .entry(hashed.icloud_checksum)
                        .or_default()
                        .push((cand, hashed));
                }
                Ok(Some(_)) => {
                    saw_unreadable = true;
                    report.unreadable += 1;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        path = %cand.rel_path,
                        error = %format!("{error:#}"),
                        "Could not check a candidate file; leaving it untouched"
                    );
                    saw_unreadable = true;
                    report.unreadable += 1;
                }
            }
        }

        // Pass 1: resolve groups with at least one matching candidate so any
        // claimed paths are recorded before classifying unmatched groups.
        let mut unmatched_groups: Vec<(Vec<ContentCandidateRow>, HashSet<i64>, bool)> = Vec::new();
        for (expected_checksum, rows) in checksum_groups {
            if cancel.is_cancelled() {
                report.interrupted = true;
                break 'sizes;
            }
            checked += rows.len() as u64;
            if progress.due() && (checked > 0 || hashed_files > 0) {
                tracing::info!(
                    checked,
                    total = total_rows,
                    matched = report.matched.len(),
                    "Checking candidate files against iCloud's checksum"
                );
            }

            let row_ids: HashSet<i64> = rows.iter().map(|row| row.id).collect();
            let raw_matches = hashed_by_checksum
                .remove(&expected_checksum)
                .unwrap_or_default();
            let mut saw_other_pending_owner = false;
            let mut matching: Vec<(DiskCandidate, ConfinedFileHash)> = Vec::new();
            for (cand, hashed) in raw_matches {
                if let Some(owner_id) = cand.owner_row
                    && !row_ids.contains(&owner_id)
                {
                    saw_other_pending_owner = true;
                    continue;
                }
                matching.push((cand, hashed));
            }

            if matching.is_empty() {
                unmatched_groups.push((rows, row_ids, saw_other_pending_owner));
            } else {
                resolve_matched_group(
                    state,
                    config,
                    rows,
                    matching,
                    dry_run,
                    &mut claimed_keys,
                    &mut report,
                )
                .await?;
            }
        }

        // Pass 2: classify groups that had no matching candidate, excluding
        // files already claimed by another group or owned by another row.
        for (rows, row_ids, saw_other_pending_owner) in unmatched_groups {
            let count = rows.len() as u64;
            let has_unclaimed_eligible = hashed_candidates.iter().any(|(key, owner_row)| {
                let eligible =
                    owner_row.is_none() || owner_row.is_some_and(|id| row_ids.contains(&id));
                eligible && !claimed_keys.contains(key)
            });
            let has_tracked_or_claimed = already_tracked_sizes.contains(&size)
                || saw_other_pending_owner
                || hashed_candidates.iter().any(|(key, owner_row)| {
                    claimed_keys.contains(key) || owner_row.is_some_and(|id| !row_ids.contains(&id))
                });
            if has_tracked_or_claimed {
                report.already_tracked += count;
            }
            if has_unclaimed_eligible && !saw_unreadable {
                report.mismatched += count;
            }
        }
    }

    Ok(report)
}

#[expect(
    clippy::too_many_arguments,
    reason = "shares scan accumulators and size indices across iterative walk without bundling unrelated state"
)]
async fn scan_download_folder(
    state: &State,
    config: &CoreConfig,
    wanted_by_size: &BTreeMap<u64, BTreeMap<IcloudChecksum, Vec<ContentCandidateRow>>>,
    unverifiable_by_size: &HashMap<u64, Vec<i64>>,
    eligible_row_ids: &HashSet<i64>,
    candidates_by_size: &mut HashMap<u64, Vec<DiskCandidate>>,
    already_tracked_sizes: &mut HashSet<u64>,
    unverifiable_hit_rows: &mut HashSet<i64>,
    report: &mut MatchReport,
    cancel: &CancellationToken,
) -> anyhow::Result<()> {
    // Check the download root itself before walking so Windows refuses a
    // linked download folder or linked ancestor rather than listing it.
    check_confined_folder(&config.directory, &config.directory)
        .await
        .map_err(|error| {
            anyhow::anyhow!(
                "Could not open the download folder {}: {error}",
                config.directory.display()
            )
        })?;

    let mut stack = vec![String::new()];
    let mut progress = Progress::start();
    let mut scanned_files = 0_u64;
    let mut size_matches = 0_u64;

    while let Some(rel_dir) = stack.pop() {
        if cancel.is_cancelled() {
            report.interrupted = true;
            return Ok(());
        }
        if progress.due() && scanned_files > 0 {
            tracing::info!(
                scanned_files,
                size_matches,
                "Scanning the download folder for existing files"
            );
        }

        let full_dir = if rel_dir.is_empty() {
            config.directory.clone()
        } else {
            let full = config.directory.join(&rel_dir);
            if let Err(error) = check_confined_folder(&config.directory, &full).await {
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) {
                    continue;
                }
                tracing::warn!(
                    folder = %rel_dir,
                    error = %error,
                    "Skipping a linked or unreadable folder while scanning the download folder"
                );
                report.unreadable += 1;
                continue;
            }
            full
        };

        let mut entries = match tokio::fs::read_dir(&full_dir).await {
            Ok(entries) => entries,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => {
                tracing::warn!(
                    folder = %rel_dir,
                    error = %error,
                    "Could not list a folder while scanning the download folder; skipping it"
                );
                report.unreadable += 1;
                continue;
            }
        };

        let mut subdirs: Vec<String> = Vec::new();
        loop {
            if cancel.is_cancelled() {
                report.interrupted = true;
                return Ok(());
            }
            let entry = match entries.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(
                        folder = %rel_dir,
                        error = %error,
                        "Could not finish listing a folder while scanning the download folder; skipping the rest of it"
                    );
                    report.unreadable += 1;
                    break;
                }
            };
            let Ok(file_type) = entry.file_type().await else {
                report.unreadable += 1;
                continue;
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let rel_path = if rel_dir.is_empty() {
                name.to_owned()
            } else {
                format!("{rel_dir}/{name}")
            };

            if file_type.is_symlink() {
                tracing::warn!(
                    path = %rel_path,
                    "Skipping a linked file or folder while scanning the download folder"
                );
                report.unreadable += 1;
                continue;
            }
            if file_type.is_dir() {
                if !is_skipped_scan_dir(name) {
                    subdirs.push(rel_path);
                }
                continue;
            }
            if !file_type.is_file() || is_kei_internal_file(name, &config.temp_suffix) {
                continue;
            }
            let Ok(meta) = entry.metadata().await else {
                report.unreadable += 1;
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            scanned_files += 1;

            let size = meta.len();
            let wants_verified = wanted_by_size.contains_key(&size);
            let unverifiable_rows = unverifiable_by_size.get(&size);
            if !wants_verified && unverifiable_rows.is_none() {
                continue;
            }

            let key = paths::path_key(&rel_path);
            let owner = state.path_key_owner(&key).await?;
            match owner {
                PathKeyOwner::Taken => {
                    already_tracked_sizes.insert(size);
                }
                PathKeyOwner::PendingRow(owner_id) if !eligible_row_ids.contains(&owner_id) => {
                    already_tracked_sizes.insert(size);
                }
                PathKeyOwner::Free => {
                    if let Some(row_ids) = unverifiable_rows {
                        unverifiable_hit_rows.extend(row_ids.iter().copied());
                    }
                    if wants_verified {
                        size_matches += 1;
                        candidates_by_size
                            .entry(size)
                            .or_default()
                            .push(DiskCandidate {
                                rel_path,
                                owner_row: None,
                            });
                    }
                }
                PathKeyOwner::PendingRow(owner_id) => {
                    if let Some(row_ids) = unverifiable_rows
                        && row_ids.contains(&owner_id)
                    {
                        unverifiable_hit_rows.insert(owner_id);
                    }
                    if wants_verified {
                        size_matches += 1;
                        candidates_by_size
                            .entry(size)
                            .or_default()
                            .push(DiskCandidate {
                                rel_path,
                                owner_row: Some(owner_id),
                            });
                    }
                }
            }
        }

        // Push in reverse lexicographical order so the stack visits folders in
        // ascending lexicographical order.
        subdirs.sort();
        subdirs.reverse();
        stack.extend(subdirs);
    }

    Ok(())
}

async fn resolve_matched_group(
    state: &State,
    config: &CoreConfig,
    mut rows: Vec<ContentCandidateRow>,
    matching: Vec<(DiskCandidate, ConfinedFileHash)>,
    dry_run: bool,
    claimed_keys: &mut HashSet<String>,
    report: &mut MatchReport,
) -> anyhow::Result<()> {
    match matching.len() {
        0 => {}
        1 => {
            let Some((cand, hashed)) = matching.into_iter().next() else {
                return Ok(());
            };
            let total_in_group = rows.len();
            let winner = if let Some(owner_id) = cand.owner_row {
                let Some(pos) = rows.iter().position(|row| row.id == owner_id) else {
                    report.already_tracked += total_in_group as u64;
                    return Ok(());
                };
                rows.swap_remove(pos)
            } else {
                rows.sort_by_key(|row| Reverse(row_affinity_rank(row, &cand.rel_path)));
                let Some(first) = rows.into_iter().next() else {
                    return Ok(());
                };
                first
            };

            let key = paths::path_key(&cand.rel_path);
            if claimed_keys.contains(&key) {
                report.already_tracked += total_in_group as u64;
                return Ok(());
            }

            if dry_run {
                claimed_keys.insert(key);
                report.matched_bytes += winner.size;
                report.matched.push(MatchedCopy {
                    planned: winner.path,
                    candidate: cand.rel_path,
                    size: winner.size,
                    was_failed: winner.was_failed,
                });
                report.extra_copies += total_in_group.saturating_sub(1) as u64;
            } else {
                let full_path = config.directory.join(&cand.rel_path);
                let still_same = core_io::confirm_confined_identity(
                    &config.directory,
                    &full_path,
                    hashed.identity,
                    winner.size,
                )
                .await?;
                if !still_same {
                    report.unreadable += 1;
                    return Ok(());
                }
                if state
                    .adopt_verified_at_path(winner.id, &cand.rel_path, &hashed.sha256)
                    .await?
                {
                    claimed_keys.insert(key);
                    report.matched_bytes += winner.size;
                    report.matched.push(MatchedCopy {
                        planned: winner.path,
                        candidate: cand.rel_path,
                        size: winner.size,
                        was_failed: winner.was_failed,
                    });
                    report.extra_copies += total_in_group.saturating_sub(1) as u64;
                } else {
                    report.already_tracked += total_in_group as u64;
                }
            }
        }
        _ => {
            let candidates: Vec<String> = matching
                .into_iter()
                .map(|(cand, _)| cand.rel_path)
                .collect();
            for row in rows {
                report.ambiguous.push(AmbiguousMatch {
                    planned: row.path,
                    candidates: candidates.clone(),
                });
            }
        }
    }
    Ok(())
}

/// Rank how closely a pending copy's planned location matches a candidate path
/// on disk. Higher tuples win; `Reverse(row.id)` guarantees a deterministic
/// tie-breaker so `--dry-run` and real apply always pick the same row.
fn row_affinity_rank(
    row: &ContentCandidateRow,
    candidate_path: &str,
) -> (bool, bool, usize, bool, bool, Reverse<i64>) {
    let (cand_dir, cand_file) = split_parent_and_name(candidate_path);
    let (plan_dir, plan_file) = split_parent_and_name(&row.path);

    let exact_path = candidate_path == row.path;
    let same_parent_dir = paths::path_key(cand_dir) == paths::path_key(plan_dir);
    let common_prefix = common_dir_prefix_len(cand_dir, plan_dir);
    let same_library = same_library_root(&row.zone, candidate_path);
    let same_filename = paths::path_key(cand_file) == paths::path_key(plan_file);

    (
        exact_path,
        same_parent_dir,
        common_prefix,
        same_library,
        same_filename,
        Reverse(row.id),
    )
}

fn split_parent_and_name(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn common_dir_prefix_len(a: &str, b: &str) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(ca, cb)| paths::path_key(ca) == paths::path_key(cb))
        .count()
}

fn same_library_root(zone: &str, candidate_path: &str) -> bool {
    let Some((first, _)) = candidate_path.split_once('/') else {
        return false;
    };
    let first_key = paths::path_key(first);
    let short = paths::sanitize_path_component(paths::truncate_library_zone(zone));
    let full = paths::sanitize_path_component(zone);
    first_key == paths::path_key(&short) || first_key == paths::path_key(&full)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, zone: &str, path: &str) -> ContentCandidateRow {
        ContentCandidateRow {
            id,
            zone: zone.to_owned(),
            path: path.to_owned(),
            size: 100,
            checksum: String::new(),
            was_failed: false,
        }
    }

    #[test]
    fn affinity_prefers_exact_path_then_folder_prefix_library_filename_then_id() {
        let album_a = row(1, "PrimarySync", "Albums/Family/IMG_0001.JPG");
        let album_b = row(2, "PrimarySync", "Albums/Trip/IMG_0001.JPG");
        assert!(
            row_affinity_rank(&album_b, "Albums/Trip/renamed.jpg")
                > row_affinity_rank(&album_a, "Albums/Trip/renamed.jpg")
        );
        // Folder comparison folds case consistently with path_key.
        assert!(
            row_affinity_rank(&album_b, "albums/trip/renamed.jpg")
                > row_affinity_rank(&album_a, "albums/trip/renamed.jpg")
        );

        let unfiled = row(3, "PrimarySync", "2023/11/14/IMG_0001.JPG");
        assert!(
            row_affinity_rank(&unfiled, "2023/11/15/IMG_0001.JPG")
                > row_affinity_rank(&album_a, "2023/11/15/IMG_0001.JPG")
        );

        let shared_zone = "SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890";
        let primary = row(1, "PrimarySync", "PrimarySync/2023/11/14/IMG_0001.JPG");
        let shared = row(
            2,
            shared_zone,
            "SharedSync-A1B2C3D4/2023/11/14/IMG_0001.JPG",
        );
        let full_uuid_cand = format!("{shared_zone}/old/photo.jpg");
        assert!(
            row_affinity_rank(&shared, &full_uuid_cand)
                > row_affinity_rank(&primary, &full_uuid_cand)
        );

        // When neither folder nor filename distinguishes two rows, lowest id wins.
        assert!(
            row_affinity_rank(&album_a, "unsorted/photo.jpg")
                > row_affinity_rank(&album_b, "unsorted/photo.jpg")
        );
    }

    #[test]
    fn filters_kei_internal_files_and_skipped_dirs() {
        for internal in [
            "IMG_0001.JPG.kei-tmp",
            "IMG_0001.JPG.kei-part",
            ".kei-moved-aside-abcdef",
            ".kei-publish-probe-1-2-3.kei-tmp",
            "kei-metadata-12-34.kei-tmp",
            ".kei-metadata-12-34.kei-tmp",
            "kei-v1-ABC-DEF.kei-part.repair-backup",
            "kei-v1-ABC-DEF.kei-part.repair-backup-1",
            "IMG_0001.JPG.custom-part",
        ] {
            assert!(
                is_kei_internal_file(internal, ".custom-part"),
                "{internal} should be skipped"
            );
        }
        for normal in [
            "IMG_0001.JPG",
            "photo.heic",
            "kei-photo.jpg",
            "vacation.mov",
        ] {
            assert!(
                !is_kei_internal_file(normal, ".kei-part"),
                "{normal} must not be skipped"
            );
        }
        assert!(is_skipped_scan_dir("@eaDir"));
        assert!(is_skipped_scan_dir(".kei-replace-123"));
        assert!(!is_skipped_scan_dir("2023"));
    }
}
