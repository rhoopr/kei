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

use std::collections::HashSet;
use std::path::Path;

use crate::download::core_io::{Expected, ExpectedFile, expected_files};
use crate::download::filter::PathDerivationConfig;
use crate::download::paths;
use crate::icloud::photos::asset::PhotoAsset;
use crate::icloud::photos::feed::{SmartRule, in_derived_smart_folder, smart_rule, stored_asset};
use crate::icloud::photos::smart_folders::{sensitive_smart_folder_names, smart_folder_names};
use crate::selection::{AlbumSelector, SmartFolderSelector};

use super::CoreConfig;
use super::state::{
    BURST_KEPT, BURST_KEY, DirtyAsset, DirtyPart, FileRow, FileState, GivenUpClaim, State,
    WantedFile,
};

mod albums;
mod carried_over;
mod naming;

use self::albums::{AlbumFact, Albums};
pub(super) use self::albums::{Listings, listed_as_written};
pub(crate) use self::albums::{
    UnmatchedNames, album_paths, shared_album_folders, unmatched_named_albums,
};
use self::carried_over::{carried_over, other_days};
pub(super) use self::naming::relative_path;
use self::naming::{Claim, Collision, Taken, choose_path, size_suffix_first};

const BATCH: usize = 256;
/// `files.album` prefix for smart folder copies.
pub(crate) const SMART_KEY_PREFIX: &str = "smart:";

/// Why an asset cannot be planned yet. It stays marked and is planned again
/// next cycle. Planning returns this instead of a bare `None`, so nothing
/// waits without a reason kei can report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// iCloud has not sent the photo's master record.
    Master,
    /// iCloud sent the photo without a version kei can download, for example
    /// without its original's size or checksum (#1491).
    NoVersion,
    /// iCloud has not sent an album the photo is in, its name, or a folder
    /// above it, and may still send it.
    AlbumExpected,
    /// iCloud never sent it, the settings may select the album, and the
    /// photo has no other place.
    AlbumMissing,
    /// The records kei saved for the photo cannot be read.
    Details,
    /// kei could not check the photo's carried-over copy.
    CarriedOver,
    /// kei could not check any path for the photo.
    Path,
}

/// Photos still in iCloud that wait, by [`Wait`] reason.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Waits {
    /// Photos without a master record, or without a version to download.
    pub(crate) original: u64,
    pub(crate) album_expected: u64,
    pub(crate) album_missing: u64,
    /// The remaining reasons, each logged where it is found.
    pub(crate) other: u64,
}

impl Waits {
    fn count(&mut self, reason: Wait) {
        *match reason {
            Wait::Master | Wait::NoVersion => &mut self.original,
            Wait::AlbumExpected => &mut self.album_expected,
            Wait::AlbumMissing => &mut self.album_missing,
            Wait::Details | Wait::CarriedOver | Wait::Path => &mut self.other,
        } += 1;
    }

    fn add(&mut self, other: Self) {
        self.original += other.original;
        self.album_expected += other.album_expected;
        self.album_missing += other.album_missing;
        self.other += other.other;
    }

    /// Photos that wait for an album, which the backup reports by itself.
    pub(crate) fn for_album(&self) -> u64 {
        self.album_expected + self.album_missing
    }

    /// Photos that wait for anything else.
    pub(crate) fn not_for_album(&self) -> u64 {
        self.original + self.other
    }

    /// Say why photos wait for something that may never come. A photo's
    /// original may still come unless its own zone was read to the end
    /// (`finished`); its album can be in another zone, so planning has
    /// already told those apart.
    pub(crate) fn warn(&self, zone: &str, finished: bool) {
        if finished && self.original > 0 {
            tracing::warn!(
                zone,
                photos = self.original,
                "Some photos are not backed up yet, because iCloud has not sent the details of \
                 their original file. kei tries again next sync."
            );
        }
        if self.album_missing > 0 {
            tracing::warn!(
                zone,
                photos = self.album_missing,
                "Some photos are not backed up yet, because iCloud has not sent an album \
                 they are in, its name, or a folder that holds it. To save them outside albums, \
                 set [filters].unfiled = true. Otherwise kei tries again next sync."
            );
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlanStats {
    pub(crate) planned: u64,
    /// Assets that cannot be planned yet, such as one whose master or album
    /// iCloud has not reported. They stay marked and are retried.
    pub(crate) waiting: u64,
    /// Of those, the ones not deleted in iCloud. The backup is incomplete
    /// while any of these wait.
    pub(crate) waits: Waits,
    /// Photos planned without an album they are in, because iCloud never
    /// sent it, its name or a folder above it (#1485).
    pub(crate) unknown_album: u64,
    /// Merged duplicates and unpicked burst frames the Photos app does not
    /// show, whose photo another saved record holds. They get no copies;
    /// copies already saved stay on disk.
    pub(crate) folded: u64,
    /// Merged duplicates and burst frames the library view leaves out but
    /// no other saved record stands for, so they are saved.
    pub(crate) unmatched: u64,
    /// Merged duplicates and unpicked burst frames that wait for a library
    /// view read in full, because none was this cycle (#1372). They stay
    /// marked; saving them could not be undone, since sync never deletes.
    pub(crate) deferred: u64,
    /// Planned photos that iCloud sent without a capture date. Their copies
    /// go to `unknown-date` folders and get no capture date written.
    pub(crate) undated: u64,
    /// Planned items kei cannot tell are photos or videos, while the
    /// settings leave out one or the other. They are saved.
    pub(crate) unknown_type: u64,
    /// Files found at a planned name that more than one photo could own,
    /// since the photos share the name and size. No photo adopts them.
    pub(crate) contested: u64,
}

impl PlanStats {
    /// Count an asset that cannot be planned yet.
    fn wait(&mut self, asset: &DirtyAsset, reason: Wait) {
        self.waiting += 1;
        if !asset.deleted && !asset.purged {
            self.waits.count(reason);
        }
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.planned += other.planned;
        self.waiting += other.waiting;
        self.waits.add(other.waits);
        self.unknown_album += other.unknown_album;
        self.folded += other.folded;
        self.unmatched += other.unmatched;
        self.deferred += other.deferred;
        self.undated += other.undated;
        self.unknown_type += other.unknown_type;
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
        /// Zones whose ordinary photos were planned this cycle: only their
        /// records can stand for a merged copy.
        planned: &'a HashSet<String>,
    },
}

/// One walk over a zone's marked assets.
#[derive(Clone, Copy)]
enum Step<'a> {
    Ordinary,
    /// Merged and burst records the library view lists. Without a view,
    /// those that may be left out wait and the rest are planned.
    Shown(Option<&'a HashSet<String>>),
    /// Merged and burst records the library view leaves out, with the zones
    /// planned this cycle.
    LeftOut(&'a HashSet<String>, &'a HashSet<String>),
}

/// One asset's planned copies.
#[derive(Default)]
struct Planned {
    wanted: Vec<WantedFile>,
    /// iCloud sent no capture date, and the asset has copies.
    undated: bool,
    /// kei cannot tell whether the asset is a photo or a video, the settings
    /// leave out one or the other, and the asset has copies.
    unknown_type: bool,
    /// The asset is in an album iCloud never sent in full, and is placed
    /// without it.
    unknown_album: bool,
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
/// other photo, so nothing is left out on missing information. Without such
/// a view this cycle, a record that may be left out (a merged duplicate, or
/// a burst frame nobody kept) waits for one instead of being saved, since a
/// saved copy stays on disk (#1372). Other burst frames are planned at once.
///
/// A photo in `unreadable`, whose carried-over copy kei could not check,
/// waits too (see [`super::upgrade::settle_sizes`]).
///
/// `unfinished` names the zones not read to the end this cycle. An album
/// missing from one, or its name or a folder above it, may still arrive, so
/// its photos wait. In any other zone it does not hold them (#1485).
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
    unreadable: &HashSet<String>,
    unfinished: &HashSet<String>,
) -> anyhow::Result<PlanStats> {
    let mut albums = Albums::new(state.albums().await?, &config.albums, unfinished);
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
        upgrading: state.has_imported().await?.then_some(unreadable),
    };
    match pass {
        Pass::Ordinary => walk.plan(Step::Ordinary, &mut stats).await?,
        Pass::Foldable { view, planned } => {
            // Listed records first: a listed frame stands for the frames
            // of its burst that the view leaves out.
            walk.plan(Step::Shown(view), &mut stats).await?;
            if let Some(view) = view {
                walk.plan(Step::LeftOut(view, planned), &mut stats).await?;
            } else {
                stats.deferred = state.may_be_left_out_waiting(zone).await?;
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
    if stats.unknown_album > 0 {
        tracing::warn!(
            zone,
            photos = stats.unknown_album,
            "Some photos are in an album iCloud did not send in full, such as one that was \
             deleted. kei saves them without that album. Nothing is needed from you."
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
    /// While carried-over copies wait to be taken over: the photos whose
    /// copy kei could not check.
    upgrading: Option<&'a HashSet<String>>,
}

impl Walk<'_> {
    async fn plan(&self, step: Step<'_>, stats: &mut PlanStats) -> anyhow::Result<()> {
        let (state, zone) = (self.state, self.zone);
        let part = match step {
            Step::Ordinary => DirtyPart::Ordinary,
            Step::Shown(None) => DirtyPart::FoldableWithoutView,
            Step::Shown(Some(_)) | Step::LeftOut(..) => DirtyPart::Foldable,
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
                    Step::LeftOut(view, planned) => {
                        if !left_out(&asset, Some(view)) {
                            continue;
                        }
                        if stood_for(state, zone, &asset, view, planned).await? {
                            // Its copies stop being wanted; files already
                            // saved stay.
                            stats.folded += 1;
                            plans.push((asset.name, Vec::new(), false));
                            continue;
                        }
                        unmatched = true;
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
                    Plan::Copies(planned) => {
                        stats.unknown_album += u64::from(planned.unknown_album);
                        stats.undated += u64::from(planned.undated);
                        stats.unknown_type += u64::from(planned.unknown_type);
                        stats.unmatched += u64::from(unmatched);
                        plans.push((asset.name, planned.wanted, planned.again));
                    }
                    Plan::Wait(reason) => stats.wait(&asset, reason),
                }
            }
            stats.planned += plans.len() as u64;
            stats.contested += taken.contested.len() as u64;
            if let Some((path, error)) = &taken.first_blocked {
                tracing::warn!(
                    zone,
                    photos = taken.blocked,
                    example = %path,
                    error = %error,
                    "kei could not place some photos in the download folder, so they wait. \
                     Check that nothing is in the way, such as a file with the name of a folder \
                     kei needs, and that kei can read the folder. kei tries again next sync."
                );
            }
            // A claim given up earlier in this batch is not in the state
            // yet: its copy is planned at its new name instead. Scope by
            // `claim.asset` so a newcomer that took over `claim.from` in the
            // same batch keeps its adopted path.
            let mut given_up = Vec::new();
            for claim in taken.given_up {
                let Some(id) = claim.row else {
                    for (asset_name, wanted, _) in &mut plans {
                        if *asset_name != claim.asset {
                            continue;
                        }
                        for file in wanted {
                            if file.adopt && file.path == claim.from {
                                file.path.clone_from(&claim.to);
                                file.adopt = false;
                            }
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
    planned: &HashSet<String>,
) -> anyhow::Result<bool> {
    let mut facts = FoldFacts::of(zone, &asset.asset_body);
    // A selected zone that was not planned this cycle may not be up to
    // date yet, and an unselected one holds copies no longer kept up.
    facts.remap = facts
        .remap
        .filter(|(target_zone, _)| planned.contains(target_zone));
    if facts.unpicked_burst.is_none() && facts.remap.is_none() {
        return Ok(false);
    }
    let covers = state
        .fold_covers(zone, &asset.name, facts.unpicked_burst, facts.remap.clone())
        .await?;
    if let (Some(foldable), Some((target_zone, target))) = (covers.target, &facts.remap)
        && (!foldable || (target_zone == zone && view.contains(target)))
    {
        return Ok(true);
    }
    Ok(covers.frames.iter().any(|frame| view.contains(frame)))
}

/// What planning one asset gave.
enum Plan {
    Copies(Planned),
    Wait(Wait),
}

/// Where one asset's copies go.
async fn plan_asset(
    state: &State,
    zone: &str,
    config: &CoreConfig,
    albums: &Albums,
    smart: &[(String, SmartRule)],
    asset: &DirtyAsset,
    taken: &mut Taken,
    upgrading: Option<&HashSet<String>>,
) -> anyhow::Result<Plan> {
    let nothing = Plan::Copies(Planned::default());
    if asset.sparse {
        return Ok(nothing);
    }
    // CONTRACT: UNKNOWN_PROVIDER_IDENTITY_REMAINS_PENDING
    // Without its master record a photo stays dirty and is planned later.
    let Some(master) = &asset.master_body else {
        return Ok(if asset.purged {
            nothing
        } else {
            Plan::Wait(Wait::Master)
        });
    };
    let photo = match stored_asset(master, &asset.asset_body) {
        Ok(photo) => photo,
        Err(error) => {
            tracing::warn!(error = %error, "Could not read the iCloud details kei saved for a photo; kei tries it again next cycle");
            return Ok(if asset.purged {
                nothing
            } else {
                Plan::Wait(Wait::Details)
            });
        }
    };
    if upgrading.is_some_and(|unreadable| {
        unreadable.contains(photo.id()) || unreadable.contains(photo.asset_record_name())
    }) {
        return Ok(Plan::Wait(Wait::CarriedOver));
    }
    let Placements {
        places: live,
        unknown_album,
    } = if asset.purged {
        Placements::default()
    } else {
        match placements(config, zone, albums, smart, asset, &photo, asset.deleted) {
            Ok(live) => live,
            Err(reason) => return Ok(Plan::Wait(reason)),
        }
    };
    // A photo deleted in iCloud keeps the copies the previous release saved
    // where it would be placed if it were not deleted. They stay in the
    // catalog, not wanted, instead of becoming leftovers (#1166).
    let gone = asset.deleted || asset.purged;
    let (kept_placements, again) = if gone {
        let (mut kept, album_unknown) =
            match placements(config, zone, albums, smart, asset, &photo, false) {
                Ok(kept) => (kept.places, kept.unknown_album),
                Err(_) => (Vec::new(), true),
            };
        kept.retain(|placement| live.iter().all(|other| other.key != placement.key));
        // A carried-over copy in the unknown album's folder could still be
        // kept once its name comes, so the photo is planned again next cycle
        // while there are such copies. Its own copies stop being wanted now.
        (kept, album_unknown && state.has_imported().await?)
    } else {
        (Vec::new(), false)
    };

    let existing = state.files_for_asset(zone, &asset.name).await?;
    let mut claimed = HashSet::new();
    let mut wanted = Vec::new();
    for placement in live {
        let files = match expected_files(&photo, &placement.config) {
            Expected::Files(files) => files,
            Expected::LeftOut => Vec::new(),
            // Leaving the photo out would report a complete backup without
            // it. A photo no longer in the library has nothing to wait for.
            Expected::NoVersion if gone => Vec::new(),
            Expected::NoVersion => return Ok(Plan::Wait(Wait::NoVersion)),
        };
        let other_days = other_days(config, &photo, &placement.config, upgrading.is_some())?;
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
            let (path, adopt, proven) =
                if let Some(existing) = matching_row(&existing, &claimed, &placement.key, &file) {
                    claimed.insert(existing.id);
                    row = Some(existing.id);
                    missing = comes_back_without_file(&config.directory, existing).await;
                    (existing.path.clone(), false, false)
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
                    (path, false, false)
                } else {
                    let Some(chosen) = choose_path(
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
                    else {
                        return Ok(Plan::Wait(Wait::Path));
                    };
                    (chosen.path, chosen.adopt, chosen.proven)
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
                        proven,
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
        let other_days = other_days(config, &photo, &placement.config, upgrading.is_some())?;
        let Expected::Files(files) = expected_files(&photo, &placement.config) else {
            continue;
        };
        for file in files {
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
    let has_copies = wanted.iter().any(|file| !file.kept);
    let media = config.paths.media;
    Ok(Plan::Copies(Planned {
        unknown_album: unknown_album && has_copies,
        undated: photo.created().is_none() && has_copies,
        unknown_type: photo.item_type().is_none() && !(media.photos && media.videos) && has_copies,
        wanted,
        again,
    }))
}

/// Where one photo's copies go.
#[derive(Default)]
struct Placements {
    places: Vec<Placement>,
    /// The photo is in an album iCloud never sent in full, which places
    /// nothing.
    unknown_album: bool,
}

/// The placements a photo's copies go to. `deleted` is whether to treat the
/// photo as deleted in iCloud. An error says what the photo waits for.
fn placements(
    config: &CoreConfig,
    zone: &str,
    albums: &Albums,
    smart: &[(String, SmartRule)],
    asset: &DirtyAsset,
    photo: &PhotoAsset,
    deleted: bool,
) -> Result<Placements, Wait> {
    // Hidden and recently deleted photos appear only in their own smart folders.
    let in_library = !asset.hidden && !deleted;

    let mut placements: Vec<Placement> = Vec::new();
    let mut unknown_album = false;
    let mut may_be_selected = false;
    // An album that cannot place the photo must not hold it either (#1485).
    let memberships = if in_library && !matches!(config.albums, AlbumSelector::None) {
        asset.albums.as_slice()
    } else {
        &[]
    };
    for (album_zone, album) in memberships {
        let folder = match albums.fact(album_zone, album) {
            AlbumFact::Selected { folder } => folder,
            AlbumFact::NotSelected => continue,
            // A copy saved without the album would stay on disk.
            AlbumFact::Expected => return Err(Wait::AlbumExpected),
            AlbumFact::Missing => {
                unknown_album = true;
                may_be_selected |= albums.may_select_missing(album_zone, album);
                continue;
            }
        };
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
    for (name, rule) in smart {
        let member = if *rule == SmartRule::Queried {
            in_library && asset.smart.contains(name)
        } else {
            in_derived_smart_folder(*rule, photo, asset.hidden, deleted)
        };
        if member {
            placements.push(Placement {
                key: format!("{SMART_KEY_PREFIX}{name}"),
                album: None,
                config: smart_config(config, zone, name),
            });
        }
    }
    // Only a selected album or smart folder takes a photo out of the unfiled
    // pass, as in earlier releases: a photo whose albums are all unselected
    // or excluded still gets its unfiled copy (#1150).
    if placements.is_empty() {
        if config.unfiled && in_library {
            placements.push(Placement {
                key: String::new(),
                album: None,
                config: unfiled_config(config, zone),
            });
        } else if may_be_selected {
            // The settings may select the missing album. Leaving the photo
            // out would report a complete backup without it. A photo that
            // [filters] leaves out has no copy in any album.
            match expected_files(photo, &unfiled_config(config, zone)) {
                Expected::Files(_) => return Err(Wait::AlbumMissing),
                Expected::NoVersion => return Err(Wait::NoVersion),
                Expected::LeftOut => {}
            }
        }
    }
    Ok(Placements {
        places: placements,
        unknown_album,
    })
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
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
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

/// Reconstruct the placement path rules for a recorded `files.album` key:
/// empty for unfiled, `smart:<name>` for a smart folder, or an album record
/// name paired with its fixed folder components.
pub(super) fn placement_config(
    config: &CoreConfig,
    zone: &str,
    album: &str,
    album_folder: Option<&[String]>,
) -> Option<PathDerivationConfig> {
    if album.is_empty() {
        Some(unfiled_config(config, zone))
    } else if let Some(name) = album.strip_prefix(SMART_KEY_PREFIX) {
        Some(smart_config(config, zone, name))
    } else {
        album_folder.map(|folder| album_config(config, zone, folder))
    }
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

#[cfg(test)]
mod tests;
