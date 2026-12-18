//! Choosing a new copy's path: collision names, folded-name clashes and
//! files two photos could claim.

use super::super::CoreConfig;
use super::super::state::State;
use super::MAX_ORDINAL;
use super::albums::listed_as_written;
use crate::download::paths;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Paths chosen earlier in a planning batch, which the state does not hold
/// yet: as chosen, and by [`paths::path_key`].
#[derive(Default)]
pub(super) struct Taken {
    pub(super) paths: HashSet<String>,
    keys: HashSet<String>,
    /// Files this batch adopts by name and size, by path.
    pub(super) adopted: HashMap<String, Claim>,
    /// Paths whose file more than one photo could own, with the size the
    /// photos share. No photo adopts them.
    pub(super) contested: HashMap<String, u64>,
    pub(super) given_up: Vec<GivenUp>,
    /// Photos that wait because no candidate was free, with the first
    /// one's path and why.
    pub(super) blocked: u64,
    pub(super) first_blocked: Option<(String, String)>,
    /// Folders kei could not check in this batch, such as one below a file
    /// named like a folder kei needs, with the error. Every photo below one
    /// waits without trying its candidates again.
    unreadable: HashMap<String, String>,
}

/// A photo's claim, made earlier in the batch, to a file found at its
/// planned name with its size.
pub(super) struct Claim {
    pub(super) asset: String,
    /// The photo's id, for the name its copy takes if the claim is given up.
    pub(super) asset_id: String,
    pub(super) size: u64,
    pub(super) checksum: String,
}

/// A claim another photo contested. The copy moves from the file's path to
/// a name of its own, where it is downloaded.
pub(super) struct GivenUp {
    pub(super) from: String,
    pub(super) to: String,
    /// The copy's row, or `None` for one planned earlier in the batch.
    pub(super) row: Option<i64>,
}

impl Taken {
    pub(super) fn insert(&mut self, path: &str) {
        self.keys.insert(paths::path_key(path));
        self.paths.insert(path.to_owned());
    }

    /// Note that the photo planned at `relative` waits, and why.
    fn wait(&mut self, relative: &str, why: String) -> Option<(String, bool)> {
        self.blocked += 1;
        self.first_blocked.get_or_insert((relative.to_owned(), why));
        None
    }

    /// Note that a check below `folder` failed. Errors that come from the
    /// folder itself are kept, so the batch's later photos there wait.
    fn unreadable(&mut self, folder: &str, error: &std::io::Error) -> String {
        let why = error.to_string();
        if matches!(
            error.kind(),
            std::io::ErrorKind::NotADirectory | std::io::ErrorKind::PermissionDenied
        ) {
            self.unreadable.insert(folder.to_owned(), why.clone());
        }
        why
    }
}

/// The folder part of a relative path.
fn folder_of(relative: &str) -> &str {
    relative.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Check the folders of `relative` below `directory`, down to the first
/// that does not exist yet: none may be a file. A link is left for the
/// download to refuse.
async fn folders_on_the_way(directory: &Path, relative: &str) -> std::io::Result<()> {
    let mut path = directory.to_path_buf();
    for part in folder_of(relative)
        .split('/')
        .filter(|part| !part.is_empty())
    {
        path.push(part);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta) if meta.is_file() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    format!("{} is a file where kei needs a folder", path.display()),
                ));
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// What a path another photo's copy holds means for a new photo.
enum Contest {
    Free,
    Contested,
    /// The copy that holds the file has no name it can move to.
    Blocked(String),
}

/// What a planned file needs when its preferred path is taken.
pub(super) struct Collision<'a> {
    pub(super) zone: &'a str,
    /// The photo's asset record name.
    pub(super) asset: &'a str,
    pub(super) size: u64,
    /// iCloud's checksum of the version to save.
    pub(super) checksum: &'a str,
    pub(super) asset_id: &'a str,
    /// Try `<stem>-<size><ext>` first, as icloudpd and earlier kei did.
    pub(super) size_suffix: bool,
}

/// Under the default file-match policy a colliding photo or video gets its
/// size appended first, matching icloudpd and earlier kei. Live Photo
/// videos, and the `name-id7` policy, go straight to the asset ID.
pub(super) fn size_suffix_first(config: &CoreConfig, rendition: &str) -> bool {
    config.paths.file_match_policy == crate::types::FileMatchPolicy::NameSizeDedupWithSuffix
        && !rendition.starts_with("live_")
}

/// Pick a free path for a new copy: the derived path, then the collision
/// suffixes in [`Collision`]'s order. A candidate is free only when no path
/// taken in this batch, no copy row and no carried-over copy shares its key,
/// whatever the platform: case- or normalisation-insensitive storage would
/// give both one file. A file already at a free candidate with the expected
/// size is adopted; anything else there is left alone.
///
/// A photo adopts nothing once a candidate on its way turned out to be a
/// file it could own as much as another photo: one that adopted it (see
/// [`contests_claim`]), or one that left it alone earlier and has a copy
/// with the same size at one of the candidate's collision names.
///
/// `None` means no candidate was free, or one could not be checked, such
/// as one below a file where a folder should be, or in a folder kei cannot
/// read. The candidates share a folder, so the others would fail the same
/// way. The photo waits and is planned again next cycle, and it is counted
/// in `taken.blocked`.
pub(super) async fn choose_path(
    state: &State,
    directory: &Path,
    relative: &str,
    collision: Collision<'_>,
    taken: &mut Taken,
) -> anyhow::Result<Option<(String, bool)>> {
    let Collision {
        zone,
        asset,
        size,
        checksum,
        asset_id,
        size_suffix,
    } = collision;
    let folder = folder_of(relative);
    if let Some(why) = taken.unreadable.get(folder) {
        let why = why.clone();
        return Ok(taken.wait(relative, why));
    }
    let mut contests = false;
    let candidates = std::iter::once(relative.to_owned())
        .chain(size_suffix.then(|| paths::insert_suffix(relative, &size.to_string())))
        .chain(std::iter::once(paths::insert_asset_identity_suffix(
            relative, asset_id,
        )))
        .chain((2..=MAX_ORDINAL).map(|ordinal| {
            paths::insert_asset_identity_ordinal_suffix(relative, asset_id, ordinal)
        }));
    for candidate in candidates {
        // CONTRACT: NEW_PATHS_NEVER_SHARE_A_FOLDED_NAME
        // Paths already chosen keep their names even when two share a key;
        // only a new choice must not. A path a carried-over copy still holds
        // is that copy's, even when a file of this size is there: its own
        // photo takes it over.
        let key = paths::path_key(&candidate);
        if taken.keys.contains(&key) || state.path_key_taken(&key).await? {
            match contests_claim(state, directory, &candidate, &collision, taken).await? {
                Contest::Free => {}
                Contest::Contested => contests = true,
                Contest::Blocked(why) => return Ok(taken.wait(relative, why)),
            }
            continue;
        }
        match tokio::fs::symlink_metadata(directory.join(&candidate)).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Windows reports a path below a file as not found, not as
                // below a file, so the folders on the way are checked.
                if let Err(error) = folders_on_the_way(directory, &candidate).await {
                    let why = taken.unreadable(folder, &error);
                    return Ok(taken.wait(relative, why));
                }
                return Ok(Some((candidate, false)));
            }
            Err(error) => {
                let why = taken.unreadable(folder, &error);
                return Ok(taken.wait(relative, why));
            }
            // A file found under another spelling is another path's file on
            // storage that ignores case or Unicode form, such as a leftover:
            // it is not adopted, and the next candidate is tried.
            Ok(meta) if meta.is_file() && meta.len() == size => {
                // CONTRACT: ADOPTION_NEEDS_ONE_CLAIMANT
                // A file two photos left alone has no row, so its path is
                // free again. The photos' own rows, at the path's collision
                // names, still say the file could be theirs.
                if !contests
                    && state
                        .same_size_copy_beside(&candidate, size, checksum, zone, asset)
                        .await?
                {
                    contests = true;
                    taken.contested.insert(candidate.clone(), size);
                }
                let components: Vec<&str> = candidate.split('/').collect();
                if !contests {
                    match listed_as_written(directory, &components).await {
                        Ok(true) => return Ok(Some((candidate, true))),
                        Ok(false) => {}
                        Err(error) => {
                            let why = taken.unreadable(folder, &error);
                            return Ok(taken.wait(relative, why));
                        }
                    }
                }
            }
            Ok(_) => {}
        }
    }
    Ok(taken.wait(relative, "every collision name is taken".to_owned()))
}

/// Whether the file at `candidate`, a path another photo's copy holds, could
/// be this photo's just as well: the other photo holds the path only
/// because sync or `kei import-existing` found a file with its name and
/// size there, this photo has the same planned path and size, and iCloud's
/// checksums say the two are different versions. If so, the other photo
/// gives up its claim and its copy takes a name of its own.
// CONTRACT: ADOPTION_NEEDS_ONE_CLAIMANT
// Name and size cannot tell two such photos apart, and iCloud's checksum is
// not a content hash, so neither photo adopts the file. It stays as it is,
// no copy row holds it, and both photos are downloaded under other names.
// Only a claim nothing has confirmed since is given up: a copy kei
// downloaded, carried over from an earlier release or was handed by the
// user keeps its path. Two records of one version (the same checksum) hold
// the same bytes, so the first still adopts the file.
async fn contests_claim(
    state: &State,
    directory: &Path,
    candidate: &str,
    collision: &Collision<'_>,
    taken: &mut Taken,
) -> anyhow::Result<Contest> {
    let Collision {
        zone,
        asset,
        size,
        checksum,
        ..
    } = *collision;
    if taken.contested.get(candidate) == Some(&size) {
        return Ok(Contest::Contested);
    }
    let holder = match taken.adopted.get(candidate) {
        Some(claim) if claim.size == size && claim.checksum != checksum && claim.asset != asset => {
            Some((None, claim.asset_id.clone()))
        }
        // Planned in this batch, so no row holds the path yet.
        Some(_) => None,
        None => state
            .found_file_claim(candidate, size, checksum, zone, asset)
            .await?
            .map(|(id, asset_id)| (Some(id), asset_id)),
    };
    let Some((row, asset_id)) = holder else {
        return Ok(Contest::Free);
    };
    let to = match own_name(state, directory, candidate, &asset_id, taken).await? {
        Ok(to) => to,
        Err(why) => return Ok(Contest::Blocked(why)),
    };
    taken.insert(&to);
    taken.adopted.remove(candidate);
    taken.contested.insert(candidate.to_owned(), size);
    taken.given_up.push(GivenUp {
        from: candidate.to_owned(),
        to,
        row,
    });
    Ok(Contest::Contested)
}

/// A name of its own for a copy that gives up `path`: the photo's id is
/// added, then a number, until no path taken in this batch, no copy row, no
/// carried-over copy and nothing in the download folder has the name.
/// Nothing is adopted there; the copy is downloaded. With no such name, or
/// a folder kei cannot check, the claim stands and the other photo waits.
async fn own_name(
    state: &State,
    directory: &Path,
    path: &str,
    asset_id: &str,
    taken: &mut Taken,
) -> anyhow::Result<Result<String, String>> {
    let candidates = std::iter::once(paths::insert_asset_identity_suffix(path, asset_id)).chain(
        (2..=MAX_ORDINAL)
            .map(|ordinal| paths::insert_asset_identity_ordinal_suffix(path, asset_id, ordinal)),
    );
    for candidate in candidates {
        let key = paths::path_key(&candidate);
        if taken.keys.contains(&key) || state.path_key_taken(&key).await? {
            continue;
        }
        match tokio::fs::symlink_metadata(directory.join(&candidate)).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Ok(candidate)),
            Err(error) => return Ok(Err(taken.unreadable(folder_of(path), &error))),
            Ok(_) => {}
        }
    }
    Ok(Err("every collision name is taken".to_owned()))
}

pub(super) fn relative_path(directory: &Path, path: &Path) -> anyhow::Result<String> {
    let relative = path.strip_prefix(directory).map_err(|_outside| {
        anyhow::anyhow!(
            "Planned path {} is outside the download directory",
            path.display()
        )
    })?;
    let parts = relative
        .components()
        .map(|part| match part {
            std::path::Component::Normal(part) => part
                .to_str()
                .map(ToOwned::to_owned)
                .ok_or_else(|| anyhow::anyhow!("Planned path is not valid UTF-8")),
            _ => Err(anyhow::anyhow!(
                "Planned path {} is not a plain relative path",
                path.display()
            )),
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    anyhow::ensure!(!parts.is_empty(), "Planned path is empty");
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    /// A file where a folder of the path goes blocks it on every platform,
    /// also where the filesystem reports the path below it as not found.
    #[tokio::test]
    async fn a_file_on_the_way_blocks_a_path() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("2022")).unwrap();
        std::fs::write(root.path().join("2023"), b"stray").unwrap();
        let check = |relative: &'static str| super::folders_on_the_way(root.path(), relative);

        let error = check("2023/IMG_0001.JPG").await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
        assert!(check("2023/Trip/IMG_0001.JPG").await.is_err());
        check("2022/IMG_0001.JPG").await.unwrap();
        check("2024/Trip/IMG_0001.JPG").await.unwrap();
        check("IMG_0001.JPG").await.unwrap();
    }
}
