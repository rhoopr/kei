//! Opt-in adjacent-day and same-folder candidate discovery and adoption,
//! verified offline against iCloud's `fileChecksum`.
//!
//! Used by `kei import-existing --match-adjacent-days` (online or `--offline`)
//! to recognize existing local files filed under another calendar day (such as
//! a host-timezone `icloudpd` archive) or under another filename in the same
//! placement folder, without moving, renaming or deleting files and without
//! re-enumerating iCloud.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::download::core_io::{self, ConfinedFileHash};
use crate::download::file::IcloudChecksum;
use crate::download::filter::other_day_dirs_for_time;
use crate::download::paths;
use crate::icloud::photos::asset::f64_to_millis_datetime;
use crate::photo_metadata::AssetMetadata;

use super::CoreConfig;
use super::plan;
use super::progress::Progress;
use super::state::{PendingCandidateRow, State};

/// Number of pending copies fetched per keyset page from the state database.
const PAGE_SIZE: usize = 256;

/// A pending copy verified against an existing local file by iCloud's checksum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AdjacentMatch {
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

/// Outcome of an adjacent-day candidate pass over pending copies.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct AdjacentReport {
    /// Verified matches (adopted unless `dry_run`).
    pub(crate) matched: Vec<AdjacentMatch>,
    /// Total bytes across `matched`.
    pub(crate) matched_bytes: u64,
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

impl AdjacentReport {
    /// Number of verified matches that were in `pending` state (excluding `failed` rows).
    pub(crate) fn matched_pending(&self) -> usize {
        self.matched.iter().filter(|m| !m.was_failed).count()
    }
}

enum DirScan {
    Missing,
    Unreadable,
    Entries(HashMap<u64, Vec<String>>),
}

enum CachedHash {
    Missing,
    Unreadable,
    Hashed(ConfinedFileHash),
}

/// Discover and verify local candidates in each pending copy's planned folder
/// and adjacent-day folders (`other_day_dirs_for_time`) for `zones`.
///
/// When `dry_run` is false, each uniquely verified match updates its pending
/// `files` row in place (`path`, `path_key`, `state = 'done'`, `sha256`,
/// `source_sha`, `may_replace = 1`) without touching any file on disk.
/// When `dry_run` is true, state is never modified.
// CONTRACT: ADJACENT_DAY_ADOPTION_REQUIRES_ICLOUD_CHECKSUM
// A pending copy is adopted at an adjacent-day or differently named local path
// only when the file is a regular file below the download folder (no links),
// is listed under its exact spelling, has an untracked folded path key, matches
// the expected byte size, and hashes to the copy's parsed iCloud `fileChecksum`
// uniquely. Unknown checksum formats, mismatched bytes and multiple matching
// files all fail closed and leave the copy pending.
pub(crate) async fn match_adjacent_days(
    state: &State,
    config: &CoreConfig,
    zones: &[String],
    dry_run: bool,
    cancel: &CancellationToken,
) -> anyhow::Result<AdjacentReport> {
    if let Some(recorded) = state
        .get_kv(super::DIRECTORY_KEY)
        .await?
        .filter(|dir| !dir.is_empty())
        && !super::same_directory(Some(&recorded), &config.directory)
    {
        anyhow::bail!(
            "The state database tracks {}, but [download].directory is set to {}. Point [download].directory at the recorded folder, or run `kei sync` or `kei reconcile` to handle the folder change first.",
            recorded,
            config.directory.display()
        );
    }
    if let Some(problem) = super::unmounted_folder(state, &config.directory).await? {
        anyhow::bail!("{problem}");
    }
    let total = state
        .pending_adoption_candidate_count(zones.to_vec())
        .await?;
    let (albums_by_zone, albums_by_name) = load_album_folders(state).await?;

    let mut report = AdjacentReport::default();
    let mut listings = plan::Listings::new();
    let mut dir_cache: HashMap<String, DirScan> = HashMap::new();
    let mut hash_cache: HashMap<String, CachedHash> = HashMap::new();
    let mut claimed_keys: HashSet<String> = HashSet::new();
    let mut progress = Progress::start();
    let mut checked = 0_u64;

    'zones: for zone in zones {
        let mut after_id = 0_i64;
        loop {
            let page = state
                .pending_adoption_candidates_page(zone, after_id, PAGE_SIZE)
                .await?;
            if page.is_empty() {
                break;
            }
            for row in page {
                after_id = row.id;
                if cancel.is_cancelled() {
                    report.interrupted = true;
                    break 'zones;
                }
                if progress.due() && checked > 0 {
                    tracing::info!(
                        checked,
                        total,
                        matched = report.matched.len(),
                        "Checking adjacent-day folders for existing files"
                    );
                }
                checked += 1;
                check_row(
                    state,
                    config,
                    &row,
                    &albums_by_zone,
                    &albums_by_name,
                    dry_run,
                    &mut listings,
                    &mut dir_cache,
                    &mut hash_cache,
                    &mut claimed_keys,
                    &mut report,
                )
                .await?;
            }
        }
    }

    Ok(report)
}

#[expect(
    clippy::too_many_arguments,
    reason = "shares per-pass directory, hash and claim caches across rows without bundling unrelated state"
)]
async fn check_row(
    state: &State,
    config: &CoreConfig,
    row: &PendingCandidateRow,
    albums_by_zone: &HashMap<(String, String), Vec<String>>,
    albums_by_name: &HashMap<String, Vec<String>>,
    dry_run: bool,
    listings: &mut plan::Listings,
    dir_cache: &mut HashMap<String, DirScan>,
    hash_cache: &mut HashMap<String, CachedHash>,
    claimed_keys: &mut HashSet<String>,
    report: &mut AdjacentReport,
) -> anyhow::Result<()> {
    let album_folder = if row.album.is_empty() || row.album.starts_with(plan::SMART_KEY_PREFIX) {
        None
    } else {
        albums_by_zone
            .get(&(row.zone.clone(), row.album.clone()))
            .or_else(|| albums_by_name.get(&row.album))
            .map(Vec::as_slice)
    };
    let Some(placement) = plan::placement_config(config, &row.zone, &row.album, album_folder)
    else {
        return Ok(());
    };

    let created = row.asset_date_ms.and_then(f64_to_millis_datetime);
    let created_local = created.map(|ts| {
        AssetMetadata {
            timezone_offset: row.timezone_offset,
            ..AssetMetadata::default()
        }
        .capture_local(ts)
    });

    let expected_dir = match created_local {
        Some(local) => paths::local_download_dir(
            &config.directory,
            &placement.folder_structure,
            &local,
            placement.album_name.as_deref(),
        ),
        None => paths::undated_download_dir(
            &config.directory,
            &placement.folder_structure,
            placement.album_name.as_deref(),
        ),
    };
    let Ok(expected_rel_dir) = relative_dir(&config.directory, &expected_dir) else {
        return Ok(());
    };
    let row_rel_dir = row.path.rsplit_once('/').map_or("", |(dir, _)| dir);
    if expected_rel_dir != row_rel_dir {
        // Folder settings changed since this row was planned; do not guess
        // adjacent folders from a mismatched template.
        return Ok(());
    }

    let mut search_dirs = Vec::with_capacity(3);
    search_dirs.push(expected_rel_dir);
    if let (Some(created), Some(local)) = (created, created_local) {
        for dir in other_day_dirs_for_time(created, &local, &placement) {
            if let Ok(rel) = relative_dir(&config.directory, &dir)
                && !search_dirs.contains(&rel)
            {
                search_dirs.push(rel);
            }
        }
    }

    let mut untracked = Vec::new();
    let mut saw_already_tracked = false;
    for rel_dir in &search_dirs {
        let scan = scan_dir(&config.directory, rel_dir, listings, dir_cache, report).await;
        let DirScan::Entries(by_size) = scan else {
            continue;
        };
        let Some(candidates) = by_size.get(&row.size) else {
            continue;
        };
        for candidate in candidates {
            let key = paths::path_key(candidate);
            if claimed_keys.contains(&key) || state.path_key_taken_by_other(&key, row.id).await? {
                saw_already_tracked = true;
                continue;
            }
            untracked.push(candidate.clone());
        }
    }

    if untracked.is_empty() {
        if saw_already_tracked {
            report.already_tracked += 1;
        }
        return Ok(());
    }

    let Some(expected_checksum) = IcloudChecksum::parse(&row.checksum) else {
        report.unverifiable += 1;
        return Ok(());
    };

    let mut verified: Vec<(String, ConfinedFileHash)> = Vec::new();
    let mut saw_unreadable = false;
    for candidate in untracked {
        match hash_cached(&config.directory, &candidate, hash_cache, report).await {
            CachedHash::Hashed(hashed) => {
                if hashed.size == row.size && hashed.icloud_checksum == expected_checksum {
                    verified.push((candidate, hashed.clone()));
                }
            }
            CachedHash::Missing => {}
            CachedHash::Unreadable => saw_unreadable = true,
        }
    }

    match verified.len() {
        0 => {
            if saw_already_tracked {
                report.already_tracked += 1;
            }
            if !saw_unreadable {
                report.mismatched += 1;
            }
        }
        1 => {
            let Some((candidate, hashed)) = verified.into_iter().next() else {
                return Ok(());
            };
            let key = paths::path_key(&candidate);
            if dry_run {
                claimed_keys.insert(key);
                report.matched_bytes += row.size;
                report.matched.push(AdjacentMatch {
                    planned: row.path.clone(),
                    candidate,
                    size: row.size,
                    was_failed: row.was_failed,
                });
            } else {
                let full_path = config.directory.join(&candidate);
                let still_same = core_io::confirm_confined_identity(
                    &config.directory,
                    &full_path,
                    hashed.identity,
                    row.size,
                )
                .await?;
                if !still_same {
                    // File changed or vanished after we hashed it; drop the
                    // stale cached hash so later rows cannot reuse it.
                    hash_cache.insert(candidate, CachedHash::Unreadable);
                    report.unreadable += 1;
                    return Ok(());
                }
                if state
                    .adopt_verified_at_path(row.id, &candidate, &hashed.sha256)
                    .await?
                {
                    claimed_keys.insert(key);
                    report.matched_bytes += row.size;
                    report.matched.push(AdjacentMatch {
                        planned: row.path.clone(),
                        candidate,
                        size: row.size,
                        was_failed: row.was_failed,
                    });
                } else {
                    report.already_tracked += 1;
                }
            }
        }
        _ => {
            let candidates = verified.into_iter().map(|(path, _)| path).collect();
            report.ambiguous.push(AmbiguousMatch {
                planned: row.path.clone(),
                candidates,
            });
        }
    }
    Ok(())
}

async fn load_album_folders(
    state: &State,
) -> anyhow::Result<(
    HashMap<(String, String), Vec<String>>,
    HashMap<String, Vec<String>>,
)> {
    let mut by_zone = HashMap::new();
    let mut by_name = HashMap::new();
    let mut rows = state.albums().await?;
    rows.sort_by(|a, b| a.zone.cmp(&b.zone).then_with(|| a.name.cmp(&b.name)));
    for row in rows {
        if let Some(folder) = row.folder {
            by_zone.insert((row.zone, row.name.clone()), folder.clone());
            by_name.entry(row.name).or_insert(folder);
        }
    }
    Ok((by_zone, by_name))
}

fn relative_dir(directory: &Path, dir: &Path) -> anyhow::Result<String> {
    if dir == directory {
        Ok(String::new())
    } else {
        plan::relative_path(directory, dir)
    }
}

async fn scan_dir<'a>(
    directory: &Path,
    rel_dir: &str,
    listings: &mut plan::Listings,
    cache: &'a mut HashMap<String, DirScan>,
    report: &mut AdjacentReport,
) -> &'a DirScan {
    if !cache.contains_key(rel_dir) {
        let scan = read_dir_index(directory, rel_dir, listings).await;
        if matches!(scan, DirScan::Unreadable) {
            report.unreadable += 1;
        }
        cache.insert(rel_dir.to_owned(), scan);
    }
    cache.get(rel_dir).unwrap_or(&DirScan::Missing)
}

async fn read_dir_index(directory: &Path, rel_dir: &str, listings: &mut plan::Listings) -> DirScan {
    let full_dir = if rel_dir.is_empty() {
        directory.to_path_buf()
    } else {
        let components: Vec<&str> = rel_dir.split('/').collect();
        match plan::listed_as_written(directory, &components, listings).await {
            Ok(true) => {}
            Ok(false) => return DirScan::Missing,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                return DirScan::Missing;
            }
            Err(error) => {
                tracing::warn!(
                    folder = rel_dir,
                    error = %error,
                    "Could not read a folder while looking for adjacent-day matches; skipping it"
                );
                return DirScan::Unreadable;
            }
        }
        directory.join(rel_dir)
    };

    let root = directory.to_path_buf();
    let probe = full_dir.join("probe");
    let confined = crate::fs_util::run_blocking(move || {
        crate::fs_util::refuse_linked_folders(&root, &probe, "read")
    })
    .await;
    if let Err(error) = confined {
        if matches!(
            error.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
        ) {
            return DirScan::Missing;
        }
        tracing::warn!(
            folder = rel_dir,
            error = %error,
            "Skipping a linked or unreadable folder while looking for adjacent-day matches"
        );
        return DirScan::Unreadable;
    }

    let mut entries = match tokio::fs::read_dir(&full_dir).await {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return DirScan::Missing;
        }
        Err(error) => {
            tracing::warn!(
                folder = rel_dir,
                error = %error,
                "Could not list a folder while looking for adjacent-day matches; skipping it"
            );
            return DirScan::Unreadable;
        }
    };

    let mut by_size: HashMap<u64, Vec<String>> = HashMap::new();
    loop {
        let entry = match entries.next_entry().await {
            Ok(Some(entry)) => entry,
            Ok(None) => break,
            Err(error) => {
                tracing::warn!(
                    folder = rel_dir,
                    error = %error,
                    "Could not finish listing a folder while looking for adjacent-day matches; skipping it"
                );
                return DirScan::Unreadable;
            }
        };
        let Ok(file_type) = entry.file_type().await else {
            continue;
        };
        // Skip directories (such as @eaDir), symlinks and special files.
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let rel_path = if rel_dir.is_empty() {
            name.to_owned()
        } else {
            format!("{rel_dir}/{name}")
        };
        by_size.entry(meta.len()).or_default().push(rel_path);
    }
    for paths in by_size.values_mut() {
        paths.sort();
    }
    DirScan::Entries(by_size)
}

async fn hash_cached<'a>(
    directory: &Path,
    rel_path: &str,
    cache: &'a mut HashMap<String, CachedHash>,
    report: &mut AdjacentReport,
) -> &'a CachedHash {
    if !cache.contains_key(rel_path) {
        let full = directory.join(rel_path);
        let entry = match core_io::hash_confined_with_icloud_checksum(directory, &full).await {
            Ok(Some(hashed)) => CachedHash::Hashed(hashed),
            Ok(None) => CachedHash::Missing,
            Err(error) => {
                tracing::warn!(
                    path = rel_path,
                    error = %format!("{error:#}"),
                    "Could not check a candidate file; leaving it untouched"
                );
                report.unreadable += 1;
                CachedHash::Unreadable
            }
        };
        cache.insert(rel_path.to_owned(), entry);
    }
    cache.get(rel_path).unwrap_or(&CachedHash::Missing)
}
