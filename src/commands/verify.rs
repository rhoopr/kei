use crate::output::println;
use std::collections::HashSet;
use std::path::Path;

use anyhow::Context;

use crate::cli;
use crate::config;
use crate::download;
use crate::download::paths::path_key;
use crate::sync_core::state::{Deletions, FileState, ListedFile};

use super::{LISTING_CAP, print_truncation_tail};

/// Run the verify command.
pub(crate) async fn run_verify(
    args: cli::VerifyArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<()> {
    let (location, state) = super::core_state(globals, toml).await?;
    let Some(state) = state else {
        println!("No state database found at {}", location.current.display());
        println!("Run `kei sync` first to create it.");
        return Ok(());
    };
    let directory = super::state_directory(toml, &state)
        .await?
        .context("Set [download].directory in the config file to verify downloaded files.")?;
    // One snapshot: with separate reads, a photo a running sync records as
    // deleted in between could look like one the user can remove.
    let (files, imported, deletions) = state
        .read_catalog(|catalog| {
            let mut imported = Vec::new();
            catalog.each_imported(|copy| {
                imported.push(copy);
                Ok(())
            })?;
            Ok((
                catalog.listed_files()?,
                imported,
                Deletions::new(catalog.deletions()?),
            ))
        })
        .await?;

    // Path keys of the files kei still keeps for a copy. Two paths that
    // differ by case or Unicode form share a key: they are one file on most
    // Mac and Windows disks and two on Linux. A copy the selection no longer
    // wants whose key is here may be a kept copy's file, so it is never
    // listed for removal (#1229). Neither is one that may be the file of a
    // photo deleted in iCloud, which can be its last copy (#1457).
    let kept: HashSet<String> = files
        .iter()
        .filter(|file| owns_its_file(file) || Standing::of(file, &deletions) == Standing::Deleted)
        .map(|file| path_key(&file.path))
        .chain(imported.iter().map(|copy| path_key(&copy.path)))
        .collect();
    // The SHA-256 recorded for each path key. When two copies' paths are one
    // file on this disk, it holds the bytes recorded for only one of them.
    let recorded: HashSet<(String, String)> = files
        .iter()
        .map(|file| (&file.path, &file.sha256))
        .chain(imported.iter().map(|copy| (&copy.path, &copy.sha256)))
        .filter_map(|(path, sha256)| Some((path_key(path), sha256.clone()?)))
        .collect();

    // A copy kept as it was for a hold is a saved file too, not a locally
    // modified one (#1048).
    let saved = [FileState::Done.as_str(), FileState::Modified.as_str()];
    let mut targets: Vec<Target> = files
        .into_iter()
        .filter(|file| saved.contains(&file.state))
        .map(|file| Target {
            modified: file.state == FileState::Modified.as_str() && !file.held,
            standing: Standing::of(&file, &deletions),
            path: file.path,
            asset: file.asset,
            sha256: file.sha256,
        })
        .collect();
    targets.extend(imported.into_iter().map(|copy| Target {
        path: copy.path,
        asset: copy.master,
        sha256: copy.sha256,
        modified: false,
        standing: Standing::Selected,
    }));

    let count = |standing| {
        targets
            .iter()
            .filter(|target| target.standing == standing)
            .count()
    };
    let saved = format!("{} saved copies", count(Standing::Selected));
    let deleted = format!(
        "{} copies of photos deleted in iCloud",
        count(Standing::Deleted)
    );
    let unselected = format!("{} copies no longer selected", count(Standing::Unselected));
    let checking = match (
        count(Standing::Deleted) > 0,
        count(Standing::Unselected) > 0,
    ) {
        (false, false) => saved,
        (true, false) => format!("{saved} and {deleted}"),
        (false, true) => format!("{saved} and {unselected}"),
        (true, true) => format!("{saved}, {deleted} and {unselected}"),
    };
    println!("Verifying {checking}...");
    println!();

    let mut missing: usize = 0;
    let mut checksum_verified: usize = 0;
    let mut present_unchecked: usize = 0;
    let mut different: usize = 0;
    let mut unreadable: usize = 0;
    let mut modified = Modified::default();
    let mut unselected = Unselected::default();
    let mut deleted = Deleted::default();
    let mut printed_issues: usize = 0;
    let mut report = |line: String| {
        if printed_issues < LISTING_CAP {
            println!("{line}");
            printed_issues += 1;
        }
    };

    for target in &targets {
        let path = directory.join(&target.path);
        let asset = &target.asset;
        if target.modified {
            modified.total += 1;
        }
        match target.standing {
            Standing::Selected => {}
            Standing::Deleted => {
                deleted.total += 1;
                deleted.modified += usize::from(target.modified);
            }
            Standing::Unselected => {
                unselected.total += 1;
                unselected.modified += usize::from(target.modified);
            }
        }
        let gone_from_icloud = target.standing == Standing::Deleted;
        let no_longer_selected = target.standing == Standing::Unselected;
        match inspect_local_path(&path).await {
            // A copy the selection no longer wants is not part of the
            // backup, so nothing found for it fails the check (#1229). A
            // file still there is listed for the user to remove, unless it
            // may be the file of a copy kei keeps.
            LocalPathState::File if !target.modified && no_longer_selected => {
                if kept.contains(&path_key(&target.path)) {
                    unselected.shared += 1;
                } else {
                    unselected.on_disk.push(path.display().to_string());
                }
                continue;
            }
            LocalPathState::File => {}
            // A locally modified copy is the user's; its absence or an
            // unreadable file is reported with it, not as a backup problem.
            LocalPathState::Missing if target.modified => {
                modified.missing += 1;
                continue;
            }
            LocalPathState::Unreadable(_) if target.modified => {
                modified.unreadable += 1;
                continue;
            }
            LocalPathState::Missing if no_longer_selected => {
                unselected.removed += 1;
                continue;
            }
            LocalPathState::Unreadable(_) if no_longer_selected => {
                unselected.unreadable += 1;
                continue;
            }
            // Some users remove these files on purpose, and kei cannot
            // download them again, so a missing one does not fail the check.
            LocalPathState::Missing if gone_from_icloud => {
                deleted.missing += 1;
                continue;
            }
            LocalPathState::Unreadable(error) if gone_from_icloud => {
                report(format!(
                    "UNREADABLE: {} ({asset}) - deleted in iCloud; {error}",
                    path.display()
                ));
                deleted.unreadable += 1;
                continue;
            }
            LocalPathState::Missing => {
                report(format!("MISSING: {} ({asset})", path.display()));
                missing += 1;
                continue;
            }
            LocalPathState::Unreadable(error) => {
                report(format!(
                    "UNREADABLE: {} ({asset}) - {error}",
                    path.display()
                ));
                unreadable += 1;
                continue;
            }
        }
        let Some(expected) = target.sha256.as_ref().filter(|_| args.checksums) else {
            if gone_from_icloud && !target.modified {
                deleted.unchecked += 1;
            } else if !target.modified {
                present_unchecked += 1;
            }
            continue;
        };
        let actual = download::file::compute_sha256(&path).await;
        match actual.map(|actual| (actual == *expected, actual)) {
            Ok((true, _)) if target.modified => modified.matching += 1,
            Ok((true, _)) if gone_from_icloud => deleted.verified += 1,
            Ok((true, _)) => checksum_verified += 1,
            Ok((false, _)) if target.modified => modified.different += 1,
            Err(_) if target.modified => modified.unreadable += 1,
            // The path is another copy's file on this disk, and that copy
            // is intact.
            Ok((false, actual))
                if gone_from_icloud
                    && recorded.contains(&(path_key(&target.path), actual.clone())) =>
            {
                deleted.shared += 1;
            }
            Ok((false, _)) if gone_from_icloud => {
                report(format!(
                    "DIFFERENT: {} ({asset}) - deleted in iCloud; does not match the SHA-256 kei \
                     recorded",
                    path.display()
                ));
                deleted.different += 1;
            }
            Err(error) if gone_from_icloud => {
                report(format!(
                    "UNREADABLE: {} ({asset}) - deleted in iCloud; {error}",
                    path.display()
                ));
                deleted.unreadable += 1;
            }
            Ok((false, _)) => {
                report(format!(
                    "DIFFERENT: {} ({asset}) - does not match the SHA-256 kei recorded",
                    path.display()
                ));
                different += 1;
            }
            Err(error) => {
                report(format!(
                    "UNREADABLE: {} ({asset}) - {error}",
                    path.display()
                ));
                unreadable += 1;
            }
        }
    }

    let total_issues = missing + different + unreadable + deleted.damaged();
    if total_issues > printed_issues {
        println!();
        print_truncation_tail(total_issues, printed_issues);
    }

    if !unselected.on_disk.is_empty() {
        println!();
        println!(
            "No longer selected, still on disk (not part of the backup; kei keeps them, and you \
             can remove each file and its .xmp sidecar if it has one):"
        );
        for path in unselected.on_disk.iter().take(LISTING_CAP) {
            println!("  {path}");
        }
        if unselected.on_disk.len() > LISTING_CAP {
            print_truncation_tail(unselected.on_disk.len(), LISTING_CAP);
            println!(
                "`{}` lists every copy; those with `selected` false and `is_deleted` false are no \
                 longer selected.",
                cli::command_for_config(
                    "manifest --format csv",
                    globals.config_source.recovery_path()
                )
            );
        }
    }

    println!();
    println!("Results:");
    if args.checksums {
        println!("  Checksum verified:              {checksum_verified}");
        println!("  Present, no checksum recorded:  {present_unchecked}");
        println!("  Different checksum:             {different}");
        println!("  Unreadable:                     {unreadable}");
        println!("  Missing:                        {missing}");
        println!(
            "  Locally modified:               {} ({} differ from the recorded SHA-256, {} match \
             it again, {} missing, {} unreadable; kept as you changed them)",
            modified.total,
            modified.different,
            modified.matching,
            modified.missing,
            modified.unreadable
        );
    } else {
        println!("  Present, not checksum-verified: {present_unchecked}");
        println!("  Unreadable:                     {unreadable}");
        println!("  Missing:                        {missing}");
        println!(
            "  Locally modified:               {} ({} missing, {} unreadable; kept as you changed \
             them)",
            modified.total, modified.missing, modified.unreadable
        );
    }
    if deleted.total > 0 {
        println!(
            "  Deleted in iCloud, kept by kei: {} (may be your only copies: {})",
            deleted.total,
            deleted.breakdown(args.checksums)
        );
    }
    if unselected.total > 0 {
        println!(
            "  No longer selected:             {} (not part of the backup: {})",
            unselected.total,
            unselected.breakdown()
        );
    }
    println!();
    if args.checksums {
        println!(
            "Scope: compared each file with the checksum kei recorded when it saved it, not with iCloud. Files with no recorded checksum were found but not checked. A different checksum can mean you edited the file. This does not check iCloud for photos kei has not saved."
        );
    } else {
        println!(
            "Scope: checked recorded local paths only. Checksums were not compared. Run `{}` to compare files with the SHA-256 kei recorded (not with iCloud); files without a recorded checksum remain unchecked.",
            cli::command_for_config("verify --checksums", globals.config_source.recovery_path())
        );
    }

    let mut problems = Vec::new();
    let inspect = cli::command_for_config(
        "reconcile --inspect-path PATH",
        globals.config_source.recovery_path(),
    );
    if missing > 0 || different > 0 || unreadable > 0 {
        problems.push(format!(
            "Verification found {missing} missing files, {different} files with a different checksum, and {unreadable} unreadable paths. Run `{}` to download missing files again, or `{inspect}` to inspect one file.",
            cli::command_for_config("reconcile", globals.config_source.recovery_path()),
        ));
    }
    if deleted.damaged() > 0 {
        problems.push(format!(
            "Verification found {} files with a different checksum and {} unreadable paths among the photos deleted in iCloud. kei cannot download a photo again while it is deleted. If it is still in Recently Deleted, recover it in Photos, run `{}`, then use `{inspect}` to replace the damaged file. Otherwise restore the file from another backup.",
            deleted.different,
            deleted.unreadable,
            cli::command_for_config("sync", globals.config_source.recovery_path()),
        ));
    }
    anyhow::ensure!(problems.is_empty(), problems.join("\n"));

    Ok(())
}

/// One recorded copy to check.
struct Target {
    path: String,
    asset: String,
    sha256: Option<String>,
    /// Recorded as locally modified: kept as the user changed it.
    modified: bool,
    standing: Standing,
}

/// Why kei has a copy on record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// Wanted by the current selection.
    Selected,
    /// Not wanted because its photo was deleted in iCloud. Once iCloud
    /// removes the photo for good, this can be the last copy.
    Deleted,
    /// Not wanted for another reason, such as a photo that left an album.
    Unselected,
}

impl Standing {
    fn of(file: &ListedFile, deletions: &Deletions) -> Self {
        if file.wanted {
            Self::Selected
        } else if deletions.of_row(&file.zone, &file.asset).is_some() {
            Self::Deleted
        } else {
            Self::Unselected
        }
    }
}

/// Whether kei still keeps a row's file: the row is selected, locally
/// modified, or found in place and waiting to be taken over. A copy the
/// selection no longer wants that is none of these is not kept for anyone.
fn owns_its_file(file: &ListedFile) -> bool {
    file.wanted
        || (file.state == FileState::Modified.as_str() && !file.held)
        || file.state == FileState::Adopt.as_str()
}

/// Copies the selection no longer wants, by what the check found. They are
/// not part of the backup, so none of them fails the check. Locally
/// modified ones are checked with the other locally modified copies.
#[derive(Default)]
struct Unselected {
    total: usize,
    /// Files still at their path, listed for the user to remove.
    on_disk: Vec<String>,
    /// Files that may be the file of a copy kei keeps; not listed,
    /// since removing one may remove that copy.
    shared: usize,
    removed: usize,
    unreadable: usize,
    modified: usize,
}

impl Unselected {
    /// The summary line's parts, leaving out zero counts other than the
    /// files still on disk and the ones removed.
    fn breakdown(&self) -> String {
        let mut parts = vec![
            format!("{} still on disk", self.on_disk.len() + self.shared),
            format!("{} removed", self.removed),
        ];
        if self.shared > 0 {
            parts.push(format!(
                "{} not listed because they may be the file of a copy kei keeps",
                self.shared
            ));
        }
        if self.unreadable > 0 {
            parts.push(format!("{} unreadable", self.unreadable));
        }
        if self.modified > 0 {
            parts.push(format!(
                "{} locally modified, counted on that line",
                self.modified
            ));
        }
        parts.join(", ")
    }
}

/// Copies of photos deleted in iCloud, by what the check found. Damaged and
/// unreadable ones fail the check; missing ones do not. Locally modified
/// ones are checked with the other locally modified copies.
#[derive(Default)]
struct Deleted {
    total: usize,
    verified: usize,
    /// On disk, but not compared with a checksum.
    unchecked: usize,
    different: usize,
    missing: usize,
    unreadable: usize,
    /// Paths that are another copy's file on this disk.
    shared: usize,
    modified: usize,
}

impl Deleted {
    /// Copies that fail the check.
    fn damaged(&self) -> usize {
        self.different + self.unreadable
    }

    /// The summary line's parts, leaving out zero counts.
    fn breakdown(&self, checksums: bool) -> String {
        let unchecked = if checksums {
            "with no checksum recorded"
        } else {
            "on disk"
        };
        [
            (self.verified, "verified"),
            (self.unchecked, unchecked),
            (self.different, "different"),
            (self.unreadable, "unreadable"),
            (self.missing, "no longer on disk"),
            (
                self.shared,
                "not checked because another copy has the same file",
            ),
            (self.modified, "locally modified, counted on that line"),
        ]
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// Locally modified copies, by what the check found.
#[derive(Default)]
struct Modified {
    total: usize,
    different: usize,
    matching: usize,
    missing: usize,
    unreadable: usize,
}

/// Classify a recorded local path without treating a stat failure as absence.
enum LocalPathState {
    File,
    Missing,
    Unreadable(std::io::Error),
}

async fn inspect_local_path(path: &Path) -> LocalPathState {
    match tokio::fs::metadata(path).await {
        Ok(metadata) if metadata.is_file() => LocalPathState::File,
        Ok(_) => LocalPathState::Unreadable(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => LocalPathState::Missing,
        Err(error) => LocalPathState::Unreadable(error),
    }
}
