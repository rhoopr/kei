//! Copies carried over from an earlier release: taking them over at their
//! planned paths, and giving leftovers back to photos deleted in iCloud.

use super::super::CoreConfig;
use super::super::state::{ImportedCopy, LeftoverLink, State, WantedFile};
use super::albums::Albums;
use super::naming::{Taken, relative_path};
use super::{BATCH, placements, selected_smart_folders};
use crate::download::core_io::expected_files;
use crate::download::filter::PathDerivationConfig;
use crate::icloud::photos::asset::PhotoAsset;
use crate::icloud::photos::feed::stored_asset;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// `kv` key set once the leftovers were checked against the photos deleted
/// in iCloud.
const LEFTOVERS_LINKED_KEY: &str = "leftovers_linked";

/// A deleted photo whose copy would be at a leftover's path.
struct LeftoverClaim {
    zone: String,
    asset: String,
    file: WantedFile,
    /// The album whose folder the copy is in, as `(zone, album)`.
    album: Option<(String, String)>,
}

/// Give leftovers back to the photos deleted in iCloud they belong to.
///
/// Only `main` builds between #1159 and #1174 listed the carried-over copies
/// of photos deleted in iCloud as leftovers, which record no photo (#1166).
/// beta.4 kept no leftovers (#1230); later builds keep those copies in the
/// catalog. A leftover is linked to a deleted photo when it is at the exact path
/// that photo's copy would have if the photo were not deleted, with the same
/// rendition and size, the file is still there with that size, and no other
/// deleted photo in `zones` claims the path. The zone the leftover recorded
/// is not compared, as in the upgrade's takeover (#1146). The link becomes a
/// copy that is not wanted and waits to be hashed. Anything else stays a
/// leftover, and no file is touched.
///
/// Call it only after every zone in `zones` was planned this cycle. It runs
/// once, when there are leftovers. While a deleted photo cannot be placed
/// yet, such as one whose master record or album name has not arrived,
/// nothing is linked and the check runs again next cycle, since that photo
/// could claim a path too. Returns the links made per zone.
pub(crate) async fn link_leftovers(
    state: &State,
    zones: &[String],
    config: &CoreConfig,
) -> anyhow::Result<HashMap<String, u64>> {
    if state.get_kv(LEFTOVERS_LINKED_KEY).await?.is_some() {
        return Ok(HashMap::new());
    }
    let leftovers = state.unclaimed_leftovers().await?;
    if leftovers.is_empty() {
        return Ok(HashMap::new());
    }
    let mut albums = Albums::new(state.albums().await?, &config.albums);
    albums
        .assign_folders(
            state,
            &config.directory,
            &config.paths.folder_structure_albums,
        )
        .await?;
    let smart = selected_smart_folders(&config.smart_folders);
    let mut claims: BTreeMap<String, Vec<LeftoverClaim>> = BTreeMap::new();
    let mut unplaced = 0u64;
    for zone in zones {
        let mut after = String::new();
        loop {
            let batch = state.gone_assets(zone, &after, BATCH).await?;
            let Some(last) = batch.last() else {
                break;
            };
            after.clone_from(&last.name);
            for asset in batch {
                // A purged photo whose master never arrived has no copy to
                // place, now or later.
                let Some(master) = &asset.master_body else {
                    unplaced += u64::from(!asset.purged);
                    continue;
                };
                let Ok(photo) = stored_asset(master, &asset.asset_body) else {
                    unplaced += 1;
                    continue;
                };
                let Some(placements) =
                    placements(config, zone, &albums, &smart, &asset, &photo, false)
                else {
                    unplaced += 1;
                    continue;
                };
                for placement in placements {
                    for file in expected_files(&photo, &placement.config) {
                        let relative = relative_path(&config.directory, &file.path)?;
                        let Some((rendition, size)) = leftovers.get(&relative) else {
                            continue;
                        };
                        if rendition != file.rendition || *size != file.size {
                            continue;
                        }
                        claims
                            .entry(relative.clone())
                            .or_default()
                            .push(LeftoverClaim {
                                zone: zone.clone(),
                                asset: asset.name.clone(),
                                file: WantedFile {
                                    rendition: file.rendition.to_owned(),
                                    album: placement.key.clone(),
                                    slot: file.slot.to_owned(),
                                    row: None,
                                    path: relative,
                                    size: file.size,
                                    checksum: file.checksum,
                                    adopt: false,
                                    missing: false,
                                    imported: None,
                                    kept: true,
                                },
                                album: placement.album.clone(),
                            });
                    }
                }
            }
        }
    }
    if unplaced > 0 {
        tracing::debug!(
            photos = unplaced,
            "Some deleted photos cannot be placed yet; leftovers are checked again next cycle"
        );
        return Ok(HashMap::new());
    }
    let mut links = Vec::new();
    let mut ambiguous = 0u64;
    for (path, claims) in claims {
        let mut claims = claims.into_iter();
        let Some(claim) = claims.next() else {
            continue;
        };
        // Another placement of the same photo is the same claim.
        if claims.any(|other| other.zone != claim.zone || other.asset != claim.asset) {
            ambiguous += 1;
            continue;
        }
        match tokio::fs::symlink_metadata(config.directory.join(&path)).await {
            Ok(meta) if meta.is_file() && meta.len() == claim.file.size => {}
            _ => continue,
        }
        let folder = claim.album.and_then(|(album_zone, album)| {
            albums
                .folder(&album_zone, &album)
                .map(|folder| (album_zone, album, folder))
        });
        links.push(LeftoverLink {
            zone: claim.zone,
            asset: claim.asset,
            file: claim.file,
            folder,
        });
    }
    if ambiguous > 0 {
        tracing::info!(
            files = ambiguous,
            "Some leftover files could belong to more than one deleted photo; they stay leftovers"
        );
    }
    let linked = state.link_leftovers(links, LEFTOVERS_LINKED_KEY).await?;
    let total: u64 = linked.values().sum();
    if total > 0 {
        tracing::info!(
            files = total,
            "Gave leftover files back to the photos deleted in iCloud they belong to"
        );
    }
    Ok(linked)
}

/// A copy the previous engine recorded for this photo and rendition at the
/// planned path, in the same folder or in one of `other_days`, if its file is
/// still there unchanged in size. A record whose file is gone or changed size
/// is passed over for the next best: the old state may have recorded the
/// photo under another name too (#1307).
pub(super) async fn carried_over(
    state: &State,
    directory: &Path,
    ids: [&str; 2],
    rendition: &str,
    relative: &str,
    other_days: &[String],
    taken: &Taken,
) -> anyhow::Result<Option<ImportedCopy>> {
    let other_days = other_days.to_vec();
    let candidates = state
        .imported_copies(ids, rendition, relative, other_days)
        .await?;
    for copy in candidates {
        // A path chosen earlier in the batch is not offered again; the next
        // record may still be free. The previous engine chose each path, so
        // one is kept even when another path already taken shares its key.
        if taken.paths.contains(&copy.path) {
            continue;
        }
        match tokio::fs::symlink_metadata(directory.join(&copy.path)).await {
            Ok(meta) if meta.is_file() && meta.len() == copy.size => return Ok(Some(copy)),
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            // A copy kei cannot check now is not passed over for a lesser
            // one. The photo is planned as if no copy was recorded, which
            // checks the planned path again and reports a lasting error.
            Err(_) => return Ok(None),
        }
    }
    Ok(None)
}

/// The folders, relative to the download folder, where an earlier release
/// may have saved a dated copy for another day (#1220). Only looked for while
/// carried-over copies wait.
pub(super) fn other_days(
    config: &CoreConfig,
    photo: &PhotoAsset,
    paths: &PathDerivationConfig,
    upgrading: bool,
) -> anyhow::Result<Vec<String>> {
    if !upgrading {
        return Ok(Vec::new());
    }
    crate::download::filter::other_day_dirs(photo, paths)
        .iter()
        .map(|dir| relative_path(&config.directory, dir))
        .collect()
}
