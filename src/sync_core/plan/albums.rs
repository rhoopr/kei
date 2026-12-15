//! Album folders: which folder each album gets, and which albums a
//! selection names.

use super::super::state::{AlbumRow, State};
use crate::download::paths;
use crate::selection::AlbumSelector;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Album rows with their resolved selection, keyed by `(zone, album)`.
pub(super) struct Albums {
    pub(super) rows: HashMap<(String, String), AlbumRow>,
    selected: HashSet<(String, String)>,
    /// Folders chosen this plan for selected albums that have none fixed
    /// yet. Each is fixed when the album's first copy is planned.
    assigned: HashMap<(String, String), Vec<String>>,
    /// Selected albums no free folder was found for. Their photos wait.
    blocked: HashSet<(String, String)>,
}

/// An album without a fixed folder, and the ` (N)` variant it is given.
struct Claimant {
    album: (String, String),
    /// The folder its current name gives.
    base: Vec<String>,
    ordinal: Option<usize>,
}

/// Collision ordinals tried for one album folder.
pub(super) const MAX_FOLDER_ORDINAL: usize = 1000;

impl Albums {
    pub(super) fn new(rows: Vec<AlbumRow>, selector: &AlbumSelector) -> Self {
        let rows: HashMap<_, _> = rows
            .into_iter()
            .map(|row| ((row.zone.clone(), row.name.clone()), row))
            .collect();
        let selected = rows
            .iter()
            .filter(|(_, row)| !row.deleted && !row.is_folder)
            .filter(|(key, _)| {
                components(&rows, key).is_some_and(|components| selects(selector, &components))
            })
            .map(|(key, _)| key.clone())
            .collect();
        Self {
            rows,
            selected,
            assigned: HashMap::new(),
            blocked: HashSet::new(),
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
            let Some(first) = claimants.first() else {
                continue;
            };
            let name = first.base.clone();
            // `(copies, ordinal, album, as written)` for each variant holding
            // an album's carried-over copies. `as written` says some of them
            // are in a folder spelled exactly as the album's own variant, and
            // listed under that spelling on disk.
            let mut scores = Vec::new();
            if upgrading {
                for claimant in &claimants {
                    let (zone, album) = &claimant.album;
                    let mut counts: BTreeMap<usize, (usize, bool)> = BTreeMap::new();
                    let mut listed: HashMap<Vec<String>, bool> = HashMap::new();
                    for path in state.imported_paths_for_album(zone, album).await? {
                        let Some((ordinal, written)) =
                            ordinal_in(&path, &claimant.base, anchor.as_deref())
                        else {
                            continue;
                        };
                        let own =
                            written.ends_with(&disk_folder(&with_ordinal(&claimant.base, ordinal)));
                        let exact = own
                            && match listed.get(&written) {
                                Some(listed) => *listed,
                                None => {
                                    let found = listed_as_written(directory, &written)
                                        .await
                                        .unwrap_or(false);
                                    listed.insert(written, found);
                                    found
                                }
                            };
                        let count = counts.entry(ordinal).or_default();
                        count.0 += 1;
                        count.1 |= exact;
                    }
                    for (ordinal, (copies, exact)) in counts {
                        if ordinal <= MAX_FOLDER_ORDINAL
                            && !held.contains(&folder_key(&with_ordinal(&name, ordinal)))
                        {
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
            for claimant in &mut claimants {
                if claimant.ordinal.is_none() {
                    claimant.ordinal = (0..=MAX_FOLDER_ORDINAL).find(|ordinal| {
                        let key = folder_key(&with_ordinal(&name, *ordinal));
                        !used.contains_key(ordinal)
                            && !held.contains(&key)
                            && (*ordinal == 0 || !reserved.contains(&key))
                    });
                    if let Some(ordinal) = claimant.ordinal {
                        used.insert(ordinal, None);
                    }
                }
            }
            for claimant in claimants {
                match claimant.ordinal {
                    Some(ordinal) => {
                        let folder = with_ordinal(&claimant.base, ordinal);
                        held.insert(folder_key(&folder));
                        self.assigned.insert(claimant.album, folder);
                    }
                    None => {
                        self.blocked.insert(claimant.album);
                    }
                }
            }
        }
        if !self.blocked.is_empty() {
            tracing::warn!(
                albums = self.blocked.len(),
                "Some albums share a name with too many others to get a folder of their own; \
                 their photos wait"
            );
        }
        Ok(())
    }

    /// The album has a fixed folder, or a name for it and every parent.
    pub(super) fn resolved(&self, zone: &str, album: &str) -> bool {
        self.folder(zone, album).is_some()
    }

    /// Live albums whose name or parent iCloud has not reported.
    pub(super) fn unresolved(&self) -> usize {
        self.rows
            .iter()
            .filter(|(key, row)| {
                !row.deleted
                    && !row.is_folder
                    && row.folder.is_none()
                    && components(&self.rows, key).is_none()
            })
            .count()
    }

    pub(super) fn selected(&self, zone: &str, album: &str) -> bool {
        self.selected.contains(&(zone.to_owned(), album.to_owned()))
    }

    /// The album's fixed folder, else the one chosen this plan, else its
    /// current components.
    pub(super) fn folder(&self, zone: &str, album: &str) -> Option<Vec<String>> {
        let key = (zone.to_owned(), album.to_owned());
        let row = self.rows.get(&key)?;
        if row.folder.is_none() && self.blocked.contains(&key) {
            return None;
        }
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
pub(super) fn with_ordinal(folder: &[String], ordinal: usize) -> Vec<String> {
    let mut out = folder.to_vec();
    if ordinal > 0
        && let Some(last) = out.last_mut()
    {
        *last = format!("{last} ({ordinal})");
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

/// Whether each component of `relative` is listed in its parent folder under
/// `directory` with exactly that spelling. Storage that ignores case or
/// Unicode form opens a name under another spelling, but lists it only under
/// the one it was created with.
pub(super) async fn listed_as_written<S: AsRef<str>>(
    directory: &Path,
    relative: &[S],
) -> std::io::Result<bool> {
    let mut dir = directory.to_path_buf();
    for component in relative {
        let component = component.as_ref();
        let mut entries = tokio::fs::read_dir(&dir).await?;
        let mut listed = false;
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_name() == std::ffi::OsStr::new(component) {
                listed = true;
                break;
            }
        }
        if !listed {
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
/// separate folders on most storage, so they are not reported.
pub(crate) async fn shared_album_folders(state: &State) -> anyhow::Result<Vec<(Vec<String>, u64)>> {
    let mut by_folder: BTreeMap<Vec<String>, (Vec<String>, u64)> = BTreeMap::new();
    for row in state.albums().await? {
        if row.deleted || row.is_folder {
            continue;
        }
        if let Some(folder) = row.folder {
            let key: Vec<String> = folder
                .iter()
                .map(|component| paths::sanitize_path_component(component).to_lowercase())
                .collect();
            by_folder.entry(key).or_insert_with(|| (folder, 0)).1 += 1;
        }
    }
    Ok(by_folder
        .into_values()
        .filter(|(_, albums)| *albums > 1)
        .collect())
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

/// Named albums that match no live album, so a typo in `[filters].albums`
/// cannot silently leave an album out. Empty while some album's name is
/// still unknown, since a missing name may be that album's.
pub(crate) async fn missing_named_albums(
    state: &State,
    selector: &AlbumSelector,
) -> anyhow::Result<Vec<String>> {
    let AlbumSelector::Named { included, .. } = selector else {
        return Ok(Vec::new());
    };
    let rows: HashMap<_, _> = state
        .albums()
        .await?
        .into_iter()
        .map(|row| ((row.zone.clone(), row.name.clone()), row))
        .collect();
    let Some(live) = rows
        .iter()
        .filter(|(_, row)| !row.deleted && !row.is_folder)
        .map(|(key, _)| components(&rows, key))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(Vec::new());
    };
    Ok(included
        .iter()
        .filter(|name| !live.iter().any(|components| names(name, components)))
        .cloned()
        .collect())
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
