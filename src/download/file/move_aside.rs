//! Replacement on a filesystem that cannot swap two files, such as NFS on
//! Linux or an SMB share on macOS.
//!
//! The old file is renamed aside to a fixed name beside it, checked, and the
//! new file is published without replacing anything. Only then is the old
//! file removed. A crash leaves at most the file moved aside. The next sync
//! puts it back when nothing took its place, or removes it once it holds the
//! bytes the copy's row recorded. Anything else stays where it is.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use super::fingerprint::{ExistingFileFingerprint, fingerprint_regular_file_blocking};
use super::platform::PublishResult;
use super::reconciliation::{RecordedTemp, remove_checked};
use super::replacement::{
    ConditionalPublishMustRetainPaths, ConditionalPublishTargetChanged,
    ConditionalPublishTargetReadOnly, ReadOnlyTarget,
};
use crate::fs_util::ConfinedPath;

const ASIDE_PREFIX: &str = ".kei-moved-aside-";
/// Folder an earlier kei used for the same job. It is never removed here.
const LEGACY_JOURNAL_PREFIX: &str = ".kei-replace-";

fn name_digest(target: &Path) -> Result<String> {
    use std::os::unix::ffi::OsStrExt;
    let name = target
        .file_name()
        .context("Replacement target has no filename")?;
    Ok(data_encoding::HEXLOWER.encode(&Sha256::digest(name.as_bytes())))
}

/// Where a replacement of `target` keeps the old file while it works.
pub(super) fn aside_path(target: &Path) -> Result<PathBuf> {
    Ok(target.with_file_name(format!("{ASIDE_PREFIX}{}", name_digest(target)?)))
}

fn exists(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn modified_matches(path: &Path, modified: Option<SystemTime>) -> bool {
    modified.is_none_or(|time| {
        std::fs::symlink_metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            == Some(time)
    })
}

fn sync(target: &ConfinedPath) -> Result<()> {
    target.sync_folder().with_context(|| {
        format!(
            "Could not flush the folder of {} to disk",
            target.path().display()
        )
    })
}

/// `target` and its [`aside_path`], in `target`'s folder opened once
/// ([`ConfinedPath::in_folder`]): every move, removal and sync below goes
/// through that folder, not a path looked up again after a check.
fn entries(target: &Path) -> Result<(ConfinedPath, ConfinedPath)> {
    let target = ConfinedPath::in_folder(target)?;
    let aside = target.sibling(&aside_path(target.path())?)?;
    Ok((target, aside))
}

fn retain(error: anyhow::Error, target: &Path, paths: Vec<PathBuf>) -> anyhow::Error {
    error
        .context(ConditionalPublishTargetChanged::Unverifiable {
            path: target.to_path_buf(),
        })
        .context(ConditionalPublishMustRetainPaths { paths })
}

/// Put the file moved aside back at `target`, without replacing anything
/// that appeared there since.
fn put_back(aside: &ConfinedPath, target: &ConfinedPath) -> Result<bool> {
    match super::platform::publish_entry_no_replace(aside, target)? {
        PublishResult::Published => {
            sync(target)?;
            Ok(true)
        }
        PublishResult::DestinationExists => Ok(false),
    }
}

/// The file an interrupted replacement of `target` left beside it, when
/// there is one. kei replaces `target` by no route while it is there:
/// [`settle`] kept it because kei could not identify it.
pub(super) fn blocking_entry(target: &Path) -> Result<Option<PathBuf>> {
    let aside = aside_path(target)?;
    Ok(exists(&aside)?.then_some(aside))
}

/// Move `target` to its [`aside_path`] without replacing anything there: a
/// file that appeared at that name after [`refuse_if_blocked`] looked, such
/// as one another kei moved aside, is kept and the replacement refused.
fn move_aside(target: &ConfinedPath, aside: &ConfinedPath) -> Result<()> {
    match super::platform::publish_entry_no_replace(target, aside).with_context(|| {
        format!(
            "Could not move {} aside to replace it",
            target.path().display()
        )
    })? {
        PublishResult::Published => Ok(()),
        PublishResult::DestinationExists => anyhow::bail!(
            "Did not replace {}: another file appeared at {} while kei was moving the old version aside. Check it, then delete it",
            target.path().display(),
            aside.path().display()
        ),
    }
}

/// Refuse to replace `target` while [`blocking_entry`] finds a file beside it.
pub(super) fn refuse_if_blocked(target: &Path) -> Result<()> {
    if let Some(aside) = blocking_entry(target)? {
        anyhow::bail!(
            "Did not replace {}: an interrupted replacement left {} beside it, which may hold an earlier version. Check it, then delete it",
            target.display(),
            aside.display()
        );
    }
    Ok(())
}

/// Replace `target` with `part` while `target` holds `expected` (and, with
/// `modified`, carries that time). With `expected_replacement`, the file
/// installed must still hold those bytes. Same error types as the swap.
pub(super) fn replace(
    part: &Path,
    target: &Path,
    expected: ExistingFileFingerprint,
    expected_replacement: Option<ExistingFileFingerprint>,
    modified: Option<SystemTime>,
    read_only: ReadOnlyTarget,
) -> Result<()> {
    anyhow::ensure!(
        part != target,
        "The new file must differ from the one it replaces"
    );
    refuse_if_blocked(target)?;
    let (target_entry, aside_entry) = entries(target)?;
    let part_entry = target_entry
        .sibling(part)
        .or_else(|_| ConfinedPath::in_folder(part))?;
    let aside = aside_entry.path().to_path_buf();
    move_aside(&target_entry, &aside_entry)?;
    sync(&target_entry).map_err(|error| retain(error, target, vec![aside.clone()]))?;
    crate::kill_point::reached("replacement-moved-aside");

    // The rename moved whatever was at the path, so these are the bytes
    // that would be lost.
    let unchanged = fingerprint_regular_file_blocking(&aside).ok() == Some(expected)
        && modified_matches(&aside, modified);
    // CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
    // Checked on the file moved aside: the copy may have become read-only
    // after the caller's last look.
    if !unchanged || super::replacement::displaced_read_only(&aside, read_only) {
        return match put_back(&aside_entry, &target_entry) {
            Ok(true) if unchanged => Err(ConditionalPublishTargetReadOnly {
                path: target.to_path_buf(),
            }
            .into()),
            Ok(true) => Err(ConditionalPublishTargetChanged::DuringPublication {
                path: target.to_path_buf(),
            }
            .into()),
            Ok(false) => Err(retain(
                anyhow::anyhow!(
                    "The file changed while kei was replacing it, and another file then appeared at its name"
                ),
                target,
                vec![aside],
            )),
            Err(error) => Err(retain(
                error.context(
                    "The file changed while kei was replacing it, and kei could not put it back",
                ),
                target,
                vec![aside],
            )),
        };
    }

    match super::platform::publish_entry_no_replace(&part_entry, &target_entry) {
        Ok(PublishResult::Published) => {}
        Ok(PublishResult::DestinationExists) => {
            return Err(retain(
                anyhow::anyhow!("Another file appeared at this name while kei was replacing it"),
                target,
                vec![aside, part.to_path_buf()],
            ));
        }
        Err(error) => {
            let error = anyhow::Error::from(error).context(format!(
                "Could not move the new version of {} into place",
                target.display()
            ));
            return match put_back(&aside_entry, &target_entry) {
                Ok(true) => Err(error),
                Ok(false) => Err(retain(error, target, vec![aside, part.to_path_buf()])),
                Err(restore) => Err(retain(
                    error.context(format!(
                        "and could not put the old version back ({restore:#})"
                    )),
                    target,
                    vec![aside, part.to_path_buf()],
                )),
            };
        }
    }
    sync(&target_entry).map_err(|error| retain(error, target, vec![aside.clone()]))?;
    crate::kill_point::reached("replacement-installed");

    if let Some(expected_replacement) = expected_replacement {
        match fingerprint_regular_file_blocking(target) {
            Ok(installed) if installed == expected_replacement => {}
            Ok(_) => {
                return Err(retain(
                    anyhow::anyhow!("The new version changed right after kei saved it"),
                    target,
                    vec![aside],
                ));
            }
            Err(error) => {
                return Err(retain(
                    error.context("Could not check the new version after saving it"),
                    target,
                    vec![aside],
                ));
            }
        }
    }
    // A failure is reported, not just logged: the caller then keeps the
    // copy's recorded bytes, which is what lets the next sync identify the
    // old version and remove it.
    aside_entry.remove_entry().with_context(|| {
        format!(
            "Saved the new version of {}, but could not remove the old version kei moved aside to {}. kei removes it on the next sync",
            target.display(),
            aside.display()
        )
    })?;
    super::platform::sync_folder_best_effort(&target_entry);
    Ok(())
}

/// Finish a replacement of `target` that kei stopped during, before
/// `target` is read. `recorded` is the SHA-256 the copy's row held before
/// the replacement, when there is one.
///
/// When nothing is at `target`, the file moved aside goes back. When it
/// still holds `recorded`, or is `target` itself, it is removed. Anything
/// else is kept and logged, and kei does not replace `target` while it is
/// there. An error means `target` or the file moved aside could not be
/// checked.
// CONTRACT: TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP
// The file a stopped replacement moved aside is removed only while it holds
// the bytes the copy's row recorded before the replacement, or is the very
// file now at the copy's path. Its folder is synced afterwards.
pub(super) fn settle(root: &Path, target: &Path, recorded: Option<[u8; 32]>) -> Result<()> {
    let legacy = target.with_file_name(format!("{LEGACY_JOURNAL_PREFIX}{}", name_digest(target)?));
    if exists(&legacy)? {
        tracing::warn!(target: "kei::download::file",
            path = %target.display(),
            folder = %legacy.display(),
            "An earlier version of kei stopped while replacing this file and left a folder beside it. It may hold the previous version of the file. Check it, then delete the folder"
        );
    }
    let aside = aside_path(target)?;
    match std::fs::symlink_metadata(&aside) {
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            tracing::warn!(target: "kei::download::file",
                path = %aside.display(),
                "Left an entry in place: it has the name kei uses while replacing a file, but it is not a file kei wrote. kei does not replace the file beside it until it is gone"
            );
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    }
    if !exists(target)? && {
        let (target_entry, aside_entry) = entries(target)?;
        put_back(&aside_entry, &target_entry)?
    } {
        tracing::info!(target: "kei::download::file",
            path = %target.display(),
            "Put back a file that an interrupted replacement had moved aside"
        );
        return Ok(());
    }
    // Put back by a hard link that stopped before the second name went.
    // Only a regular file at `target` counts: a link to the file moved aside
    // is not a second name of it, and opening a pipe would block.
    let current = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(target)
            .ok()
            .filter(|file| file.metadata().is_ok_and(|meta| meta.is_file()))
            .and_then(|file| crate::fs_util::file_identity(&file).ok())
    };
    let same = current.is_some_and(|current| {
        crate::fs_util::open_regular_for_reading(&aside)
            .and_then(|file| crate::fs_util::file_identity(&file))
            .is_ok_and(|aside| aside.same_file_number(current))
    });
    let outcome = if same {
        remove_checked(root, &aside, |_| true, current)?
    } else if let Some(recorded) = recorded {
        remove_checked(root, &aside, |actual| actual.sha256 == recorded, None)?
    } else {
        RecordedTemp::Kept("nothing records its bytes")
    };
    match outcome {
        RecordedTemp::Removed => {
            tracing::info!(target: "kei::download::file",
                path = %aside.display(),
                "Removed the old version an interrupted replacement left"
            );
        }
        RecordedTemp::Missing => {}
        RecordedTemp::Kept(reason) => {
            tracing::warn!(target: "kei::download::file",
                path = %target.display(),
                kept = %aside.display(),
                reason,
                "An interrupted replacement left a file beside this one that kei cannot identify, so kei keeps it. It may hold an earlier version. Check it, then delete it. kei does not replace this file until then"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
