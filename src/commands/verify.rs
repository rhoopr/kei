#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print verification results to stdout"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::cli;
use crate::config;
use crate::download;
use crate::download::paths::path_key;
use crate::fs_util;
use crate::sync_core::state::FileState;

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
        println!("Run a sync first to create the database.");
        return Ok(());
    };
    let directory = super::state_directory(toml, &state)
        .await?
        .context("Set [download].directory in the config file to verify downloaded files.")?;
    let files = state.list_files(&[]).await?;
    let imported = state.list_imported().await?;

    // Paths whose file kei still keeps for a copy, by path key. A copy the
    // selection no longer wants may share its key with one of them; on a
    // filesystem that treats the two paths as one file, it is that copy's
    // file and is never listed for removal (#1229).
    let mut owners: HashMap<String, Vec<String>> = HashMap::new();
    for file in &files {
        if owns_its_file(file) {
            owners
                .entry(path_key(&file.path))
                .or_default()
                .push(file.path.clone());
        }
    }
    for copy in &imported {
        owners
            .entry(path_key(&copy.path))
            .or_default()
            .push(copy.path.clone());
    }

    // A copy kept as it was for a hold is a saved file too, not a locally
    // modified one (#1048).
    let saved = [FileState::Done.as_str(), FileState::Modified.as_str()];
    let mut targets: Vec<Target> = files
        .into_iter()
        .filter(|file| saved.contains(&file.state))
        .map(|file| Target {
            modified: file.state == FileState::Modified.as_str() && !file.held,
            selected: file.wanted,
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
        selected: true,
    }));

    let unselected_count = targets.iter().filter(|target| !target.selected).count();
    if unselected_count == 0 {
        println!("Verifying {} saved copies...", targets.len());
    } else {
        println!(
            "Verifying {} saved copies and {unselected_count} copies no longer selected...",
            targets.len() - unselected_count
        );
    }
    println!();

    let mut missing: usize = 0;
    let mut checksum_verified: usize = 0;
    let mut present_unchecked: usize = 0;
    let mut different: usize = 0;
    let mut unreadable: usize = 0;
    let mut modified = Modified::default();
    let mut unselected = Unselected::default();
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
        if !target.selected {
            unselected.total += 1;
            if target.modified {
                unselected.modified += 1;
            }
        }
        match inspect_local_path(&path).await {
            // A copy the selection no longer wants is not part of the
            // backup, so nothing found for it fails the check (#1229). A
            // file still there is listed for the user to remove, unless it
            // is, or may be, the file of a copy kei keeps.
            LocalPathState::File if !target.modified && !target.selected => {
                let others: Vec<PathBuf> = owners
                    .get(&path_key(&target.path))
                    .into_iter()
                    .flatten()
                    .map(|other| directory.join(other))
                    .collect();
                if !others.is_empty() && may_be_same_file(path.clone(), others).await {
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
            LocalPathState::Missing if !target.selected => {
                unselected.removed += 1;
                continue;
            }
            LocalPathState::Unreadable(_) if !target.selected => {
                unselected.unreadable += 1;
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
        if !args.checksums {
            if !target.modified {
                present_unchecked += 1;
            }
            continue;
        }
        let Some(expected) = &target.sha256 else {
            if !target.modified {
                present_unchecked += 1;
            }
            continue;
        };
        match verify_local_checksum(&path, expected).await {
            Ok(true) if target.modified => modified.matching += 1,
            Ok(true) => checksum_verified += 1,
            Ok(false) if target.modified => modified.different += 1,
            Err(_) if target.modified => modified.unreadable += 1,
            Ok(false) => {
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

    let total_issues = missing + different + unreadable;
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
                "`{}` lists every copy; those with `selected` false are no longer selected.",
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
            "Scope: compared each local file with the SHA-256 kei recorded when it saved the file, not with iCloud. A file without a recorded checksum is present but unchecked, not verified. A different checksum may be an intentional local edit. This check does not establish cloud completeness."
        );
    } else {
        println!(
            "Scope: checked recorded local paths only. Checksums were not compared. Run `{}` to compare files with the SHA-256 kei recorded (not with iCloud); files without a recorded checksum remain unchecked.",
            cli::command_for_config("verify --checksums", globals.config_source.recovery_path())
        );
    }

    if missing > 0 || different > 0 || unreadable > 0 {
        anyhow::bail!(
            "Verification found {missing} missing files, {different} files with a different checksum, and {unreadable} unreadable paths. Run `{}` to download missing files again, or `{}` to inspect one file.",
            cli::command_for_config("reconcile", globals.config_source.recovery_path()),
            cli::command_for_config(
                "reconcile --inspect-path PATH",
                globals.config_source.recovery_path()
            )
        );
    }

    Ok(())
}

/// One recorded copy to check.
struct Target {
    path: String,
    asset: String,
    sha256: Option<String>,
    /// Recorded as locally modified: kept as the user changed it.
    modified: bool,
    /// Still wanted by the current selection.
    selected: bool,
}

/// Whether kei still keeps a row's file: the row is selected, locally
/// modified, or found in place and waiting to be taken over. A copy the
/// selection no longer wants that is none of these is not kept for anyone.
fn owns_its_file(file: &crate::sync_core::state::ListedFile) -> bool {
    file.wanted
        || (file.state == FileState::Modified.as_str() && !file.held)
        || file.state == FileState::Adopt.as_str()
}

/// Whether `path` is, or may be, the same file as one of `others`: two paths
/// that differ by case or Unicode form are one file on most Mac and Windows
/// disks and two on Linux. A file that cannot be identified counts as the
/// same, so it is never listed for removal.
async fn may_be_same_file(path: PathBuf, others: Vec<PathBuf>) -> bool {
    tokio::task::spawn_blocking(move || {
        let identity =
            |path: &Path| std::fs::File::open(path).and_then(|file| fs_util::file_identity(&file));
        let Ok(this) = identity(&path) else {
            return true;
        };
        others.iter().any(|other| match identity(other) {
            Ok(that) => that == this,
            Err(error) => error.kind() != std::io::ErrorKind::NotFound,
        })
    })
    .await
    .unwrap_or(true)
}

/// Copies the selection no longer wants, by what the check found. They are
/// not part of the backup, so none of them fails the check. Locally
/// modified ones are checked with the other locally modified copies.
#[derive(Default)]
struct Unselected {
    total: usize,
    /// Files still at their path, listed for the user to remove.
    on_disk: Vec<String>,
    /// Files that are, or may be, the file of a copy kei keeps; not listed,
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
                "{} not listed because they are or may be the file of a copy kei keeps",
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

/// Verify a file's SHA-256 hash against a hex-encoded expected value.
async fn verify_local_checksum(path: &Path, expected_hex: &str) -> anyhow::Result<bool> {
    let actual = download::file::compute_sha256(path).await?;
    Ok(actual == expected_hex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verify_local_checksum_match() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("local_match.bin");
        let content = b"hello world";
        std::fs::write(&file_path, content).unwrap();

        let hash = download::file::compute_sha256(&file_path).await.unwrap();
        assert!(verify_local_checksum(&file_path, &hash).await.unwrap());
    }

    #[tokio::test]
    async fn verify_local_checksum_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("local_mismatch.bin");
        std::fs::write(&file_path, b"hello world").unwrap();

        assert!(
            !verify_local_checksum(
                &file_path,
                "0000000000000000000000000000000000000000000000000000000000000000"
            )
            .await
            .unwrap()
        );
    }

    #[tokio::test]
    async fn verify_local_checksum_nonexistent_file_errors() {
        let dir = tempfile::tempdir().unwrap();
        let result = verify_local_checksum(&dir.path().join("nonexistent_file.bin"), "abcd").await;
        assert!(result.is_err());
    }
}
