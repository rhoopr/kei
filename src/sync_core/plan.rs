//! Turn catalog facts into the local copies kei owes.
//!
//! A copy's path is chosen once, when its row is created, and never changes.
//! With primary naming, the rendition at the plain name follows edits and
//! reverts while the path stays.
//! An album's folder is fixed the first time a copy is planned into it, so
//! renaming the album in iCloud moves nothing. Two albums never share a
//! folder: a later album with the same name gets ` (1)`, ` (2)` and so on,
//! and after an upgrade an album keeps the folder its saved copies are in.
//! Copies that stop being wanted keep their files.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::download::core_io::{ExpectedFile, expected_files};
use crate::download::filter::PathDerivationConfig;
use crate::download::paths;
use crate::icloud::photos::asset::PhotoAsset;
use crate::icloud::photos::feed::{SmartRule, in_derived_smart_folder, smart_rule, stored_asset};
use crate::icloud::photos::smart_folders::{sensitive_smart_folder_names, smart_folder_names};
use crate::selection::{AlbumSelector, SmartFolderSelector};

use super::CoreConfig;
use super::state::{
    AlbumRow, DirtyAsset, DirtyPart, FileRow, FileState, GivenUpClaim, ImportedCopy, LeftoverLink,
    State, WantedFile,
};

const BATCH: usize = 256;
/// `files.album` prefix for smart folder copies.
pub(crate) const SMART_KEY_PREFIX: &str = "smart:";
/// Upper bound on collision suffixes tried for one path.
const MAX_ORDINAL: u64 = 1000;
/// `burstFlags` bits of a frame the user kept and of a burst's key frame.
/// The meanings are read from libraries compared with the Photos app; a
/// frame with either bit, or with no flags, is never left out because of
/// another frame of its burst, only as a merged copy.
const BURST_KEPT: i64 = 8;
const BURST_KEY: i64 = 16;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlanStats {
    pub(crate) planned: u64,
    /// Assets that cannot be planned yet, such as one whose master or album
    /// iCloud has not reported. They stay marked and are retried.
    pub(crate) waiting: u64,
    /// Merged duplicates and unpicked burst frames the Photos app does not
    /// show, whose photo another saved record holds. They get no copies;
    /// copies already saved stay on disk.
    pub(crate) folded: u64,
    /// Merged duplicates and burst frames the library view leaves out but
    /// no other saved record stands for, so they are saved.
    pub(crate) unmatched: u64,
    /// Planned photos that iCloud sent without a capture date. Their copies
    /// go to `unknown-date` folders and get no capture date written.
    pub(crate) undated: u64,
    /// Leftover files given back to the photos deleted in iCloud they
    /// belong to (#1166).
    pub(crate) linked: u64,
    /// Files found at a planned name that more than one photo could own,
    /// since the photos share the name and size. No photo adopts them.
    pub(crate) contested: u64,
}

impl PlanStats {
    pub(crate) fn add(&mut self, other: Self) {
        self.planned += other.planned;
        self.waiting += other.waiting;
        self.folded += other.folded;
        self.unmatched += other.unmatched;
        self.undated += other.undated;
        self.linked += other.linked;
        self.contested += other.contested;
    }
}

/// Which of a zone's marked assets [`plan_zone`] plans.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Pass<'a> {
    /// Every asset except live merged duplicates and burst frames. It runs
    /// for every zone before [`Pass::Foldable`], so the photos those records
    /// stand for are planned first.
    Ordinary,
    /// Live merged duplicates and burst frames, against the zone's library
    /// view when it was read in full this cycle.
    Foldable {
        view: Option<&'a HashSet<String>>,
        zones: Zones<'a>,
    },
}

/// The zones of this cycle, for the records a merged copy names.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Zones<'a> {
    /// Zones whose ordinary photos were planned this cycle: only their
    /// records can stand for a merged copy.
    pub(crate) planned: &'a HashSet<String>,
    /// Selected zones. A merged copy naming a record in one that was not
    /// planned this cycle waits for it.
    pub(crate) selected: &'a HashSet<String>,
}

/// One walk over a zone's marked assets.
#[derive(Clone, Copy)]
enum Step<'a> {
    Ordinary,
    /// Merged and burst records the library view lists, or all of them
    /// without a view.
    Shown(Option<&'a HashSet<String>>),
    /// Merged and burst records the library view leaves out.
    LeftOut(&'a HashSet<String>, Zones<'a>),
}

/// Whether another saved record holds a left-out record's photo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stood {
    For,
    Not,
    /// Not known this cycle: the record it names is in a selected zone that
    /// was not planned.
    Unknown,
}

/// One asset's planned copies.
struct Planned {
    wanted: Vec<WantedFile>,
    /// iCloud sent no capture date, and the asset has copies.
    undated: bool,
    /// Plan the asset again next cycle: a carried-over copy of the deleted
    /// photo may still be kept once its album's name is known.
    again: bool,
}

/// Plan the marked assets of a zone that `pass` covers.
///
/// A merged duplicate or burst frame is left out only when iCloud's library
/// view, read in full this cycle (see
/// [`PhotoLibrary::library_view_members`]), leaves it out and another saved
/// record holds its photo: the record its `remappedRef` names, or another
/// frame of its burst that the view lists. Otherwise it is planned like any
/// other photo, so nothing is left out on missing information.
///
/// [`PhotoLibrary::library_view_members`]: crate::icloud::photos::PhotoLibrary::library_view_members
// CONTRACT: REPEAT_CYCLE_IS_QUIET
// Only assets marked by a change in iCloud or in the settings are planned.
// A cycle with neither reads the feed from its saved position, plans
// nothing, looks nothing up and downloads nothing.
pub(crate) async fn plan_zone(
    state: &State,
    zone: &str,
    config: &CoreConfig,
    pass: Pass<'_>,
) -> anyhow::Result<PlanStats> {
    let mut albums = Albums::new(state.albums().await?, &config.albums);
    albums
        .assign_folders(
            state,
            &config.directory,
            &config.paths.folder_structure_albums,
        )
        .await?;
    let smart = selected_smart_folders(&config.smart_folders);
    let mut stats = PlanStats::default();
    let walk = Walk {
        state,
        zone,
        config,
        albums: &albums,
        smart: &smart,
        upgrading: state.has_imported().await?,
    };
    match pass {
        Pass::Ordinary => walk.plan(Step::Ordinary, &mut stats).await?,
        Pass::Foldable { view, zones } => {
            // Listed records first: a listed frame stands for the frames
            // of its burst that the view leaves out.
            walk.plan(Step::Shown(view), &mut stats).await?;
            if let Some(view) = view {
                walk.plan(Step::LeftOut(view, zones), &mut stats).await?;
            }
        }
    }
    if stats.contested > 0 {
        tracing::warn!(
            zone,
            files = stats.contested,
            "Some files in the download folder could belong to more than one photo, because \
             the photos have the same name and size. kei left those files as they are and \
             downloads each of those photos under a new name. Nothing is needed from you."
        );
    }
    let unresolved = albums.unresolved();
    if matches!(pass, Pass::Ordinary)
        && unresolved > 0
        && !matches!(config.albums, AlbumSelector::None)
    {
        tracing::warn!(
            zone,
            albums = unresolved,
            waiting = stats.waiting,
            "Some albums arrived without a name; their photos wait until iCloud reports it"
        );
    }
    Ok(stats)
}

/// What one walk over a zone's marked assets plans with.
struct Walk<'a> {
    state: &'a State,
    zone: &'a str,
    config: &'a CoreConfig,
    albums: &'a Albums,
    smart: &'a [(String, SmartRule)],
    /// Carried-over copies are still waiting to be taken over.
    upgrading: bool,
}

impl Walk<'_> {
    async fn plan(&self, step: Step<'_>, stats: &mut PlanStats) -> anyhow::Result<()> {
        let (state, zone) = (self.state, self.zone);
        let part = match step {
            Step::Ordinary => DirtyPart::Ordinary,
            Step::Shown(_) | Step::LeftOut(..) => DirtyPart::Foldable,
        };
        let mut after = String::new();
        let mut progress = super::progress::Progress::start();
        loop {
            if progress.due() && *stats != PlanStats::default() {
                tracing::info!(
                    zone,
                    planned = stats.planned,
                    waiting = stats.waiting,
                    "Planning copies"
                );
            }
            let batch = state
                .dirty_assets_in(zone, &after, BATCH, Some(part))
                .await?;
            let Some(last) = batch.last() else {
                break;
            };
            after.clone_from(&last.name);
            // One transaction per batch. Paths chosen earlier in the batch
            // are not in the state yet, so the batch tracks them itself.
            let mut taken = Taken::default();
            let mut plans = Vec::with_capacity(batch.len());
            for asset in batch {
                let mut unmatched = false;
                match step {
                    Step::Ordinary => {}
                    Step::Shown(view) => {
                        if left_out(&asset, view) {
                            continue;
                        }
                    }
                    Step::LeftOut(view, zones) => {
                        if !left_out(&asset, Some(view)) {
                            continue;
                        }
                        match stood_for(state, zone, &asset, view, zones).await? {
                            // Its copies stop being wanted; files already
                            // saved stay.
                            Stood::For => {
                                stats.folded += 1;
                                plans.push((asset.name, Vec::new(), false));
                                continue;
                            }
                            Stood::Not => unmatched = true,
                            Stood::Unknown => {
                                stats.waiting += 1;
                                continue;
                            }
                        }
                    }
                }
                match plan_asset(
                    state,
                    zone,
                    self.config,
                    self.albums,
                    self.smart,
                    &asset,
                    &mut taken,
                    self.upgrading,
                )
                .await?
                {
                    Some(planned) => {
                        stats.undated += u64::from(planned.undated);
                        stats.unmatched += u64::from(unmatched);
                        plans.push((asset.name, planned.wanted, planned.again));
                    }
                    None => stats.waiting += 1,
                }
            }
            stats.planned += plans.len() as u64;
            stats.contested += taken.contested.len() as u64;
            // A claim given up earlier in this batch is not in the state
            // yet: its copy is planned at its new name instead.
            let mut given_up = Vec::new();
            for claim in taken.given_up {
                let Some(id) = claim.row else {
                    for file in plans.iter_mut().flat_map(|(_, wanted, _)| wanted) {
                        if file.adopt && file.path == claim.from {
                            file.path.clone_from(&claim.to);
                            file.adopt = false;
                        }
                    }
                    continue;
                };
                given_up.push(GivenUpClaim {
                    id,
                    from: claim.from,
                    to: claim.to,
                });
            }
            // A record the view leaves out never stands for another.
            let stand_in = !matches!(step, Step::LeftOut(..));
            state.apply_plans(zone, plans, stand_in, given_up).await?;
        }
        Ok(())
    }
}

/// Where a copy goes: its key in `files` and the path rules for it.
struct Placement {
    key: String,
    /// The album whose folder this copy fixes, as `(zone, album)`.
    album: Option<(String, String)>,
    config: PathDerivationConfig,
}

/// A merged duplicate or burst frame that the Photos app does not show: it
/// is in the library by its own flags, but iCloud's library view, read in
/// full this cycle, leaves it out. Without that view nothing is left out.
fn left_out(asset: &DirtyAsset, library_view: Option<&HashSet<String>>) -> bool {
    asset.foldable
        && !asset.hidden
        && !asset.deleted
        && !asset.purged
        && !asset.sparse
        && library_view.is_some_and(|view| !view.contains(&asset.name))
}

/// What a merged or burst record says about the photo it stands for.
#[derive(Debug, Default, PartialEq, Eq)]
struct FoldFacts {
    /// `burstId`, when `burstFlags` marks the frame as one nobody kept.
    unpicked_burst: Option<String>,
    /// The record `remappedRef` names, as `(zone, name)`.
    remap: Option<(String, String)>,
}

impl FoldFacts {
    fn of(zone: &str, body: &str) -> Self {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(body) else {
            return Self::default();
        };
        let text = |pointer: &str| record.pointer(pointer).and_then(serde_json::Value::as_str);
        let flags = record
            .pointer("/fields/burstFlags/value")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let unpicked = flags != 0 && flags & (BURST_KEPT | BURST_KEY) == 0;
        Self {
            unpicked_burst: text("/fields/burstId/value")
                .filter(|_| unpicked)
                .map(str::to_owned),
            remap: text("/fields/remappedRef/value/recordName").map(|name| {
                let target_zone = text("/fields/remappedRef/value/zoneID/zoneName").unwrap_or(zone);
                (target_zone.to_owned(), name.to_owned())
            }),
        }
    }
}

/// Whether another saved record holds the photo that `asset`, left out of
/// the library view, stands for: the record its `remappedRef` names in a
/// zone planned this cycle, or, for an unpicked burst frame, another frame
/// of its burst. A stand-in that is itself a merged or burst record counts
/// only while the view lists it, so two left-out records never stand for
/// each other.
async fn stood_for(
    state: &State,
    zone: &str,
    asset: &DirtyAsset,
    view: &HashSet<String>,
    zones: Zones<'_>,
) -> anyhow::Result<Stood> {
    let mut facts = FoldFacts::of(zone, &asset.asset_body);
    // A selected zone that was not planned this cycle may not be up to
    // date yet, and an unselected one holds copies no longer kept up.
    let waits = facts.remap.as_ref().is_some_and(|(target_zone, _)| {
        !zones.planned.contains(target_zone) && zones.selected.contains(target_zone)
    });
    facts.remap = facts
        .remap
        .filter(|(target_zone, _)| zones.planned.contains(target_zone));
    if facts.unpicked_burst.is_none() && facts.remap.is_none() {
        return Ok(if waits { Stood::Unknown } else { Stood::Not });
    }
    let covers = state
        .fold_covers(zone, &asset.name, facts.unpicked_burst, facts.remap.clone())
        .await?;
    if let (Some(foldable), Some((target_zone, target))) = (covers.target, &facts.remap)
        && (!foldable || (target_zone == zone && view.contains(target)))
    {
        return Ok(Stood::For);
    }
    if covers.frames.iter().any(|frame| view.contains(frame)) {
        Ok(Stood::For)
    } else if waits {
        Ok(Stood::Unknown)
    } else {
        Ok(Stood::Not)
    }
}

/// Where one asset's copies go. `None` means it must wait for more facts.
async fn plan_asset(
    state: &State,
    zone: &str,
    config: &CoreConfig,
    albums: &Albums,
    smart: &[(String, SmartRule)],
    asset: &DirtyAsset,
    taken: &mut Taken,
    upgrading: bool,
) -> anyhow::Result<Option<Planned>> {
    let nothing = Planned {
        wanted: Vec::new(),
        undated: false,
        again: false,
    };
    if asset.sparse {
        return Ok(Some(nothing));
    }
    // CONTRACT: UNKNOWN_PROVIDER_IDENTITY_REMAINS_PENDING
    // Without its master record a photo stays dirty and is planned later.
    let Some(master) = &asset.master_body else {
        return Ok(if asset.purged { Some(nothing) } else { None });
    };
    let photo = match stored_asset(master, &asset.asset_body) {
        Ok(photo) => photo,
        Err(error) => {
            tracing::warn!(error = %error, "Could not read the iCloud details kei saved for a photo; kei tries it again next cycle");
            return Ok(if asset.purged { Some(nothing) } else { None });
        }
    };
    let live = if asset.purged {
        Vec::new()
    } else {
        match placements(config, zone, albums, smart, asset, &photo, asset.deleted) {
            Some(live) => live,
            None => return Ok(None),
        }
    };
    // A photo deleted in iCloud keeps the copies the previous release saved
    // where it would be placed if it were not deleted. They stay in the
    // catalog, not wanted, instead of becoming leftovers (#1166).
    let gone = asset.deleted || asset.purged;
    let (kept_placements, again) = if gone {
        match placements(config, zone, albums, smart, asset, &photo, false) {
            Some(mut kept) => {
                kept.retain(|placement| live.iter().all(|other| other.key != placement.key));
                (kept, false)
            }
            // An album's name is not known yet. The photo's copies stop
            // being wanted now; while a carried-over copy could still be
            // kept, the photo is planned again next cycle.
            None => (Vec::new(), state.has_imported().await?),
        }
    } else {
        (Vec::new(), false)
    };

    let existing = state.files_for_asset(zone, &asset.name).await?;
    let mut claimed = HashSet::new();
    let mut wanted = Vec::new();
    for placement in live {
        let files = expected_files(&photo, &placement.config);
        let other_days = other_days(config, &photo, &placement.config, upgrading)?;
        if !files.is_empty()
            && let Some((album_zone, album)) = &placement.album
            && let Some(folder) = albums.folder(album_zone, album)
        {
            state.fix_album_folder(album_zone, album, &folder).await?;
        }
        for file in files {
            let relative = relative_path(&config.directory, &file.path)?;
            let mut imported = None;
            let mut row = None;
            let mut missing = false;
            let (path, adopt) =
                if let Some(existing) = matching_row(&existing, &claimed, &placement.key, &file) {
                    claimed.insert(existing.id);
                    row = Some(existing.id);
                    missing = comes_back_without_file(&config.directory, existing).await;
                    (existing.path.clone(), false)
                } else if let Some(copy) = carried_over(
                    state,
                    &config.directory,
                    [photo.id(), photo.asset_record_name()],
                    file.rendition,
                    &relative,
                    &other_days,
                    taken,
                )
                .await?
                {
                    let path = copy.path.clone();
                    imported = Some(copy);
                    (path, false)
                } else {
                    choose_path(
                        state,
                        &config.directory,
                        &relative,
                        Collision {
                            zone,
                            asset: &asset.name,
                            size: file.size,
                            checksum: &file.checksum,
                            asset_id: photo.id(),
                            size_suffix: size_suffix_first(config, file.rendition),
                        },
                        taken,
                    )
                    .await?
                };
            taken.insert(&path);
            if adopt {
                taken.adopted.insert(
                    path.clone(),
                    Claim {
                        asset: asset.name.clone(),
                        asset_id: photo.id().to_owned(),
                        size: file.size,
                        checksum: file.checksum.clone(),
                    },
                );
            }
            wanted.push(WantedFile {
                rendition: file.rendition.to_owned(),
                album: placement.key.clone(),
                slot: file.slot.to_owned(),
                row,
                path,
                size: file.size,
                checksum: file.checksum,
                adopt,
                missing,
                imported,
                kept: false,
            });
        }
    }
    for placement in kept_placements {
        let other_days = other_days(config, &photo, &placement.config, upgrading)?;
        for file in expected_files(&photo, &placement.config) {
            // A row this placement already has stays as it is: not wanted.
            if let Some(existing) = matching_row(&existing, &claimed, &placement.key, &file) {
                claimed.insert(existing.id);
                continue;
            }
            let relative = relative_path(&config.directory, &file.path)?;
            let Some(copy) = carried_over(
                state,
                &config.directory,
                [photo.id(), photo.asset_record_name()],
                file.rendition,
                &relative,
                &other_days,
                taken,
            )
            .await?
            else {
                continue;
            };
            if let Some((album_zone, album)) = &placement.album
                && let Some(folder) = albums.folder(album_zone, album)
            {
                state.fix_album_folder(album_zone, album, &folder).await?;
            }
            taken.insert(&copy.path);
            wanted.push(WantedFile {
                rendition: file.rendition.to_owned(),
                album: placement.key.clone(),
                slot: file.slot.to_owned(),
                row: None,
                path: copy.path.clone(),
                size: file.size,
                checksum: file.checksum,
                adopt: false,
                missing: false,
                imported: Some(copy),
                kept: true,
            });
        }
    }
    Ok(Some(Planned {
        undated: photo.created().is_none() && wanted.iter().any(|file| !file.kept),
        wanted,
        again,
    }))
}

/// The placements a photo's copies go to. `deleted` is whether to treat the
/// photo as deleted in iCloud. `None` means it must wait for more facts.
fn placements(
    config: &CoreConfig,
    zone: &str,
    albums: &Albums,
    smart: &[(String, SmartRule)],
    asset: &DirtyAsset,
    photo: &PhotoAsset,
    deleted: bool,
) -> Option<Vec<Placement>> {
    // Hidden and recently deleted photos appear only in their own smart folders.
    let in_library = !asset.hidden && !deleted;

    let mut placements: Vec<Placement> = Vec::new();
    // Only a selected album takes a photo out of the unfiled pass, as in
    // earlier releases: a photo whose albums are all unselected or
    // excluded still gets its unfiled copy (#1150).
    let mut in_selected_album = false;
    for (album_zone, album) in &asset.albums {
        let row = albums.rows.get(&(album_zone.clone(), album.clone()))?;
        if row.deleted || row.is_folder {
            continue;
        }
        // An album whose name iCloud has not reported cannot be matched
        // against the selection or given a folder. Hold the photo rather
        // than leave it out of every placement.
        if in_library
            && !matches!(config.albums, AlbumSelector::None)
            && !albums.resolved(album_zone, album)
        {
            return None;
        }
        if !in_library || !albums.selected(album_zone, album) {
            continue;
        }
        in_selected_album = true;
        let folder = albums.folder(album_zone, album)?;
        // `files.album` is the album's record name alone, so one key gets
        // one placement.
        if placements.iter().any(|placement| placement.key == *album) {
            continue;
        }
        placements.push(Placement {
            key: album.clone(),
            album: Some((album_zone.clone(), album.clone())),
            config: album_config(config, zone, &folder),
        });
    }
    let mut in_selected_smart = false;
    for (name, rule) in smart {
        let member = if *rule == SmartRule::Queried {
            in_library && asset.smart.contains(name)
        } else {
            in_derived_smart_folder(*rule, photo, asset.hidden, deleted)
        };
        if member {
            in_selected_smart = true;
            placements.push(Placement {
                key: format!("{SMART_KEY_PREFIX}{name}"),
                album: None,
                config: smart_config(config, zone, name),
            });
        }
    }
    if config.unfiled && in_library && !in_selected_album && !in_selected_smart {
        placements.push(Placement {
            key: String::new(),
            album: None,
            config: unfiled_config(config, zone),
        });
    }
    Some(placements)
}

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

/// A saved copy that was not wanted is wanted again, and its file is gone.
///
/// While a copy is not wanted, its file may be removed by hand, and nothing
/// checks a saved copy's file during a normal sync. So the copy is checked
/// once, as it comes back, and owed again only when its path is confirmed
/// empty (#1160). A leaf symlink counts as present, as in `kei reconcile`.
async fn comes_back_without_file(directory: &Path, row: &FileRow) -> bool {
    if row.wanted || row.state != FileState::Done {
        return false;
    }
    let path = directory.join(&row.path);
    let error = match tokio::fs::symlink_metadata(&path).await {
        Ok(_) => return false,
        // Windows reports a path under a file as not found, where Unix
        // reports "not a directory", so not found proves the copy is gone
        // only when the nearest part of the path that exists is a folder.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            match nearest_existing_ancestor_is_dir(directory, &path).await {
                Ok(true) => return true,
                Ok(false) => std::io::Error::new(
                    std::io::ErrorKind::NotADirectory,
                    "part of the path is not a folder",
                ),
                Err(error) => error,
            }
        }
        Err(error) => error,
    };
    // An unreadable path is no proof the file is gone, and owing it would
    // stop the drain at the same error every cycle. The copy stays saved,
    // as it did before the check existed.
    tracing::warn!(
        path = %row.path,
        error = %error,
        "Could not check a copy that is wanted again; it stays saved"
    );
    false
}

/// Whether the nearest ancestor of `path` that exists, up to and including
/// `directory`, is a folder. `false` when none exists.
async fn nearest_existing_ancestor_is_dir(directory: &Path, path: &Path) -> std::io::Result<bool> {
    for ancestor in path.ancestors().skip(1) {
        if !ancestor.starts_with(directory) {
            break;
        }
        match tokio::fs::metadata(ancestor).await {
            Ok(meta) => return Ok(meta.is_dir()),
            // Keep walking up to the part that exists: Unix reports a path
            // under a file as "not a directory", Windows as not found.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// The existing copy that `file` continues, if any. A path never changes, so
/// a match keeps its path.
///
/// With primary naming the plain name belongs to a slot, not a rendition:
/// when a photo is edited, the copy at the plain name takes the edit and the
/// original gets a new `_original` copy; when the edit is reverted, the
/// plain name takes the original again. A slot is matched first, then a
/// copy of the same rendition planned before the slot existed.
fn matching_row<'a>(
    existing: &'a [FileRow],
    claimed: &HashSet<i64>,
    album: &str,
    file: &ExpectedFile,
) -> Option<&'a FileRow> {
    let mut free = existing
        .iter()
        .filter(|row| row.album == album && !claimed.contains(&row.id));
    if file.slot.is_empty() {
        let candidates: Vec<&FileRow> =
            free.filter(|row| row.rendition == file.rendition).collect();
        return candidates
            .iter()
            .find(|row| row.slot.is_empty())
            .or_else(|| candidates.first())
            .copied();
    }
    let candidates: Vec<&FileRow> = free.by_ref().collect();
    candidates
        .iter()
        .find(|row| row.slot == file.slot)
        .or_else(|| {
            candidates
                .iter()
                .find(|row| row.slot.is_empty() && row.rendition == file.rendition)
        })
        .copied()
}

/// A copy the previous engine recorded for this photo and rendition at the
/// planned path, in the same folder or in one of `other_days`, if its file is
/// still there unchanged in size. A record whose file is gone or changed size
/// is passed over for the next best: the old state may have recorded the
/// photo under another name too (#1307).
async fn carried_over(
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
fn other_days(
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

/// Paths chosen earlier in a planning batch, which the state does not hold
/// yet: as chosen, and by [`paths::path_key`].
#[derive(Default)]
struct Taken {
    paths: HashSet<String>,
    keys: HashSet<String>,
    /// Files this batch adopts by name and size, by path.
    adopted: HashMap<String, Claim>,
    /// Paths whose file more than one photo could own, with the size the
    /// photos share. No photo adopts them.
    contested: HashMap<String, u64>,
    given_up: Vec<GivenUp>,
}

/// A photo's claim, made earlier in the batch, to a file found at its
/// planned name with its size.
struct Claim {
    asset: String,
    /// The photo's id, for the name its copy takes if the claim is given up.
    asset_id: String,
    size: u64,
    checksum: String,
}

/// A claim another photo contested. The copy moves from the file's path to
/// a name of its own, where it is downloaded.
struct GivenUp {
    from: String,
    to: String,
    /// The copy's row, or `None` for one planned earlier in the batch.
    row: Option<i64>,
}

impl Taken {
    fn insert(&mut self, path: &str) {
        self.keys.insert(paths::path_key(path));
        self.paths.insert(path.to_owned());
    }
}

/// What a planned file needs when its preferred path is taken.
struct Collision<'a> {
    zone: &'a str,
    /// The photo's asset record name.
    asset: &'a str,
    size: u64,
    /// iCloud's checksum of the version to save.
    checksum: &'a str,
    asset_id: &'a str,
    /// Try `<stem>-<size><ext>` first, as icloudpd and earlier kei did.
    size_suffix: bool,
}

/// Under the default file-match policy a colliding photo or video gets its
/// size appended first, matching icloudpd and earlier kei. Live Photo
/// videos, and the `name-id7` policy, go straight to the asset ID.
fn size_suffix_first(config: &CoreConfig, rendition: &str) -> bool {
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
async fn choose_path(
    state: &State,
    directory: &Path,
    relative: &str,
    collision: Collision<'_>,
    taken: &mut Taken,
) -> anyhow::Result<(String, bool)> {
    let Collision {
        zone,
        asset,
        size,
        checksum,
        asset_id,
        size_suffix,
    } = collision;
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
            contests |= contests_claim(state, directory, &candidate, &collision, taken).await?;
            continue;
        }
        match tokio::fs::symlink_metadata(directory.join(&candidate)).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((candidate, false));
            }
            Err(error) => return Err(error.into()),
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
                if !contests && listed_as_written(directory, &components).await? {
                    return Ok((candidate, true));
                }
            }
            Ok(_) => {}
        }
    }
    anyhow::bail!("Could not find a free file name for {relative} in the download folder")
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
) -> anyhow::Result<bool> {
    let Collision {
        zone,
        asset,
        size,
        checksum,
        ..
    } = *collision;
    if taken.contested.get(candidate) == Some(&size) {
        return Ok(true);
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
        return Ok(false);
    };
    let to = own_name(state, directory, candidate, &asset_id, taken).await?;
    taken.insert(&to);
    taken.adopted.remove(candidate);
    taken.contested.insert(candidate.to_owned(), size);
    taken.given_up.push(GivenUp {
        from: candidate.to_owned(),
        to,
        row,
    });
    Ok(true)
}

/// A name of its own for a copy that gives up `path`: the photo's id is
/// added, then a number, until no path taken in this batch, no copy row, no
/// carried-over copy and nothing in the download folder has the name.
/// Nothing is adopted there; the copy is downloaded.
async fn own_name(
    state: &State,
    directory: &Path,
    path: &str,
    asset_id: &str,
    taken: &Taken,
) -> anyhow::Result<String> {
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
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
    }
    anyhow::bail!("Could not find a free file name for {path} in the download folder")
}

fn relative_path(directory: &Path, path: &Path) -> anyhow::Result<String> {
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

fn unfiled_config(config: &CoreConfig, zone: &str) -> PathDerivationConfig {
    let mut placement = config.paths.clone();
    let template = paths::expand_named_token(&placement.folder_structure, paths::TOKEN_ALBUM, None);
    placement.folder_structure = with_library(&template, zone);
    placement.library = zone.into();
    placement.album_name = None;
    placement
}

fn album_config(config: &CoreConfig, zone: &str, folder: &[String]) -> PathDerivationConfig {
    let mut placement = config.paths.clone();
    let template = paths::expand_album_components(&placement.folder_structure_albums, folder);
    placement.folder_structure = with_library(&template, zone);
    placement.library = zone.into();
    placement.album_name = Some(folder.join("/").into());
    placement
}

fn smart_config(config: &CoreConfig, zone: &str, name: &str) -> PathDerivationConfig {
    let mut placement = config.paths.clone();
    let template = paths::expand_named_token(
        &placement.folder_structure_smart_folders,
        paths::TOKEN_SMART_FOLDER,
        Some(name),
    );
    placement.folder_structure = with_library(&template, zone);
    placement.library = zone.into();
    placement.album_name = Some(name.into());
    placement
}

fn with_library(template: &str, zone: &str) -> String {
    paths::expand_named_token(
        template,
        paths::TOKEN_LIBRARY,
        Some(paths::truncate_library_zone(zone)),
    )
}

/// Selected smart folders with their rules, in a stable order.
fn selected_smart_folders(selector: &SmartFolderSelector) -> Vec<(String, SmartRule)> {
    let sensitive: HashSet<&str> = sensitive_smart_folder_names().collect();
    smart_folder_names()
        .filter(|name| match selector {
            SmartFolderSelector::None => false,
            SmartFolderSelector::All {
                include_sensitive,
                excluded,
            } => (*include_sensitive || !sensitive.contains(name)) && !excluded.contains(*name),
            SmartFolderSelector::Named { included, excluded } => {
                included.contains(*name) && !excluded.contains(*name)
            }
        })
        .filter_map(|name| smart_rule(name).map(|rule| (name.to_owned(), rule)))
        .collect()
}

/// Smart folders whose members must be fetched from iCloud each cycle.
pub(crate) fn queried_smart_folders(selector: &SmartFolderSelector) -> Vec<String> {
    selected_smart_folders(selector)
        .into_iter()
        .filter(|(_, rule)| *rule == SmartRule::Queried)
        .map(|(name, _)| name)
        .collect()
}

/// Album rows with their resolved selection, keyed by `(zone, album)`.
struct Albums {
    rows: HashMap<(String, String), AlbumRow>,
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
const MAX_FOLDER_ORDINAL: usize = 1000;

impl Albums {
    fn new(rows: Vec<AlbumRow>, selector: &AlbumSelector) -> Self {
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
    async fn assign_folders(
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
    fn resolved(&self, zone: &str, album: &str) -> bool {
        self.folder(zone, album).is_some()
    }

    /// Live albums whose name or parent iCloud has not reported.
    fn unresolved(&self) -> usize {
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

    fn selected(&self, zone: &str, album: &str) -> bool {
        self.selected.contains(&(zone.to_owned(), album.to_owned()))
    }

    /// The album's fixed folder, else the one chosen this plan, else its
    /// current components.
    fn folder(&self, zone: &str, album: &str) -> Option<Vec<String>> {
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
fn folder_key(folder: &[String]) -> Vec<String> {
    disk_folder(folder)
        .iter()
        .map(|component| paths::path_key(component))
        .collect()
}

/// `folder` with ` (N)` after its last component, as the previous release
/// named a second album with the same name. Ordinal 0 is `folder` itself.
fn with_ordinal(folder: &[String], ordinal: usize) -> Vec<String> {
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
fn album_anchor(template: &str) -> Option<Vec<Option<String>>> {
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
fn ordinal_in(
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
async fn listed_as_written<S: AsRef<str>>(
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
fn components(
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

#[cfg(test)]
mod tests {
    use super::*;

    /// #1307: the best recorded copy whose file is still there with its size
    /// is taken over. A path already taken in the batch, a file that is gone
    /// and a file of another size are each passed over for the next record.
    #[tokio::test]
    async fn carried_over_takes_the_best_record_still_in_place() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        std::fs::create_dir_all(photos.join("2023")).unwrap();
        for (relative, bytes) in [
            ("2023/IMG.JPG", &b"12345"[..]),
            ("2023/IMG-b.JPG", &b"1234567"[..]),
            ("2023/IMG-c.JPG", &b"12345"[..]),
        ] {
            std::fs::write(photos.join(relative), bytes).unwrap();
        }
        let state = State::open(&root.path().join("state.db")).await.unwrap();
        let copy = |path: &str| ImportedCopy {
            path: path.to_owned(),
            zone: "PrimarySync".to_owned(),
            master: "A1".to_owned(),
            rendition: "original".to_owned(),
            size: 5,
            sha256: None,
            checksum: "c".to_owned(),
            source_sha: None,
            meta_fields: None,
            meta_hash: None,
            may_replace: true,
        };
        // Gone, then another size, then in place, after the planned path.
        state
            .insert_imported(vec![
                copy("2023/IMG.JPG"),
                copy("2023/IMG-a.JPG"),
                copy("2023/IMG-b.JPG"),
                copy("2023/IMG-c.JPG"),
            ])
            .await
            .unwrap();
        let found = |taken: Taken| {
            let (state, photos) = (&state, &photos);
            async move {
                carried_over(
                    state,
                    photos,
                    ["A1", "M1"],
                    "original",
                    "2023/IMG.JPG",
                    &[],
                    &taken,
                )
                .await
                .unwrap()
                .map(|copy| copy.path)
            }
        };
        assert_eq!(
            found(Taken::default()).await.as_deref(),
            Some("2023/IMG.JPG")
        );
        let mut taken = Taken::default();
        taken.insert("2023/IMG.JPG");
        assert_eq!(found(taken).await.as_deref(), Some("2023/IMG-c.JPG"));
    }

    /// Windows reports a path under a file as not found; this check is what
    /// keeps such a copy saved there, as "not a directory" does on Unix.
    #[tokio::test]
    async fn a_missing_path_counts_as_empty_only_under_a_folder() {
        let root = tempfile::tempdir().unwrap();
        let photos = root.path().join("photos");
        std::fs::create_dir_all(photos.join("Kept")).unwrap();
        std::fs::write(photos.join("Trip"), b"not a folder").unwrap();
        for (relative, expected) in [
            ("Kept/IMG.JPG", true),
            ("Gone/IMG.JPG", true),
            ("Gone/Deeper/IMG.JPG", true),
            ("Trip/IMG.JPG", false),
            ("Trip/Deeper/IMG.JPG", false),
        ] {
            assert_eq!(
                nearest_existing_ancestor_is_dir(&photos, &photos.join(relative))
                    .await
                    .unwrap(),
                expected,
                "{relative}"
            );
        }
        let unmounted = root.path().join("unmounted");
        assert!(
            !nearest_existing_ancestor_is_dir(&unmounted, &unmounted.join("Trip/IMG.JPG"))
                .await
                .unwrap(),
            "a missing download folder is no proof a copy is gone"
        );
    }

    fn row(name: &str, title: &str, parent: Option<&str>) -> AlbumRow {
        AlbumRow {
            zone: "Z".into(),
            name: name.into(),
            parent: parent.map(Into::into),
            title: Some(title.into()),
            is_folder: false,
            deleted: false,
            folder: None,
        }
    }

    #[test]
    fn selection_matches_leaf_names_and_full_paths() {
        let mut folder = row("F", "Travel", None);
        folder.is_folder = true;
        let rows = vec![folder, row("A", "Paris", Some("F")), row("B", "Home", None)];
        let all = Albums::new(rows.clone(), &AlbumSelector::default());
        assert!(all.selected("Z", "A") && all.selected("Z", "B") && !all.selected("Z", "F"));
        assert_eq!(
            all.folder("Z", "A").unwrap(),
            vec!["Travel".to_owned(), "Paris".to_owned()]
        );

        let named = AlbumSelector::Named {
            included: ["Travel/Paris".to_owned()].into(),
            excluded: Default::default(),
        };
        let named = Albums::new(rows.clone(), &named);
        assert!(named.selected("Z", "A") && !named.selected("Z", "B"));

        let excluded = AlbumSelector::All {
            excluded: ["Home".to_owned()].into(),
        };
        assert!(!Albums::new(rows, &excluded).selected("Z", "B"));
    }

    #[test]
    fn fixed_folders_survive_renames() {
        let mut album = row("A", "Renamed", None);
        album.folder = Some(vec!["Original".into()]);
        let albums = Albums::new(vec![album], &AlbumSelector::default());
        assert_eq!(
            albums.folder("Z", "A").unwrap(),
            vec!["Original".to_owned()]
        );
    }

    #[test]
    fn smart_selection_keeps_sensitive_folders_opt_in() {
        let names = |selector| {
            selected_smart_folders(&selector)
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        };
        let all = names(SmartFolderSelector::All {
            include_sensitive: false,
            excluded: Default::default(),
        });
        assert!(all.contains(&"Favorites".to_owned()) && !all.contains(&"Hidden".to_owned()));
        let sensitive = names(SmartFolderSelector::All {
            include_sensitive: true,
            excluded: ["Videos".to_owned()].into(),
        });
        assert!(
            sensitive.contains(&"Hidden".to_owned()) && !sensitive.contains(&"Videos".to_owned())
        );
        assert!(names(SmartFolderSelector::None).is_empty());
        assert_eq!(
            queried_smart_folders(&SmartFolderSelector::Named {
                included: ["Screenshots".to_owned(), "Favorites".to_owned()].into(),
                excluded: Default::default(),
            }),
            ["Screenshots"]
        );
    }

    #[test]
    fn album_folder_variants_compare_as_written_to_disk() {
        let trip = vec!["Travel".to_owned(), "Trip".to_owned()];
        assert_eq!(with_ordinal(&trip, 0), trip);
        assert_eq!(
            with_ordinal(&trip, 2),
            vec!["Travel".to_owned(), "Trip (2)".to_owned()]
        );
        assert_eq!(
            folder_key(&["TRIP".to_owned()]),
            folder_key(&["trip".to_owned()])
        );
    }

    #[tokio::test]
    async fn an_album_without_a_free_folder_waits_instead_of_sharing_one() {
        let mut rows: Vec<AlbumRow> = (0..=MAX_FOLDER_ORDINAL)
            .map(|ordinal| {
                let mut held = row(&format!("H{ordinal:04}"), "Trip", None);
                held.folder = Some(with_ordinal(&["Trip".to_owned()], ordinal));
                held
            })
            .collect();
        rows.push(row("NEW", "Trip", None));
        rows.push(row("OTHER", "Home", None));
        let mut albums = Albums::new(rows, &AlbumSelector::default());
        let state = State::open_in_memory().unwrap();
        albums
            .assign_folders(&state, Path::new("."), "{album}")
            .await
            .unwrap();
        assert_eq!(albums.folder("Z", "NEW"), None);
        assert!(!albums.resolved("Z", "NEW"));
        // Other albums are planned as usual.
        assert_eq!(albums.folder("Z", "OTHER"), Some(vec!["Home".to_owned()]));
    }

    fn ordinal(path: &str, base: &[String], anchor: Option<&[Option<String>]>) -> Option<usize> {
        ordinal_in(path, base, anchor).map(|(ordinal, _)| ordinal)
    }

    #[test]
    fn saved_copies_name_their_album_folder_variant_where_the_template_puts_it() {
        let trip = vec!["Trip".to_owned()];
        let top = album_anchor("{album}");
        assert_eq!(top, Some(Vec::new()));
        let top = top.as_deref();
        assert_eq!(ordinal("Trip/IMG.JPG", &trip, top), Some(0));
        assert_eq!(ordinal("trip (12)/IMG.JPG", &trip, top), Some(12));
        assert_eq!(ordinal("Trip (1)/2023/IMG.JPG", &trip, top), Some(1));
        // A nested album of the same name is another folder.
        assert_eq!(ordinal("Europe/Trip/IMG.JPG", &trip, top), None);
        assert_eq!(ordinal("Trips/IMG.JPG", &trip, top), None);
        assert_eq!(ordinal("Trip (x)/IMG.JPG", &trip, top), None);
        assert_eq!(ordinal("Trip (0)/IMG.JPG", &trip, top), None);
        // The file name is not a folder.
        assert_eq!(ordinal("Trip", &trip, top), None);

        let below = album_anchor("Albums/{library}/{album}/%Y");
        assert_eq!(below, Some(vec![Some("Albums".to_owned()), None]));
        let below = below.as_deref();
        assert_eq!(
            ordinal("Albums/PrimarySync/Trip (3)/2023/IMG.JPG", &trip, below),
            Some(3)
        );
        assert_eq!(
            ordinal("Other/PrimarySync/Trip/IMG.JPG", &trip, below),
            None
        );

        // Without a whole-component album folder, any position matches.
        assert_eq!(album_anchor("Album-{album}"), None);
        assert_eq!(ordinal("x/Trip (2)/IMG.JPG", &trip, None), Some(2));

        let nested = vec!["Travel".to_owned(), "Trip".to_owned()];
        assert_eq!(ordinal("Travel/Trip (1)/IMG.JPG", &nested, top), Some(1));
        assert_eq!(ordinal("Travel (1)/Trip/IMG.JPG", &nested, top), None);
    }

    #[test]
    fn saved_copies_name_their_album_folder_as_written() {
        let trip = vec!["Trip".to_owned()];
        let below = album_anchor("Albums/{album}/%Y");
        assert_eq!(
            ordinal_in("albums/TRIP (2)/2023/IMG.JPG", &trip, below.as_deref()),
            Some((2, vec!["albums".to_owned(), "TRIP (2)".to_owned()]))
        );
    }

    #[tokio::test]
    async fn only_a_name_listed_as_written_counts_as_found() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Trip")).unwrap();
        std::fs::write(dir.path().join("Trip/IMG_0001.JPG"), b"x").unwrap();
        assert!(
            listed_as_written(dir.path(), &["Trip", "IMG_0001.JPG"])
                .await
                .unwrap()
        );
        // Storage that ignores case would open these, but lists neither.
        for other in [["trip", "IMG_0001.JPG"], ["Trip", "img_0001.jpg"]] {
            assert!(
                !listed_as_written(dir.path(), &other).await.unwrap(),
                "{other:?}"
            );
        }
    }

    #[test]
    fn relative_paths_reject_escapes() {
        let dir = Path::new("/photos");
        assert_eq!(
            relative_path(dir, Path::new("/photos/2024/a.jpg")).unwrap(),
            "2024/a.jpg"
        );
        assert!(relative_path(dir, Path::new("/elsewhere/a.jpg")).is_err());
    }
}
