//! Stable-input replacement, displaced-file verification, and restoration.

use std::path::{Path, PathBuf};

use anyhow::Context;

use super::fingerprint::{ExistingFileFingerprint, fingerprint_regular_file_blocking};
use super::platform::fsync_parent_dir_best_effort_blocking;
#[cfg(target_os = "macos")]
use super::platform::rename_exchange_blocking;
#[cfg(target_os = "linux")]
use super::platform::renameat2_exchange_blocking;
#[cfg(feature = "xmp")]
use super::platform::{PublishResult, publish_part_no_replace};
#[cfg(windows)]
use super::platform::{move_file_no_replace_blocking, replace_file_with_backup_blocking};

#[derive(Debug, thiserror::Error)]
pub(in crate::download) enum ConditionalPublishTargetChanged {
    #[error("Did not replace {path}: it changed since kei last checked it")]
    AfterPlanning { path: PathBuf },
    #[error(
        "Did not replace {path}: it changed while kei was replacing it, and kei keeps the changed file"
    )]
    DuringPublication { path: PathBuf },
    #[error("Could not safely replace {path}: it changed, or kei could not check it")]
    Unverifiable { path: PathBuf },
}

/// The file a replacement displaced was read-only, so kei put it back.
#[derive(Debug, thiserror::Error)]
#[error("Did not replace {path}: it became read-only, and kei keeps it as it is")]
pub(in crate::download) struct ConditionalPublishTargetReadOnly {
    pub(in crate::download) path: PathBuf,
}

/// What a read-only file at the destination means for a replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadOnlyTarget {
    /// A media copy: a read-only one is put back and never replaced.
    Keep,
    /// A sidecar: replaced like any other file, read-only or not.
    // Sidecars are written only with the `xmp` feature.
    #[cfg_attr(not(feature = "xmp"), allow(dead_code))]
    Replace,
}

/// Whether the file at `path` must not be replaced because it is
/// read-only. A file kei cannot check counts as read-only. Only media
/// copies are kept this way; see [`ReadOnlyTarget`].
pub(super) fn displaced_read_only(path: &Path, read_only: ReadOnlyTarget) -> bool {
    read_only == ReadOnlyTarget::Keep
        && std::fs::symlink_metadata(path)
            .map_or(true, |meta| crate::download::core_io::is_read_only(&meta))
}

#[derive(Debug, thiserror::Error)]
#[error("kei kept {} so nothing is lost", list_paths(paths))]
pub(super) struct ConditionalPublishMustRetainPaths {
    pub(super) paths: Vec<PathBuf>,
}

/// `a`, `a and b`, or `a, b and c`, for a message.
fn list_paths(paths: &[PathBuf]) -> String {
    let names: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::download) struct ConditionalPublishErrorDisposition {
    pub(in crate::download) target_changed: bool,
    /// The file to replace was read-only at the swap and was put back.
    pub(in crate::download) read_only: bool,
    /// The filesystem cannot swap two files; Linux and macOS then move the
    /// old one aside instead.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(in crate::download) filesystem_unsupported: bool,
    pub(in crate::download) retained_paths: Vec<PathBuf>,
}

pub(in crate::download) fn classify_conditional_publish_error(
    error: &anyhow::Error,
) -> ConditionalPublishErrorDisposition {
    let target_changed = error
        .downcast_ref::<ConditionalPublishTargetChanged>()
        .is_some()
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|source| source.kind() == std::io::ErrorKind::NotFound);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let filesystem_unsupported = error
        .downcast_ref::<std::io::Error>()
        .is_some_and(super::platform::is_rename_flag_unsupported);
    let read_only = error
        .downcast_ref::<ConditionalPublishTargetReadOnly>()
        .is_some();
    let retained_paths = error
        .downcast_ref::<ConditionalPublishMustRetainPaths>()
        .map(|marker| marker.paths.clone())
        .unwrap_or_default();
    ConditionalPublishErrorDisposition {
        target_changed,
        read_only,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        filesystem_unsupported,
        retained_paths,
    }
}

/// Final-path behavior for a verified `.part` file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::download) enum FinalPublication {
    /// Preserve the global no-overwrite contract.
    #[default]
    NoReplace,
    /// Replace one selected local copy only while it still holds these bytes.
    ReplaceLocal {
        fingerprint: ExistingFileFingerprint,
        /// The new file's bytes, as the download already measured them.
        replacement: ExistingFileFingerprint,
    },
}

/// What a replacement knows about the new file's bytes.
#[derive(Debug, Clone, Copy)]
enum NewBytes {
    /// Measured by the caller from the file it still holds open.
    Known(ExistingFileFingerprint),
    /// Approved by the caller; the file must still hold them, before and
    /// after it is installed.
    Approved(ExistingFileFingerprint),
    /// Measured here.
    Unmeasured,
}

/// Publish a prepared file only while the destination still matches the
/// caller's initial observation. `None` means the destination did not exist;
/// `Some` authorizes replacement of exactly those bytes and no others.
#[cfg(feature = "xmp")]
pub(in crate::download) async fn publish_file_if_unchanged(
    part_path: &Path,
    final_path: &Path,
    expected: Option<ExistingFileFingerprint>,
) -> anyhow::Result<()> {
    if let Some(expected) = expected {
        return replace_file_if_unchanged(
            part_path,
            final_path,
            expected,
            None,
            ReadOnlyTarget::Replace,
        )
        .await;
    }

    match publish_part_no_replace(part_path, final_path).await {
        Ok(PublishResult::Published) => {
            crate::fs_util::fsync_parent_dir_async_best_effort(final_path).await;
            Ok(())
        }
        Ok(PublishResult::DestinationExists) => anyhow::bail!(
            "Did not save {}: another file appeared there after kei checked it",
            final_path.display()
        ),
        Err(error) => Err(error).with_context(|| {
            format!(
                "Could not move the new file {} into place at {}",
                part_path.display(),
                final_path.display()
            )
        }),
    }
}

/// Replace `final_path` with `part_path` only while it still holds exactly
/// `fingerprint`. `read_only` says whether a read-only `final_path` is kept.
pub(super) async fn replace_file_if_unchanged(
    part_path: &Path,
    final_path: &Path,
    fingerprint: ExistingFileFingerprint,
    replacement: Option<ExistingFileFingerprint>,
    read_only: ReadOnlyTarget,
) -> anyhow::Result<()> {
    let part_path = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    let replacement = replacement.map_or(NewBytes::Unmeasured, NewBytes::Known);
    tokio::task::spawn_blocking(move || {
        replace_file_if_unchanged_blocking(
            &part_path,
            &final_path,
            fingerprint,
            replacement,
            None,
            read_only,
        )
    })
    .await?
}

pub(in crate::download) fn publish_file_if_unchanged_blocking(
    part_path: &Path,
    final_path: &Path,
    expected: ExistingFileFingerprint,
    expected_replacement: ExistingFileFingerprint,
) -> anyhow::Result<()> {
    replace_file_if_unchanged_blocking(
        part_path,
        final_path,
        expected,
        NewBytes::Approved(expected_replacement),
        None,
        ReadOnlyTarget::Keep,
    )
}

pub(in crate::download) fn publish_file_if_unchanged_at_mtime_blocking(
    part_path: &Path,
    final_path: &Path,
    expected: ExistingFileFingerprint,
    expected_replacement: ExistingFileFingerprint,
    modified: std::time::SystemTime,
) -> anyhow::Result<()> {
    replace_file_if_unchanged_blocking(
        part_path,
        final_path,
        expected,
        NewBytes::Approved(expected_replacement),
        Some(modified),
        ReadOnlyTarget::Keep,
    )
}

fn replace_file_if_unchanged_blocking(
    part_path: &Path,
    final_path: &Path,
    expected: ExistingFileFingerprint,
    new_bytes: NewBytes,
    modified: Option<std::time::SystemTime>,
    read_only: ReadOnlyTarget,
) -> anyhow::Result<()> {
    // A cheap look before the swap. The bytes are proven after it, on the
    // file the swap displaced, which is put back if they differ.
    match std::fs::symlink_metadata(final_path) {
        Ok(meta)
            if meta.is_file()
                && meta.len() == expected.size
                && modified.is_none_or(|time| meta.modified().ok() == Some(time)) => {}
        Ok(_) => {
            return Err(ConditionalPublishTargetChanged::AfterPlanning {
                path: final_path.to_path_buf(),
            }
            .into());
        }
        Err(error) => {
            return Err(error).context(ConditionalPublishTargetChanged::Unverifiable {
                path: final_path.to_path_buf(),
            });
        }
    }

    let expected_replacement = match new_bytes {
        NewBytes::Approved(approved) => Some(approved),
        NewBytes::Known(_) | NewBytes::Unmeasured => None,
    };
    let replacement = match new_bytes {
        NewBytes::Known(known) => known,
        NewBytes::Approved(_) | NewBytes::Unmeasured => {
            match fingerprint_regular_file_blocking(part_path) {
                Ok(replacement) => replacement,
                Err(error) => {
                    return Err(error)
                        .with_context(|| {
                            format!(
                                "Could not check the new version before replacing {}",
                                final_path.display()
                            )
                        })
                        .context(ConditionalPublishMustRetainPaths {
                            paths: vec![part_path.to_path_buf()],
                        });
                }
            }
        }
    };
    if expected_replacement.is_some_and(|approved| approved != replacement) {
        return Err(anyhow::anyhow!(
            "Did not replace {}: the new version changed after kei checked it",
            final_path.display()
        ))
        .context(ConditionalPublishMustRetainPaths {
            paths: vec![part_path.to_path_buf()],
        });
    }
    // A file an interrupted replacement left beside the copy, and that kei
    // could not identify, blocks every route, not only the one that made
    // it: the user is told kei does not replace the copy until it is gone.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    super::move_aside::refuse_if_blocked(final_path)?;
    #[cfg(target_os = "linux")]
    if crate::kill_point::force_move_aside() {
        return super::move_aside::replace(
            part_path,
            final_path,
            expected,
            expected_replacement,
            modified,
            read_only,
        );
    }
    let displaced_path = match exchange_repair_files_blocking(part_path, final_path, expected) {
        Ok(displaced_path) => displaced_path,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Err(error) if classify_conditional_publish_error(&error).filesystem_unsupported => {
            return super::move_aside::replace(
                part_path,
                final_path,
                expected,
                expected_replacement,
                modified,
                read_only,
            );
        }
        Err(error) if classify_conditional_publish_error(&error).target_changed => {
            return Err(error).context(ConditionalPublishTargetChanged::Unverifiable {
                path: final_path.to_path_buf(),
            });
        }
        Err(error) => {
            return match fingerprint_regular_file_blocking(final_path) {
                Ok(current) if current == expected => Err(error),
                Ok(_) | Err(_) => {
                    Err(error).context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    })
                }
            };
        }
    };
    if let Some(expected_replacement) = expected_replacement {
        match fingerprint_regular_file_blocking(final_path) {
            Ok(installed) if installed == expected_replacement => {}
            Ok(_) => {
                return Err(anyhow::anyhow!(
                    "The new version changed right after kei saved it"
                ))
                .context(ConditionalPublishTargetChanged::Unverifiable {
                    path: final_path.to_path_buf(),
                })
                .context(ConditionalPublishMustRetainPaths {
                    paths: vec![displaced_path],
                });
            }
            Err(error) => {
                return Err(error)
                    .context("Could not check the new version after saving it")
                    .context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    })
                    .context(ConditionalPublishMustRetainPaths {
                        paths: vec![displaced_path],
                    });
            }
        }
    }
    let displaced = match fingerprint_regular_file_blocking(&displaced_path) {
        Ok(displaced) => displaced,
        Err(error) => {
            let restore_result = restore_repair_target_if_unchanged_blocking(
                part_path,
                final_path,
                &displaced_path,
                replacement,
            );
            return match restore_result {
                Ok(true) => Err(error).context(
                    ConditionalPublishTargetChanged::DuringPublication {
                        path: final_path.to_path_buf(),
                    },
                ),
                Ok(false) => Err(error)
                    .context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    })
                    .context(ConditionalPublishMustRetainPaths {
                        paths: vec![displaced_path],
                    }),
                Err(restore_error) => Err(restore_error)
                    .with_context(|| {
                        format!(
                            "Could not check the old version ({error:#}), then hit a problem putting it back"
                        )
                    })
                    .context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    }),
            };
        }
    };
    // CONTRACT: READ_ONLY_COPY_IS_NEVER_REPLACED
    // Checked on the file the swap displaced: the copy may have become
    // read-only after the caller's last look.
    let unchanged = displaced == expected
        && modified.is_none_or(|time| {
            std::fs::metadata(&displaced_path)
                .and_then(|m| m.modified())
                .ok()
                == Some(time)
        });
    if !unchanged || displaced_read_only(&displaced_path, read_only) {
        let restore_result = restore_repair_target_if_unchanged_blocking(
            part_path,
            final_path,
            &displaced_path,
            replacement,
        );
        return match restore_result {
            Ok(true) if unchanged => Err(ConditionalPublishTargetReadOnly {
                path: final_path.to_path_buf(),
            }
            .into()),
            Ok(true) => Err(ConditionalPublishTargetChanged::DuringPublication {
                path: final_path.to_path_buf(),
            }
            .into()),
            Ok(false) => Err(anyhow::anyhow!(
                "The file changed while kei was replacing it"
            ))
            .context(ConditionalPublishTargetChanged::Unverifiable {
                path: final_path.to_path_buf(),
            })
            .context(ConditionalPublishMustRetainPaths {
                paths: vec![displaced_path],
            }),
            Err(error) => Err(error)
                .context("The file changed during the replacement, and kei hit a problem putting it back")
                .context(ConditionalPublishTargetChanged::Unverifiable {
                    path: final_path.to_path_buf(),
                }),
        };
    }

    crate::kill_point::reached("replacement-swapped");
    if let Err(error) = std::fs::remove_file(&displaced_path) {
        tracing::warn!(target: "kei::download::file",
            path = %displaced_path.display(),
            %error,
            "Replaced the file, but could not remove the old version kei moved aside"
        );
    }
    fsync_parent_dir_best_effort_blocking(final_path);
    Ok(())
}

fn restore_repair_target_if_unchanged_blocking(
    part_path: &Path,
    final_path: &Path,
    displaced_path: &Path,
    replacement: ExistingFileFingerprint,
) -> anyhow::Result<bool> {
    restore_repair_target_if_unchanged_with(
        part_path,
        final_path,
        displaced_path,
        replacement,
        restore_exchanged_repair_files_blocking,
    )
}

fn restore_repair_target_if_unchanged_with(
    part_path: &Path,
    final_path: &Path,
    displaced_path: &Path,
    replacement: ExistingFileFingerprint,
    restore: impl FnOnce(&Path, &Path, &Path) -> std::io::Result<()>,
) -> anyhow::Result<bool> {
    if fingerprint_regular_file_blocking(final_path).ok() == Some(replacement) {
        if let Err(error) = restore(part_path, final_path, displaced_path) {
            return Err(error)
                .context(ConditionalPublishTargetChanged::Unverifiable {
                    path: final_path.to_path_buf(),
                })
                .context(ConditionalPublishMustRetainPaths {
                    paths: retained_restore_paths(part_path, displaced_path),
                });
        }
        match fingerprint_regular_file_blocking(part_path) {
            Ok(displaced_replacement) if displaced_replacement == replacement => {}
            Ok(_) => {
                return Err(anyhow::anyhow!(
                    "Put the old version back, but the file moved aside to {} is not the one kei expected; kei keeps both",
                    part_path.display()
                ))
                .context(ConditionalPublishTargetChanged::Unverifiable {
                    path: final_path.to_path_buf(),
                })
                .context(ConditionalPublishMustRetainPaths {
                    paths: retained_restore_paths(part_path, displaced_path),
                });
            }
            Err(error) => {
                return Err(error)
                    .context(
                        "Could not check the file moved aside while putting the old version back",
                    )
                    .context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    })
                    .context(ConditionalPublishMustRetainPaths {
                        paths: retained_restore_paths(part_path, displaced_path),
                    });
            }
        }
        return Ok(true);
    }
    Ok(false)
}

fn retained_restore_paths(part_path: &Path, displaced_path: &Path) -> Vec<PathBuf> {
    let mut paths = vec![part_path.to_path_buf()];
    if displaced_path != part_path {
        paths.push(displaced_path.to_path_buf());
    }
    paths
}

/// Test seam: swaps below these folders fail as on a filesystem that
/// cannot swap two files, such as an SMB share on macOS.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
static REFUSED_SWAPS: crate::fs_util::PathFaults<()> = crate::fs_util::PathFaults::new();

/// Make swaps below `directory` fail as unsupported until the guard drops.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn refuse_swaps_for_tests(directory: &Path) -> crate::fs_util::FaultGuard<()> {
    REFUSED_SWAPS.add(directory.to_path_buf(), ())
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
fn swap_refused_for_tests(path: &Path) -> std::io::Result<()> {
    if REFUSED_SWAPS.below(path).is_some() {
        return Err(std::io::Error::from_raw_os_error(libc::EOPNOTSUPP));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn exchange_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    _expected: ExistingFileFingerprint,
) -> anyhow::Result<PathBuf> {
    #[cfg(test)]
    swap_refused_for_tests(final_path)?;
    renameat2_exchange_blocking(part_path, final_path)?;
    Ok(part_path.to_path_buf())
}

#[cfg(target_os = "linux")]
fn restore_exchanged_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    _displaced_path: &Path,
) -> std::io::Result<()> {
    renameat2_exchange_blocking(part_path, final_path)
}

#[cfg(target_os = "macos")]
fn exchange_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    _expected: ExistingFileFingerprint,
) -> anyhow::Result<PathBuf> {
    #[cfg(test)]
    swap_refused_for_tests(final_path)?;
    rename_exchange_blocking(part_path, final_path)?;
    Ok(part_path.to_path_buf())
}

#[cfg(target_os = "macos")]
fn restore_exchanged_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    _displaced_path: &Path,
) -> std::io::Result<()> {
    rename_exchange_blocking(part_path, final_path)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn exchange_repair_files_blocking(
    _part_path: &Path,
    _final_path: &Path,
    _expected: ExistingFileFingerprint,
) -> anyhow::Result<PathBuf> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic truncated-file replacement is unsupported on this platform",
    )
    .into())
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn restore_exchanged_repair_files_blocking(
    _part_path: &Path,
    _final_path: &Path,
    _displaced_path: &Path,
) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "atomic truncated-file replacement is unsupported on this platform",
    ))
}

/// How many `.repair-backup-N` names are tried before a replacement is
/// refused.
#[cfg(windows)]
const REPAIR_BACKUP_NAMES: u32 = 100;

/// The first free backup name beside `part_path`: `<part>.repair-backup`,
/// then `<part>.repair-backup-1` and so on. `ReplaceFileW` overwrites an
/// existing backup, and one left by an earlier run may hold bytes nobody
/// checked, so a taken name is never reused; it no longer blocks every
/// later replacement of the file either.
#[cfg(windows)]
fn repair_backup_path(part_path: &Path) -> std::io::Result<PathBuf> {
    for number in 0..REPAIR_BACKUP_NAMES {
        let mut name = part_path.as_os_str().to_os_string();
        name.push(".repair-backup");
        if number > 0 {
            name.push(format!("-{number}"));
        }
        let candidate = PathBuf::from(name);
        // symlink_metadata: a dangling link still takes the name.
        match std::fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        format!(
            "{REPAIR_BACKUP_NAMES} repair backups already exist beside {}",
            part_path.display()
        ),
    ))
}

#[cfg(windows)]
fn exchange_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    expected: ExistingFileFingerprint,
) -> anyhow::Result<PathBuf> {
    let backup_path = repair_backup_path(part_path)?;
    let replace_result = replace_file_with_backup_blocking(final_path, part_path, &backup_path);
    finish_windows_repair_exchange_blocking(final_path, &backup_path, expected, replace_result)
}

#[cfg(windows)]
fn finish_windows_repair_exchange_blocking(
    final_path: &Path,
    backup_path: &Path,
    expected: ExistingFileFingerprint,
    result: std::io::Result<()>,
) -> anyhow::Result<PathBuf> {
    use windows_sys::Win32::Foundation::ERROR_UNABLE_TO_MOVE_REPLACEMENT_2;

    match result {
        Ok(()) => Ok(backup_path.to_path_buf()),
        Err(source)
            if source
                .raw_os_error()
                .and_then(|code| u32::try_from(code).ok())
                == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2) =>
        {
            let displaced = match fingerprint_regular_file_blocking(backup_path) {
                Ok(displaced) => displaced,
                Err(error) => {
                    return Err(error)
                        .with_context(|| {
                            format!(
                                "Could not check the original of {} after Windows could not finish replacing it",
                                final_path.display()
                            )
                        })
                        .context(ConditionalPublishMustRetainPaths {
                            paths: vec![backup_path.to_path_buf()],
                        });
                }
            };
            if displaced != expected {
                return Err(ConditionalPublishTargetChanged::DuringPublication {
                    path: final_path.to_path_buf(),
                })
                .context(ConditionalPublishMustRetainPaths {
                    paths: vec![backup_path.to_path_buf()],
                });
            }

            if let Err(error) = move_file_no_replace_blocking(backup_path, final_path) {
                return Err(error)
                    .with_context(|| {
                        format!(
                            "Could not put the original back; it is at {}",
                            backup_path.display()
                        )
                    })
                    .context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    })
                    .context(ConditionalPublishMustRetainPaths {
                        paths: vec![backup_path.to_path_buf()],
                    });
            }
            fsync_parent_dir_best_effort_blocking(final_path);
            Err(source).with_context(|| {
                format!(
                    "Windows could not finish replacing {}; kei put the original back",
                    final_path.display()
                )
            })
        }
        Err(source) => Err(source.into()),
    }
}

#[cfg(windows)]
fn restore_exchanged_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    displaced_path: &Path,
) -> std::io::Result<()> {
    if part_path.try_exists()? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("repair part path changed at {}", part_path.display()),
        ));
    }
    replace_file_with_backup_blocking(final_path, displaced_path, part_path)
}

#[cfg(test)]
mod tests;
