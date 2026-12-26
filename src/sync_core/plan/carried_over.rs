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
/// still there and [`holds_copy`] accepts it. A record whose file is gone or
/// changed is passed over for the next best: the old state may have recorded
/// the photo under another name too (#1307).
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
            Ok(meta) => match holds_copy(&directory.join(&copy.path), &meta, &copy).await {
                Ok(true) => return Ok(Some(copy)),
                Ok(false) => {}
                Err(_) => return Ok(None),
            },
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

/// Whether the file at `path` is still the copy recorded as `copy`: it has
/// the recorded size, or it holds the recorded bytes. The size is the one
/// iCloud gave, so a copy v0.26 wrote metadata into has another one, and only
/// its SHA-256 tells it from a file changed since. Only such a file is read.
async fn holds_copy(
    path: &Path,
    meta: &std::fs::Metadata,
    copy: &ImportedCopy,
) -> anyhow::Result<bool> {
    if !meta.is_file() {
        return Ok(false);
    }
    if meta.len() == copy.size {
        return Ok(true);
    }
    let Some(recorded) = &copy.sha256 else {
        return Ok(false);
    };
    Ok(crate::download::core_io::hash_file(path)
        .await?
        .is_some_and(|(_, sha256)| sha256.eq_ignore_ascii_case(recorded)))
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
