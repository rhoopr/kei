use crate::output::println;
use std::collections::HashSet;
use std::path::Path;

use anyhow::Context;

use crate::cli;
use crate::config;
use crate::download;
use crate::download::paths::path_key;
use crate::sync_core::state::{Deletions, FileState, ListedFile, VerifyFile};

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
    let (files, imported) = state
        .read_catalog(|catalog| {
            let deletions = catalog.deletions()?;
            let files: Vec<(Standing, VerifyFile)> = catalog
                .verify_files()?
                .into_iter()
                .map(|row| (Standing::of(&row.file, &deletions), row))
                .collect();
            Ok((files, catalog.listed_imported()?))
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
        .filter(|(standing, row)| keeps_its_file(*standing, &row.file))
        .map(|(_, row)| path_key(&row.file.path))
        .chain(imported.iter().map(|copy| path_key(&copy.path)))
        .collect();

    // A copy kept as it was for a hold is a saved file too, not a locally
    // modified one (#1048).
    let saved = [FileState::Done.as_str(), FileState::Modified.as_str()];
    let mut targets: Vec<Target> = files
        .into_iter()
        .filter(|(_, row)| saved.contains(&row.file.state))
        .map(|(standing, row)| Target {
            modified: row.file.state == FileState::Modified.as_str() && !row.file.held,
            held_new_version: row.file.state == FileState::Modified.as_str() && row.file.held,
            standing,
            path: row.file.path,
            asset: row.file.asset,
            sha256: row.file.sha256,
            source_sha: row.source_sha,
            checksum: row.checksum,
        })
        .collect();
    targets.extend(imported.into_iter().map(|copy| Target {
        path: copy.path,
        asset: copy.master,
        sha256: copy.sha256,
        source_sha: copy.source_sha,
        checksum: copy.checksum,
        modified: false,
        held_new_version: false,
        standing: Standing::Selected,
    }));

    let count = |standing| {
        targets
            .iter()
            .filter(|target| target.standing == standing)
            .count()
    };
    let selected_count = count(Standing::Selected);
    let deleted_count = count(Standing::Deleted);
    let unselected_count = count(Standing::Unselected);
    let mut groups = format!("{selected_count} saved copies");
    if deleted_count > 0 {
        let join = if unselected_count > 0 { "," } else { " and" };
        groups.push_str(&format!(
            "{join} {deleted_count} copies of photos deleted in iCloud"
        ));
    }
    if unselected_count > 0 {
        groups.push_str(&format!(
            " and {unselected_count} copies no longer selected"
        ));
    }
    println!("Verifying {groups}...");
    println!();

    let mut selected = Checked::default();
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
        // An unselected copy's file is not part of the backup, so it is not
        // read, unless it is locally modified and checked with those.
        let hashed = args.checksums && (target.modified || target.standing != Standing::Unselected);
        let found = check(&path, target, hashed).await;

        // A locally modified copy is the user's; whatever is found for it is
        // reported with it, not as a backup problem.
        if target.modified {
            modified.record(&found);
            match target.standing {
                Standing::Selected => {}
                Standing::Deleted => deleted.modified += 1,
                Standing::Unselected => unselected.modified += 1,
            }
            continue;
        }
        let (checked, note) = match target.standing {
            Standing::Selected => (&mut selected, ""),
            Standing::Deleted => (&mut deleted.checked, "deleted in iCloud; "),
            // A copy the selection no longer wants is not part of the
            // backup, so nothing found for it fails the check (#1229). A
            // file still there is listed for the user to remove, unless it
            // may be the file of a copy kei keeps.
            Standing::Unselected => {
                match found {
                    Found::Missing => unselected.removed += 1,
                    Found::Unreadable(_) => unselected.unreadable += 1,
                    _ if kept.contains(&path_key(&target.path)) => unselected.shared += 1,
                    _ => unselected.on_disk.push(path.display().to_string()),
                }
                continue;
            }
        };
        match found {
            Found::Matches(verdict) => {
                checked.verified += 1;
                record_icloud(checked, verdict, &path, asset, note, &mut report);
            }
            Found::Unchecked(verdict) => {
                checked.unchecked += 1;
                if let Some(verdict) = verdict {
                    record_icloud(checked, verdict, &path, asset, note, &mut report);
                }
            }
            Found::Missing => {
                // Some users remove the files of deleted photos on purpose,
                // and kei cannot download them again, so those are only
                // counted.
                if target.standing == Standing::Selected {
                    report(format!("MISSING: {} ({asset})", path.display()));
                }
                checked.missing += 1;
            }
            Found::Unreadable(error) => {
                report(format!(
                    "UNREADABLE: {} ({asset}) - {note}{error}",
                    path.display()
                ));
                checked.unreadable += 1;
            }
            // Two copies' paths can be one file on this disk, which holds
            // the bytes recorded for only one of them. The other copy is
            // intact.
            Found::Different(actual)
                if target.standing == Standing::Deleted
                    && state
                        .recorded_at_key(&path_key(&target.path), &actual)
                        .await? =>
            {
                deleted.shared += 1;
            }
            Found::Different(_) => {
                report(format!(
                    "DIFFERENT: {} ({asset}) - {note}does not match the SHA-256 kei recorded",
                    path.display()
                ));
                checked.different += 1;
            }
        }
    }

    let total_issues = selected.missing + selected.damaged() + deleted.checked.damaged();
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
        println!("  Checksum verified:              {}", selected.verified);
        println!("  Present, no checksum recorded:  {}", selected.unchecked);
        println!("  Different checksum:             {}", selected.different);
        println!("  Unreadable:                     {}", selected.unreadable);
        println!("  Missing:                        {}", selected.missing);
        println!(
            "  iCloud checksum (offline):      {} matched, {} cannot be checked against iCloud, {} mismatched",
            selected.icloud_matched, selected.icloud_cannot_check, selected.icloud_mismatched
        );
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
        println!("  Present, not checksum-verified: {}", selected.unchecked);
        println!("  Unreadable:                     {}", selected.unreadable);
        println!("  Missing:                        {}", selected.missing);
        println!(
            "  Locally modified:               {} ({} missing, {} unreadable; kept as you changed \
             them)",
            modified.total, modified.missing, modified.unreadable
        );
    }
    if deleted_count > 0 {
        println!(
            "  Deleted in iCloud, kept by kei: {deleted_count} (may be your only copies: {})",
            deleted.breakdown(args.checksums)
        );
    }
    if unselected_count > 0 {
        println!(
            "  No longer selected:             {unselected_count} (not part of the backup: {})",
            unselected.breakdown()
        );
    }
    println!();
    if args.checksums {
        println!(
            "Scope: compared each file with the SHA-256 kei recorded and, offline, with the iCloud checksum stored in the state database. Files with no recorded checksum were found but not checked against SHA-256. Copies with embedded metadata, older or adopted copies without recorded original bytes, copies waiting on a newer iCloud version, or unknown checksum formats cannot be checked against iCloud and are counted separately. A different SHA-256 can mean you edited the file. This does not sign in to iCloud or check for photos kei has not saved."
        );
    } else {
        println!(
            "Scope: checked recorded local paths only. Checksums were not compared. Run `{}` to compare files with both the SHA-256 kei recorded and the stored iCloud checksum (offline); files without a recorded checksum or whose bytes changed after download remain unchecked against iCloud.",
            cli::command_for_config("verify --checksums", globals.config_source.recovery_path())
        );
    }

    let mut problems = Vec::new();
    let inspect = cli::command_for_config(
        "reconcile --inspect-path PATH",
        globals.config_source.recovery_path(),
    );
    if selected.missing + selected.damaged() > 0 {
        let reconcile = cli::command_for_config("reconcile", globals.config_source.recovery_path());
        if selected.icloud_mismatched > 0 {
            problems.push(format!(
                "Verification found {} missing files, {} files with a different checksum, {} files that did not match iCloud's checksum, and {} unreadable paths. Run `{reconcile}` to download missing files again, or `{inspect}` to inspect and replace a damaged file.",
                selected.missing,
                selected.different,
                selected.icloud_mismatched,
                selected.unreadable,
            ));
        } else {
            problems.push(format!(
                "Verification found {} missing files, {} files with a different checksum, and {} unreadable paths. Run `{reconcile}` to download missing files again, or `{inspect}` to inspect one file.",
                selected.missing, selected.different, selected.unreadable,
            ));
        }
    }
    if deleted.checked.damaged() > 0 {
        let sync = cli::command_for_config("sync", globals.config_source.recovery_path());
        if deleted.checked.icloud_mismatched > 0 {
            problems.push(format!(
                "Verification found {} files with a different checksum, {} files that did not match iCloud's checksum, and {} unreadable paths among the photos deleted in iCloud. kei cannot download a photo again while it is deleted. If it is still in Recently Deleted, recover it in Photos, run `{sync}`, then use `{inspect}` to replace the damaged file. Otherwise restore the file from another backup.",
                deleted.checked.different,
                deleted.checked.icloud_mismatched,
                deleted.checked.unreadable,
            ));
        } else {
            problems.push(format!(
                "Verification found {} files with a different checksum and {} unreadable paths among the photos deleted in iCloud. kei cannot download a photo again while it is deleted. If it is still in Recently Deleted, recover it in Photos, run `{sync}`, then use `{inspect}` to replace the damaged file. Otherwise restore the file from another backup.",
                deleted.checked.different, deleted.checked.unreadable,
            ));
        }
    }
    anyhow::ensure!(problems.is_empty(), problems.join("\n"));

    Ok(())
}

/// Record one copy's offline iCloud checksum verdict and report a mismatch.
fn record_icloud(
    checked: &mut Checked,
    verdict: IcloudVerdict,
    path: &Path,
    asset: &str,
    note: &str,
    report: &mut impl FnMut(String),
) {
    match verdict {
        IcloudVerdict::Matched => checked.icloud_matched += 1,
        IcloudVerdict::CannotCheck => checked.icloud_cannot_check += 1,
        IcloudVerdict::Mismatched => {
            report(format!(
                "ICLOUD MISMATCH: {} ({asset}) - {note}matches the SHA-256 kei recorded, but does not match iCloud's checksum",
                path.display()
            ));
            checked.icloud_mismatched += 1;
        }
    }
}

/// One recorded copy to check.
struct Target {
    path: String,
    asset: String,
    sha256: Option<String>,
    /// SHA-256 of the untouched bytes kei downloaded or proved against iCloud's
    /// checksum, before any embedded metadata rewrite.
    source_sha: Option<String>,
    /// Stored iCloud `fileChecksum` for this copy's version.
    checksum: String,
    /// Recorded as locally modified: kept as the user changed it.
    modified: bool,
    /// Held back from a newer iCloud version: `checksum` holds that newer
    /// version while the file on disk still holds the older saved copy.
    held_new_version: bool,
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

/// Whether kei still keeps a row's file: the row is selected, its photo was
/// deleted in iCloud, it is locally modified, or it was found in place and
/// waits to be taken over. A copy the selection no longer wants that is none
/// of these is not kept for anyone.
fn keeps_its_file(standing: Standing, file: &ListedFile) -> bool {
    standing != Standing::Unselected
        || (file.state == FileState::Modified.as_str() && !file.held)
        || file.state == FileState::Adopt.as_str()
}

/// Copies whose files the check vouches for, by what it found.
#[derive(Default)]
struct Checked {
    verified: usize,
    /// On disk, but not compared with a local SHA-256 checksum.
    unchecked: usize,
    different: usize,
    missing: usize,
    unreadable: usize,
    /// Matched the stored `0x01` iCloud checksum offline.
    icloud_matched: usize,
    /// Present on disk, but cannot be checked against iCloud (embedded
    /// metadata, unproven or older copy without recorded original bytes, held
    /// back from a newer version, or unknown checksum format).
    icloud_cannot_check: usize,
    /// Untouched original bytes matched kei's recorded SHA-256, but did not
    /// match iCloud's `0x01` checksum.
    icloud_mismatched: usize,
}

impl Checked {
    fn damaged(&self) -> usize {
        self.different + self.unreadable + self.icloud_mismatched
    }
}

/// Copies the selection no longer wants, by what the check found. They are
/// not part of the backup, so none of them fails the check. Locally
/// modified ones are checked with the other locally modified copies.
#[derive(Default)]
struct Unselected {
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
    checked: Checked,
    /// Paths that are another copy's file on this disk.
    shared: usize,
    modified: usize,
}

impl Deleted {
    /// The summary line's parts, leaving out zero counts.
    fn breakdown(&self, checksums: bool) -> String {
        let unchecked = if checksums {
            "with no checksum recorded"
        } else {
            "on disk"
        };
        let mut out = [
            (self.checked.verified, "verified"),
            (self.checked.unchecked, unchecked),
            (self.checked.different, "different"),
            (self.checked.unreadable, "unreadable"),
            (self.checked.missing, "no longer on disk"),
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
        .join(", ");
        if checksums {
            let icloud = [
                (self.checked.icloud_matched, "matched"),
                (
                    self.checked.icloud_cannot_check,
                    "cannot be checked against iCloud",
                ),
                (self.checked.icloud_mismatched, "mismatched"),
            ]
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, label)| format!("{count} {label}"))
            .collect::<Vec<_>>()
            .join(", ");
            if !icloud.is_empty() {
                if !out.is_empty() {
                    out.push_str("; ");
                }
                out.push_str("iCloud checksum: ");
                out.push_str(&icloud);
            }
        }
        out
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

impl Modified {
    fn record(&mut self, found: &Found) {
        self.total += 1;
        match found {
            Found::Unchecked(_) => {}
            Found::Matches(_) => self.matching += 1,
            Found::Different(_) => self.different += 1,
            Found::Missing => self.missing += 1,
            Found::Unreadable(_) => self.unreadable += 1,
        }
    }
}

/// Offline comparison against iCloud's stored `0x01` checksum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IcloudVerdict {
    Matched,
    CannotCheck,
    Mismatched,
}

/// What is at a recorded path.
enum Found {
    Missing,
    /// It could not be read, or is not a file. A failed check is never taken
    /// for a missing file.
    Unreadable(anyhow::Error),
    /// A file, not compared with a local SHA-256 checksum. Holds an offline
    /// iCloud verdict when `--checksums` ran on a row with no local SHA-256.
    Unchecked(Option<IcloudVerdict>),
    /// Matched kei's recorded SHA-256, with the offline iCloud verdict.
    Matches(IcloudVerdict),
    /// A file with another SHA-256 than expected, which this holds.
    Different(String),
}

/// Look at a recorded path and, when `hash_contents` is set, compare the file
/// in one read with both kei's recorded SHA-256 and iCloud's stored checksum.
async fn check(path: &Path, target: &Target, hash_contents: bool) -> Found {
    match tokio::fs::metadata(path).await {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Found::Unreadable(anyhow::anyhow!("not a regular file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Found::Missing,
        Err(error) => return Found::Unreadable(error.into()),
    }
    if !hash_contents {
        return Found::Unchecked(None);
    }
    let expected_icloud = download::file::IcloudChecksum::parse(&target.checksum);
    if target.sha256.is_none() && expected_icloud.is_none() {
        return Found::Unchecked(Some(IcloudVerdict::CannotCheck));
    }
    let (_size, actual_sha256, actual_icloud) =
        match download::file::compute_sha256_and_icloud_checksum(path).await {
            Ok(hashes) => hashes,
            Err(error) => return Found::Unreadable(error),
        };
    if let Some(expected_sha) = target.sha256.as_deref() {
        if actual_sha256 != expected_sha {
            return Found::Different(actual_sha256);
        }
        let original_bytes =
            !target.held_new_version && target.source_sha.as_deref() == Some(expected_sha);
        let verdict = match expected_icloud {
            Some(expected) if actual_icloud == expected => IcloudVerdict::Matched,
            Some(_) if original_bytes => IcloudVerdict::Mismatched,
            _ => IcloudVerdict::CannotCheck,
        };
        Found::Matches(verdict)
    } else {
        // Without a recorded SHA-256, a matching iCloud checksum still proves
        // the bytes; anything else cannot be checked against iCloud.
        let verdict = match expected_icloud {
            Some(expected) if actual_icloud == expected => IcloudVerdict::Matched,
            _ => IcloudVerdict::CannotCheck,
        };
        Found::Unchecked(Some(verdict))
    }
}
