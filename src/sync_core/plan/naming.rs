//! Choosing a new copy's path: collision names, folded-name clashes and
//! files two photos could claim.

use super::super::CoreConfig;
use super::super::state::State;
use super::albums::{Listings, listed_as_written};
use crate::download::core_io;
use crate::download::file::IcloudChecksum;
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
    /// photos share. No photo adopts them unless a photo proves ownership
    /// against iCloud's checksum.
    pub(super) contested: HashMap<String, u64>,
    pub(super) given_up: Vec<GivenUp>,
    /// Folders read while looking for files to adopt.
    listings: Listings,
    /// Contested files already hashed in this batch, by relative path.
    checksums: HashMap<String, Option<(u64, IcloudChecksum)>>,
    /// Photos that wait because a candidate could not be checked, with the
    /// first one's path and why.
    pub(super) blocked: u64,
    pub(super) first_blocked: Option<(String, String)>,
}

/// A photo's claim, made earlier in the batch, to a file found at its
/// planned name with its size.
pub(super) struct Claim {
    pub(super) asset: String,
    /// The photo's id, for the name its copy takes if the claim is given up.
    pub(super) asset_id: String,
    pub(super) size: u64,
    pub(super) checksum: String,
    /// True once the file's bytes were verified against `checksum` in this batch.
    pub(super) proven: bool,
}

/// A claim another photo contested. The copy moves from the file's path to
/// a name of its own, where it is downloaded.
pub(super) struct GivenUp {
    pub(super) from: String,
    pub(super) to: String,
    /// The yielding photo's asset record name when `row` is `None`, so
    /// rewriting earlier plans in this batch never touches a newcomer that
    /// took over `from`.
    pub(super) asset: String,
    /// The copy's row, or `None` for one planned earlier in the batch.
    pub(super) row: Option<i64>,
}

/// The path [`choose_path`] selected for a new copy.
pub(super) struct Chosen {
    pub(super) path: String,
    pub(super) adopt: bool,
    pub(super) proven: bool,
}

impl Taken {
    pub(super) fn insert(&mut self, path: &str) {
        self.keys.insert(paths::path_key(path));
        self.paths.insert(path.to_owned());
    }

    /// Note that the photo planned at `relative` waits, and why.
    fn wait(&mut self, relative: &str, why: String) -> Option<Chosen> {
        self.blocked += 1;
        self.first_blocked.get_or_insert((relative.to_owned(), why));
        None
    }
}

/// What a path another photo's copy holds means for a new photo.
enum Contest {
    Free,
    /// The file matches the holder's iCloud checksum; the holder keeps it and
    /// this photo continues to its next collision name.
    HolderProven,
    /// The file matches this photo's iCloud checksum and passed exact spelling;
    /// any unconfirmed holder gave up the path and this photo adopts it.
    Claimed,
    /// Matches neither (or unknown format / unreadable); neither photo adopts
    /// the file.
    Contested,
    /// The copy that holds the file is in a folder kei cannot check.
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
/// When another photo holds an unconfirmed claim to a file at a candidate with
/// the same size and a different iCloud checksum, kei compares the file with
/// iCloud's checksum ([`contests_claim`]) and adopts it for the matching photo
/// when proven. If it matches neither (or the checksum format is unknown),
/// neither photo adopts it and both are downloaded under collision names.
///
/// `None` means a candidate could not be checked, such as one below a file
/// where a folder should be, or in a folder kei cannot read. The candidates
/// share a folder, so the others would fail the same way. The photo waits
/// and is planned again next cycle, and it is counted in `taken.blocked`.
pub(super) async fn choose_path(
    state: &State,
    directory: &Path,
    relative: &str,
    collision: Collision<'_>,
    taken: &mut Taken,
) -> anyhow::Result<Option<Chosen>> {
    let Collision {
        zone,
        asset,
        size,
        checksum,
        asset_id,
        size_suffix,
    } = collision;
    let mut contests = false;
    let mut first = std::iter::once(relative.to_owned())
        .chain(size_suffix.then(|| paths::insert_suffix(relative, &size.to_string())));
    let mut attempt = 0;
    loop {
        let candidate = first.next().unwrap_or_else(|| {
            attempt += 1;
            identity_name(relative, asset_id, attempt)
        });
        // CONTRACT: NEW_PATHS_NEVER_SHARE_A_FOLDED_NAME
        // Paths already chosen keep their names even when two share a key;
        // only a new choice must not. A path a carried-over copy still holds
        // is that copy's, even when a file of this size is there: its own
        // photo takes it over.
        let key = paths::path_key(&candidate);
        if taken.keys.contains(&key) || state.path_key_taken(&key).await? {
            match contests_claim(state, directory, &candidate, &collision, taken).await? {
                Contest::Free | Contest::HolderProven => {}
                Contest::Claimed => {
                    return Ok(Some(Chosen {
                        path: candidate,
                        adopt: true,
                        proven: true,
                    }));
                }
                Contest::Contested => contests = true,
                Contest::Blocked(why) => return Ok(taken.wait(relative, why)),
            }
            continue;
        }
        match tokio::fs::symlink_metadata(directory.join(&candidate)).await {
            // Windows also reports a path below a file as not found. The
            // download then fails and is tried again later.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Some(Chosen {
                    path: candidate,
                    adopt: false,
                    proven: false,
                }));
            }
            Err(error) => return Ok(taken.wait(relative, error.to_string())),
            // A file found under another spelling is another path's file on
            // storage that ignores case or Unicode form, such as a leftover:
            // it is not adopted, and the next candidate is tried.
            Ok(meta) if meta.is_file() && meta.len() == size => {
                let mut proven = false;
                // CONTRACT: ADOPTION_NEEDS_ONE_CLAIMANT
                // A file two photos left alone has no row, so its path is
                // free again. The photos' own rows, at the path's collision
                // names, still say the file could be theirs unless its bytes
                // match this photo's iCloud checksum.
                if !contests
                    && state
                        .same_size_copy_beside(&candidate, size, checksum, zone, asset)
                        .await?
                {
                    if file_matches_checksum(directory, &candidate, size, checksum, taken).await {
                        proven = true;
                    } else {
                        contests = true;
                        taken.contested.insert(candidate.clone(), size);
                    }
                }
                let components: Vec<&str> = candidate.split('/').collect();
                if !contests {
                    match listed_as_written(directory, &components, &mut taken.listings).await {
                        Ok(true) => {
                            if proven {
                                taken.contested.remove(&candidate);
                            }
                            return Ok(Some(Chosen {
                                path: candidate,
                                adopt: true,
                                proven,
                            }));
                        }
                        Ok(false) => {}
                        Err(error) => return Ok(taken.wait(relative, error.to_string())),
                    }
                }
            }
            Ok(_) => {}
        }
    }
}

/// The collision names with a photo's id: the id alone, then the id and a
/// number from 2. `attempt` counts from 1. Each attempt gives another
/// [`paths::path_key`] and finitely many paths are taken, so trying them in
/// turn ends.
fn identity_name(path: &str, asset_id: &str, attempt: u64) -> String {
    if attempt < 2 {
        paths::insert_asset_identity_suffix(path, asset_id)
    } else {
        paths::insert_asset_identity_ordinal_suffix(path, asset_id, attempt)
    }
}

async fn cached_file_checksum(
    directory: &Path,
    candidate: &str,
    taken: &mut Taken,
) -> Option<(u64, IcloudChecksum)> {
    if let Some(cached) = taken.checksums.get(candidate) {
        return *cached;
    }
    let full = directory.join(candidate);
    let value = match core_io::hash_confined_with_icloud_checksum(directory, &full).await {
        Ok(Some(hashed)) => Some((hashed.size, hashed.icloud_checksum)),
        Ok(None) | Err(_) => None,
    };
    taken.checksums.insert(candidate.to_owned(), value);
    value
}

async fn file_matches_checksum(
    directory: &Path,
    candidate: &str,
    size: u64,
    checksum: &str,
    taken: &mut Taken,
) -> bool {
    let Some(expected) = IcloudChecksum::parse(checksum) else {
        return false;
    };
    cached_file_checksum(directory, candidate, taken)
        .await
        .is_some_and(|(actual_size, actual)| actual_size == size && actual == expected)
}

/// Whether the file at `candidate`, a path another photo's copy holds, could
/// be this photo's just as well: the other photo holds the path only
/// because sync or `kei import-existing` found a file with its name and
/// size there, this photo has the same planned path and size, and iCloud's
/// checksums say the two are different versions.
///
/// When contested, kei hashes the file once (confined below `directory`) and
/// compares it against both photos' parsed `0x01` iCloud checksums:
/// - if it matches the holder, the holder keeps the path;
/// - if it matches this photo (and passes exact spelling), the holder moves to
///   a name of its own and this photo adopts the file;
/// - otherwise (matches neither, unknown format, or unreadable/linked), the
///   holder gives up its claim, the file stays untouched and untracked, and
///   both photos download under collision names.
// CONTRACT: ADOPTION_NEEDS_ONE_CLAIMANT
// Two photos with the same planned path and size and different iCloud
// checksums settle ownership of a file on disk by comparing it with iCloud's
// `0x01` checksum. Only a photo whose checksum matches adopts the file; if
// neither matches or the format is unknown, neither adopts it, it stays as it
// is with no copy row, and both photos are downloaded under other names.
// Only a claim nothing has confirmed since is contested: a copy kei
// downloaded, proved against iCloud's checksum, carried over from an earlier
// release, or was handed by the user keeps its path. Two records of one
// version (the same checksum) hold the same bytes, so the first still adopts
// the file.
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
    if matches!(taken.adopted.get(candidate), Some(claim) if claim.proven) {
        return Ok(Contest::HolderProven);
    }
    if taken.contested.get(candidate) == Some(&size) {
        if file_matches_checksum(directory, candidate, size, checksum, taken).await {
            let components: Vec<&str> = candidate.split('/').collect();
            match listed_as_written(directory, &components, &mut taken.listings).await {
                Ok(true) => {
                    taken.contested.remove(candidate);
                    return Ok(Contest::Claimed);
                }
                Ok(false) => return Ok(Contest::Contested),
                Err(error) => return Ok(Contest::Blocked(error.to_string())),
            }
        }
        return Ok(Contest::Contested);
    }
    let holder = match taken.adopted.get(candidate) {
        Some(claim) if claim.size == size && claim.checksum != checksum && claim.asset != asset => {
            Some((
                None,
                claim.asset.clone(),
                claim.asset_id.clone(),
                claim.checksum.clone(),
            ))
        }
        // Planned in this batch, so no row holds the path yet.
        Some(_) => None,
        None => state
            .found_file_claim(candidate, size, checksum, zone, asset)
            .await?
            .map(|(id, asset_id, holder_checksum)| {
                (Some(id), String::new(), asset_id, holder_checksum)
            }),
    };
    let Some((row, holder_asset, asset_id, holder_checksum)) = holder else {
        return Ok(Contest::Free);
    };

    let actual = cached_file_checksum(directory, candidate, taken).await;
    let holder_matches = actual.is_some_and(|(actual_size, actual_ck)| {
        actual_size == size && IcloudChecksum::parse(&holder_checksum) == Some(actual_ck)
    });
    if holder_matches {
        if let Some(claim) = taken.adopted.get_mut(candidate) {
            claim.proven = true;
        }
        return Ok(Contest::HolderProven);
    }

    let newcomer_matches = actual.is_some_and(|(actual_size, actual_ck)| {
        actual_size == size && IcloudChecksum::parse(checksum) == Some(actual_ck)
    });
    let newcomer_exact = if newcomer_matches {
        let components: Vec<&str> = candidate.split('/').collect();
        match listed_as_written(directory, &components, &mut taken.listings).await {
            Ok(exact) => exact,
            Err(error) => return Ok(Contest::Blocked(error.to_string())),
        }
    } else {
        false
    };

    let to = match own_name(state, directory, candidate, &asset_id, taken).await? {
        Ok(to) => to,
        Err(why) => return Ok(Contest::Blocked(why)),
    };
    taken.insert(&to);
    taken.adopted.remove(candidate);
    taken.given_up.push(GivenUp {
        from: candidate.to_owned(),
        to,
        asset: holder_asset,
        row,
    });
    if newcomer_exact {
        Ok(Contest::Claimed)
    } else {
        taken.contested.insert(candidate.to_owned(), size);
        Ok(Contest::Contested)
    }
}

/// A name of its own for a copy that gives up `path`: the photo's id is
/// added, then a number, until no path taken in this batch, no copy row, no
/// carried-over copy and nothing in the download folder has the name.
/// Nothing is adopted there; the copy is downloaded. In a folder kei cannot
/// check, the claim stands and the other photo waits.
async fn own_name(
    state: &State,
    directory: &Path,
    path: &str,
    asset_id: &str,
    taken: &Taken,
) -> anyhow::Result<Result<String, String>> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        let candidate = identity_name(path, asset_id, attempt);
        let key = paths::path_key(&candidate);
        if taken.keys.contains(&key) || state.path_key_taken(&key).await? {
            continue;
        }
        match tokio::fs::symlink_metadata(directory.join(&candidate)).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Ok(candidate)),
            Err(error) => return Ok(Err(error.to_string())),
            Ok(_) => {}
        }
    }
}

pub(in crate::sync_core) fn relative_path(directory: &Path, path: &Path) -> anyhow::Result<String> {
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
