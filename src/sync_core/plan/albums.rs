//! Album folders: which folder each album gets, and which albums a
//! selection names.

use super::super::state::{AlbumRow, State};
use crate::download::paths;
use crate::selection::AlbumSelector;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Album rows with their resolved selection, keyed by `(zone, album)`.
pub(super) struct Albums {
    rows: HashMap<(String, String), AlbumRow>,
    selected: HashSet<(String, String)>,
    /// See `unfinished` in [`super::plan_zone`].
    unfinished: HashSet<String>,
    selector: AlbumSelector,
    /// Named albums that match no album kei ever knew, so each may be one
    /// kei cannot place.
    unmatched: Vec<String>,
    /// Folders chosen this plan for selected albums that have none fixed
    /// yet. Each is fixed when the album's first copy is planned.
    assigned: HashMap<(String, String), Vec<String>>,
}

/// What kei knows about an album a photo is in. A photo's membership can
/// name an album iCloud never sends, or sends without its name or a folder
/// above it, so each case needs its own answer.
pub(super) enum AlbumFact {
    /// The album, its name or a folder above it is missing, and its zone is
    /// still being read.
    Expected,
    /// One of those is missing although the zone was read to the end, as
    /// when it was deleted for good and what pointed at it was left behind.
    Missing,
    /// Deleted, a folder that holds albums, or not chosen by the settings.
    NotSelected,
    Selected {
        folder: Vec<String>,
    },
}

/// An album without a fixed folder, and the ` (N)` variant it is given.
struct Claimant {
    album: (String, String),
    /// The folder its current name gives.
    base: Vec<String>,
    ordinal: Option<usize>,
}

impl Albums {
    pub(super) fn new(
        rows: Vec<AlbumRow>,
        selector: &AlbumSelector,
        unfinished: &HashSet<String>,
    ) -> Self {
        let rows: HashMap<_, _> = rows
            .into_iter()
            .map(|row| ((row.zone.clone(), row.name.clone()), row))
            .collect();
        let live = placed_albums(&rows, false);
        let unmatched = unmatched_names(selector, &rows, &live).missing;
        let selected = live
            .into_iter()
            .filter(|(_, components)| {
                components
                    .as_ref()
                    .is_some_and(|components| selects(selector, components))
            })
            .map(|(key, _)| key.clone())
            .collect();
        Self {
            selected,
            unfinished: unfinished.clone(),
            selector: selector.clone(),
            unmatched,
            assigned: HashMap::new(),
            rows,
        }
    }

    /// Choose a folder for every selected album that has none fixed, so that
    /// no two live albums share one. An album takes its name's folder unless
    /// another album holds it; albums with the same name share out that
    /// folder and its ` (N)` variants, and a variant that is another
    /// unfixed album's own name is left for that album. After an upgrade or
    /// a reset each album takes the variant most of its carried-over copies are in,
    /// found where `template` puts album folders; the rest take the lowest
    /// free variant in record-name order.
    pub(super) async fn assign_folders(
        &mut self,
        state: &State,
        directory: &Path,
        template: &str,
    ) -> anyhow::Result<()> {
        let mut held: HashSet<Vec<String>> = self
            .rows
            .values()
            .filter(|row| !row.deleted && !row.is_folder)
            .filter_map(|row| row.folder.as_deref().map(folder_key))
            .collect();
        let mut unfixed: Vec<&(String, String)> = self
            .selected
            .iter()
            .filter(|key| self.rows.get(*key).is_some_and(|row| row.folder.is_none()))
            .collect();
        unfixed.sort();
        // Albums by the folder their name gives, each with its own spelling.
        let mut groups: BTreeMap<Vec<String>, Vec<Claimant>> = BTreeMap::new();
        for key in unfixed {
            let Some(base) = components(&self.rows, key) else {
                continue;
            };
            groups.entry(folder_key(&base)).or_default().push(Claimant {
                album: key.clone(),
                base,
                ordinal: None,
            });
        }
        let reserved: HashSet<Vec<String>> = groups.keys().cloned().collect();
        let upgrading = state.has_imported().await?;
        let anchor = album_anchor(template);
        for mut claimants in groups.into_values() {
            // `(copies, ordinal, album, as written)` for each variant holding
            // an album's carried-over copies. `as written` says some of them
            // are in a folder spelled exactly as the album's own variant, and
            // listed under that spelling on disk.
            let mut scores = Vec::new();
            if upgrading {
                let mut listings = Listings::new();
                for claimant in &claimants {
                    let (zone, album) = &claimant.album;
                    let mut counts: BTreeMap<usize, (usize, bool)> = BTreeMap::new();
                    for path in state.imported_paths_for_album(zone, album).await? {
                        let Some((ordinal, written)) =
                            ordinal_in(&path, &claimant.base, anchor.as_deref())
                        else {
                            continue;
                        };
                        let own =
                            written.ends_with(&disk_folder(&with_ordinal(&claimant.base, ordinal)));
                        let exact = own
                            && listed_as_written(directory, &written, &mut listings)
                                .await
                                .unwrap_or(false);
                        let count = counts.entry(ordinal).or_default();
                        count.0 += 1;
                        count.1 |= exact;
                    }
                    for (ordinal, (copies, exact)) in counts {
                        if !held.contains(&folder_key(&with_ordinal(&claimant.base, ordinal))) {
                            scores.push((copies, ordinal, claimant.album.clone(), exact));
                        }
                    }
                }
            }
            // Most copies first, then the lower variant, then record-name order.
            scores.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
            // The variants taken in this group: by an album whose copies are
            // not in its own spelling (`None`), or by the spellings of albums
            // whose copies are. Albums whose names differ only by case or
            // Unicode form keep folders an earlier release gave each of them
            // when the download folder lists both spellings, since they are
            // then separate folders; paths already chosen never move.
            let mut used: HashMap<usize, Option<HashSet<Vec<String>>>> = HashMap::new();
            for (_, ordinal, album, exact) in scores {
                let Some(claimant) = claimants
                    .iter_mut()
                    .find(|claimant| claimant.album == album && claimant.ordinal.is_none())
                else {
                    continue;
                };
                let spelling = disk_folder(&with_ordinal(&claimant.base, ordinal));
                match (used.get_mut(&ordinal), exact) {
                    (None, false) => {
                        used.insert(ordinal, None);
                    }
                    (None, true) => {
                        used.insert(ordinal, Some(HashSet::from([spelling])));
                    }
                    (Some(Some(spellings)), true) => {
                        if !spellings.insert(spelling) {
                            continue;
                        }
                    }
                    (Some(_), _) => continue,
                }
                claimant.ordinal = Some(ordinal);
            }
            for claimant in claimants {
                let ordinal = claimant.ordinal.unwrap_or_else(|| {
                    // This ends: each ordinal gives another folder key, and
                    // finitely many are taken.
                    let taken = |ordinal: usize| {
                        let key = folder_key(&with_ordinal(&claimant.base, ordinal));
                        used.contains_key(&ordinal)
                            || held.contains(&key)
                            || (ordinal > 0 && reserved.contains(&key))
                    };
                    let mut ordinal = 0;
                    while taken(ordinal) {
                        ordinal += 1;
                    }
                    used.insert(ordinal, None);
                    ordinal
                });
                let folder = with_ordinal(&claimant.base, ordinal);
                held.insert(folder_key(&folder));
                self.assigned.insert(claimant.album, folder);
            }
        }
        Ok(())
    }

    /// What kei knows about an album a photo is in.
    pub(super) fn fact(&self, zone: &str, album: &str) -> AlbumFact {
        let key = (zone.to_owned(), album.to_owned());
        if self
            .rows
            .get(&key)
            .is_some_and(|row| row.deleted || row.is_folder)
        {
            return AlbumFact::NotSelected;
        }
        // Without its current name and place the album cannot be matched
        // against the selection, even when its folder is fixed.
        match components(&self.rows, &key) {
            Some(_) if !self.selected.contains(&key) => AlbumFact::NotSelected,
            Some(current) => AlbumFact::Selected {
                folder: self.folder(zone, album).unwrap_or(current),
            },
            None if self.unfinished.contains(zone) => AlbumFact::Expected,
            None => AlbumFact::Missing,
        }
    }

    /// Whether the settings may select an album whose fact is
    /// [`AlbumFact::Missing`]. One that lacks only a folder above it still
    /// has its own name, which can select it or rule it out.
    pub(super) fn may_select_missing(&self, zone: &str, album: &str) -> bool {
        let title = self
            .rows
            .get(&(zone.to_owned(), album.to_owned()))
            .and_then(|row| row.title.as_ref());
        match (&self.selector, title) {
            (AlbumSelector::None, _) => false,
            (AlbumSelector::All { .. }, None) => true,
            (AlbumSelector::Named { .. }, None) => !self.unmatched.is_empty(),
            (AlbumSelector::All { .. }, Some(title)) => {
                selects(&self.selector, std::slice::from_ref(title))
            }
            (AlbumSelector::Named { excluded, .. }, Some(title)) => {
                let below_a_folder = format!("/{title}");
                selects(&self.selector, std::slice::from_ref(title))
                    || (!excluded.contains(title)
                        && self
                            .unmatched
                            .iter()
                            .any(|name| name.ends_with(&below_a_folder)))
            }
        }
    }

    /// The album's fixed folder, else the one chosen this plan, else its
    /// current components.
    pub(super) fn folder(&self, zone: &str, album: &str) -> Option<Vec<String>> {
        let key = (zone.to_owned(), album.to_owned());
        let row = self.rows.get(&key)?;
        row.folder
            .clone()
            .or_else(|| self.assigned.get(&key).cloned())
            .or_else(|| components(&self.rows, &key))
    }
}

/// A folder's components as they are written to disk.
fn disk_folder(folder: &[String]) -> Vec<String> {
    folder
        .iter()
        .map(|component| paths::sanitize_path_component(component))
        .collect()
}

/// How a folder compares with another: its components as they are written
/// to disk, by the key new paths are compared by ([`paths::path_key`]),
/// since many filesystems ignore case and Unicode form.
pub(super) fn folder_key(folder: &[String]) -> Vec<String> {
    disk_folder(folder)
        .iter()
        .map(|component| paths::path_key(component))
        .collect()
}

/// `folder` with ` (N)` after its last component, as the previous release
/// named a second album with the same name. Ordinal 0 is `folder` itself.
/// A name too long to take the suffix is shortened first, since the suffix
/// would be cut off on disk: each ordinal gives another [`folder_key`].
pub(super) fn with_ordinal(folder: &[String], ordinal: usize) -> Vec<String> {
    let mut out = folder.to_vec();
    if ordinal > 0
        && let Some(last) = out.last_mut()
    {
        let suffix = format!(" ({ordinal})");
        let room = paths::MAX_FILENAME_BYTES.saturating_sub(suffix.len());
        last.truncate(last.floor_char_boundary(room));
        last.push_str(&suffix);
    }
    out
}

/// The folders above an album's folder in a saved path, from the album
/// template: a name, or `None` for one a token such as `{library}` or a
/// date fills. `None` overall when the album's folder is not a whole path
/// component, so it can sit anywhere.
pub(super) fn album_anchor(template: &str) -> Option<Vec<Option<String>>> {
    let (prefix, rest) = paths::strip_python_wrapper(template).split_once(paths::TOKEN_ALBUM)?;
    if !(prefix.is_empty() || prefix.ends_with('/')) || !(rest.is_empty() || rest.starts_with('/'))
    {
        return None;
    }
    Some(
        prefix
            .split('/')
            .filter(|component| !component.is_empty())
            .map(|component| (!component.contains(['{', '%'])).then(|| component.to_owned()))
            .collect(),
    )
}

/// Which ` (N)` variant of the album folder `base` holds `path`, with 0 for
/// `base` itself, and the folders of `path` down to that variant as they are
/// written there. The folder is looked for where `anchor` puts it, or
/// anywhere without one. Names compare by their keys.
pub(super) fn ordinal_in(
    path: &str,
    base: &[String],
    anchor: Option<&[Option<String>]>,
) -> Option<(usize, Vec<String>)> {
    let (parent, _file) = path.rsplit_once('/')?;
    let written: Vec<&str> = parent.split('/').collect();
    let dirs: Vec<String> = written.iter().map(|dir| paths::path_key(dir)).collect();
    let base = folder_key(base);
    let (leaf, parents) = base.split_last()?;
    let at = |start: usize| -> Option<usize> {
        let window = dirs.get(start..start.checked_add(base.len())?)?;
        let (found, found_parents) = window.split_last()?;
        if found_parents != parents {
            return None;
        }
        if found == leaf {
            return Some(0);
        }
        found
            .strip_prefix(leaf.as_str())?
            .strip_prefix(" (")?
            .strip_suffix(')')?
            .parse()
            .ok()
            .filter(|ordinal| *ordinal > 0)
    };
    let found = match anchor {
        Some(above) => {
            let found = dirs.get(..above.len())?;
            let matches = found.iter().zip(above).all(|(dir, expected)| {
                expected
                    .as_ref()
                    .is_none_or(|name| *dir == paths::path_key(name))
            });
            let start = above.len();
            if matches {
                at(start).map(|ordinal| (start, ordinal))
            } else {
                None
            }
        }
        None => (0..dirs.len()).find_map(|start| at(start).map(|ordinal| (start, ordinal))),
    };
    let (start, ordinal) = found?;
    let folder = written.get(..start.checked_add(base.len())?)?;
    Some((
        ordinal,
        folder.iter().map(|dir| (*dir).to_owned()).collect(),
    ))
}

/// The names each folder listed, by the folder's path. Keep it no longer
/// than one planning batch, so it does not go stale.
pub(in crate::sync_core) type Listings = HashMap<PathBuf, HashSet<std::ffi::OsString>>;

/// Whether each component of `relative` is listed in its parent folder under
/// `directory` with exactly that spelling. Storage that ignores case or
/// Unicode form opens a name under another spelling, but lists it only under
/// the one it was created with. Each folder is read once into `listings`,
/// not once for every file in it.
pub(in crate::sync_core) async fn listed_as_written<S: AsRef<str>>(
    directory: &Path,
    relative: &[S],
    listings: &mut Listings,
) -> std::io::Result<bool> {
    let mut dir = directory.to_path_buf();
    for component in relative {
        let component = component.as_ref();
        if !listings.contains_key(&dir) {
            let mut entries = tokio::fs::read_dir(&dir).await?;
            let mut names = HashSet::new();
            while let Some(entry) = entries.next_entry().await? {
                names.insert(entry.file_name());
            }
            listings.insert(dir.clone(), names);
        }
        if !listings
            .get(&dir)
            .is_some_and(|names| names.contains(std::ffi::OsStr::new(component)))
        {
            return Ok(false);
        }
        dir.push(component);
    }
    Ok(true)
}

/// Fixed folders that more than one live album shares, with how many
/// albums share each. Their copies are mixed in one folder; kei leaves
/// them as they are. Folders compare ignoring case only, as before path
/// keys: folders an earlier build fixed that differ by Unicode form are
/// separate folders on most storage, so they are not reported. Folders that
/// differ by case count as one unless `directory` keeps them apart
/// ([`kept_apart`]).
pub(crate) async fn shared_album_folders(
    state: &State,
    directory: Option<&Path>,
) -> anyhow::Result<Vec<(Vec<String>, u64)>> {
    let mut by_folder: BTreeMap<Vec<String>, Vec<(String, Vec<String>)>> = BTreeMap::new();
    for row in state.albums().await? {
        if row.deleted || row.is_folder {
            continue;
        }
        if let Some(folder) = row.folder {
            let key = disk_folder(&folder)
                .iter()
                .map(|component| component.to_lowercase())
                .collect();
            by_folder.entry(key).or_default().push((row.name, folder));
        }
    }
    let mut shared = Vec::new();
    for albums in by_folder.into_values() {
        let mut spellings: BTreeMap<Vec<String>, (Vec<String>, u64)> = BTreeMap::new();
        for (_, folder) in &albums {
            let entry = spellings.entry(disk_folder(folder));
            entry.or_insert_with(|| (folder.clone(), 0)).1 += 1;
        }
        if spellings.len() > 1 && !kept_apart(state, directory, &albums).await? {
            let count = u64::try_from(albums.len())?;
            shared.extend(albums.into_iter().next().map(|(_, folder)| (folder, count)));
        } else {
            shared.extend(spellings.into_values().filter(|(_, albums)| *albums > 1));
        }
    }
    Ok(shared)
}

/// Whether the folders of `albums`, equal but for case, are separate folders
/// on disk (#1469). Storage that ignores case opens a folder under any
/// spelling but lists only the one it was created with, so a spelling that
/// opens without being listed is another album's folder. Copies of two of
/// them recorded in one folder are mixed on any storage. Without a folder to
/// look in, kei cannot tell and does not claim that copies are mixed.
async fn kept_apart(
    state: &State,
    directory: Option<&Path>,
    albums: &[(String, Vec<String>)],
) -> anyhow::Result<bool> {
    let mut listings = Listings::new();
    let mut writers: HashMap<Vec<String>, Vec<String>> = HashMap::new();
    for (name, folder) in albums {
        let written: HashSet<Vec<String>> = state
            .album_copy_paths(name)
            .await?
            .iter()
            .filter_map(|path| ordinal_in(path, folder, None))
            .filter(|(ordinal, _)| *ordinal == 0)
            .map(|(_, written)| written)
            .collect();
        let spelling = disk_folder(folder);
        for written in written {
            let writer = writers
                .entry(written.clone())
                .or_insert_with(|| spelling.clone());
            if *writer != spelling {
                return Ok(false);
            }
            let Some(directory) = directory else {
                continue;
            };
            let opens = tokio::fs::try_exists(directory.join(written.join("/"))).await;
            if opens.unwrap_or(false)
                && !listed_as_written(directory, &written, &mut listings)
                    .await
                    .unwrap_or(true)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Every live album's current path, such as `Travel/Paris`, by zone.
pub(crate) fn album_paths(rows: Vec<AlbumRow>) -> Vec<(String, String)> {
    let rows: HashMap<_, _> = rows
        .into_iter()
        .map(|row| ((row.zone.clone(), row.name.clone()), row))
        .collect();
    let mut out: Vec<(String, String)> = rows
        .iter()
        .filter(|(_, row)| !row.deleted && !row.is_folder)
        .filter_map(|(key, row)| {
            components(&rows, key).map(|components| (row.zone.clone(), components.join("/")))
        })
        .collect();
    out.sort();
    out
}

/// Current names from the top folder down to the album.
pub(super) fn components(
    rows: &HashMap<(String, String), AlbumRow>,
    key: &(String, String),
) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut current = rows.get(key)?;
    loop {
        out.push(current.title.clone()?);
        match &current.parent {
            None => break,
            Some(parent) => current = rows.get(&(current.zone.clone(), parent.clone()))?,
        }
        if out.len() > 32 {
            return None;
        }
    }
    out.reverse();
    Some(out)
}

/// Named albums in `[filters].albums` that match no live album.
#[derive(Default)]
pub(crate) struct UnmatchedNames {
    /// They match no album kei ever knew, so a typo cannot silently leave an
    /// album out. Empty while some album's name is still unknown, since a
    /// missing name may be that album's.
    pub(crate) missing: Vec<String>,
    /// They match an album deleted in iCloud, so there is nothing to find.
    pub(crate) deleted: Vec<String>,
}

pub(crate) async fn unmatched_named_albums(
    state: &State,
    selector: &AlbumSelector,
) -> anyhow::Result<UnmatchedNames> {
    if !matches!(selector, AlbumSelector::Named { .. }) {
        return Ok(UnmatchedNames::default());
    }
    let rows: HashMap<_, _> = state
        .albums()
        .await?
        .into_iter()
        .map(|row| ((row.zone.clone(), row.name.clone()), row))
        .collect();
    let live = placed_albums(&rows, false);
    let mut unmatched = unmatched_names(selector, &rows, &live);
    if live.iter().any(|(_, components)| components.is_none()) {
        unmatched.missing.clear();
    }
    Ok(unmatched)
}

type PlacedAlbum<'a> = (&'a (String, String), Option<Vec<String>>);

/// The [`components`] of every album that is `deleted` or is not, `None` for
/// one kei cannot place.
fn placed_albums(
    rows: &HashMap<(String, String), AlbumRow>,
    deleted: bool,
) -> Vec<PlacedAlbum<'_>> {
    rows.iter()
        .filter(|(_, row)| row.deleted == deleted && !row.is_folder)
        .map(|(key, _)| (key, components(rows, key)))
        .collect()
}

/// Named albums in `selector` that match none of `live`, the live albums of
/// `rows`.
fn unmatched_names(
    selector: &AlbumSelector,
    rows: &HashMap<(String, String), AlbumRow>,
    live: &[PlacedAlbum<'_>],
) -> UnmatchedNames {
    let AlbumSelector::Named { included, .. } = selector else {
        return UnmatchedNames::default();
    };
    let is_one_of = |name: &str, albums: &[PlacedAlbum<'_>]| {
        albums
            .iter()
            .filter_map(|(_, components)| components.as_ref())
            .any(|components| names(name, components))
    };
    let gone = placed_albums(rows, true);
    let (deleted, missing) = included
        .iter()
        .filter(|name| !is_one_of(name, live))
        .cloned()
        .partition(|name| is_one_of(name, &gone));
    UnmatchedNames { missing, deleted }
}

/// `name` selects the album at `components`: its own name, or its full
/// path from the top folder when the name has a `/`.
fn names(name: &str, components: &[String]) -> bool {
    if name.contains('/') {
        components.join("/") == name
    } else {
        components.last().is_some_and(|last| last == name)
    }
}

fn selects(selector: &AlbumSelector, components: &[String]) -> bool {
    let matches = |name: &String| names(name, components);
    match selector {
        AlbumSelector::None => false,
        AlbumSelector::All { excluded } => !excluded.iter().any(matches),
        AlbumSelector::Named { included, excluded } => {
            included.iter().any(matches) && !excluded.iter().any(matches)
        }
    }
}
