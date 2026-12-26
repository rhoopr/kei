//! Copies carried over from an earlier release: taking them over at their
//! planned paths.

use super::super::CoreConfig;
use super::super::state::{ImportedCopy, State};
use super::naming::{Taken, relative_path};
use crate::download::filter::PathDerivationConfig;
use crate::icloud::photos::asset::PhotoAsset;
use std::path::Path;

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
