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
    #[error("Refusing to replace {path} because its bytes changed after write planning")]
    AfterPlanning { path: PathBuf },
    #[error(
        "Refusing to replace {path} because its bytes changed during conditional publication; the original target was restored"
    )]
    DuringPublication { path: PathBuf },
    #[error(
        "Refusing to replace {path} because the target changed or could not be verified after write planning"
    )]
    Unverifiable { path: PathBuf },
}

#[derive(Debug, thiserror::Error)]
#[error("Conditional publication must retain paths: {paths:?}")]
pub(super) struct ConditionalPublishMustRetainPaths {
    pub(super) paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::download) struct ConditionalPublishErrorDisposition {
    pub(in crate::download) target_changed: bool,
    #[cfg(target_os = "linux")]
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
    #[cfg(target_os = "linux")]
    let filesystem_unsupported = error
        .downcast_ref::<std::io::Error>()
        .is_some_and(super::platform::is_renameat2_unsupported);
    let retained_paths = error
        .downcast_ref::<ConditionalPublishMustRetainPaths>()
        .map(|marker| marker.paths.clone())
        .unwrap_or_default();
    ConditionalPublishErrorDisposition {
        target_changed,
        #[cfg(target_os = "linux")]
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
    /// Replace one selected local copy after its byte and time policy was checked.
    ReplaceLocal {
        fingerprint: ExistingFileFingerprint,
        modified: Option<std::time::SystemTime>,
    },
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
        return replace_file_if_unchanged(part_path, final_path, expected).await;
    }

    match publish_part_no_replace(part_path, final_path).await {
        Ok(PublishResult::Published) => {
            crate::fs_util::fsync_parent_dir_async_best_effort(final_path).await;
            Ok(())
        }
        Ok(PublishResult::DestinationExists) => anyhow::bail!(
            "Refusing to publish {} because it appeared after write planning",
            final_path.display()
        ),
        Err(error) => Err(error).with_context(|| {
            format!(
                "Could not publish prepared file {} -> {}",
                part_path.display(),
                final_path.display()
            )
        }),
    }
}

#[cfg(feature = "xmp")]
pub(super) async fn replace_file_if_unchanged(
    part_path: &Path,
    final_path: &Path,
    expected: ExistingFileFingerprint,
) -> anyhow::Result<()> {
    let part_path = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        replace_file_if_unchanged_blocking(&part_path, &final_path, expected, None, None)
    })
    .await
    .map_err(std::io::Error::other)?
}

pub(super) async fn replace_local_file_if_unchanged(
    part_path: &Path,
    final_path: &Path,
    fingerprint: ExistingFileFingerprint,
    modified: Option<std::time::SystemTime>,
) -> anyhow::Result<()> {
    let part_path = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        replace_file_if_unchanged_blocking(&part_path, &final_path, fingerprint, None, modified)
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
        Some(expected_replacement),
        None,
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
        Some(expected_replacement),
        Some(modified),
    )
}

fn replace_file_if_unchanged_blocking(
    part_path: &Path,
    final_path: &Path,
    expected: ExistingFileFingerprint,
    expected_replacement: Option<ExistingFileFingerprint>,
    modified: Option<std::time::SystemTime>,
) -> anyhow::Result<()> {
    let current = match fingerprint_regular_file_blocking(final_path) {
        Ok(current) => current,
        Err(error) => {
            return Err(error).context(ConditionalPublishTargetChanged::Unverifiable {
                path: final_path.to_path_buf(),
            });
        }
    };
    if current != expected
        || modified.is_some_and(|time| {
            std::fs::metadata(final_path)
                .and_then(|m| m.modified())
                .ok()
                != Some(time)
        })
    {
        return Err(ConditionalPublishTargetChanged::AfterPlanning {
            path: final_path.to_path_buf(),
        }
        .into());
    }

    let replacement = match fingerprint_regular_file_blocking(part_path) {
        Ok(replacement) => replacement,
        Err(error) => {
            return Err(error)
                .with_context(|| {
                    format!("Could not verify replacement file {}", part_path.display())
                })
                .context(ConditionalPublishMustRetainPaths {
                    paths: vec![part_path.to_path_buf()],
                });
        }
    };
    if expected_replacement.is_some_and(|approved| approved != replacement) {
        return Err(anyhow::anyhow!(
            "Refusing to publish {} because its bytes changed after validation",
            part_path.display()
        ))
        .context(ConditionalPublishMustRetainPaths {
            paths: vec![part_path.to_path_buf()],
        });
    }
    // Pin the existing fallback lane only in dedicated subprocess tests.
    #[cfg(all(test, target_os = "linux"))]
    if crate::test_helpers::process_death_force_journal()
        || super::replacement_recovery::tests::terminal_fixture_active(part_path)
    {
        return super::replacement_recovery::publish_with_mtime(
            part_path,
            final_path,
            expected,
            replacement,
            modified,
        );
    }
    let displaced_path = match exchange_repair_files_blocking(part_path, final_path, expected) {
        Ok(displaced_path) => displaced_path,
        #[cfg(target_os = "linux")]
        Err(error) if classify_conditional_publish_error(&error).filesystem_unsupported => {
            return super::replacement_recovery::publish_with_mtime(
                part_path,
                final_path,
                expected,
                replacement,
                modified,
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
                    "Published replacement at {} no longer matches the validated bytes",
                    final_path.display()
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
                    .with_context(|| {
                        format!(
                            "Could not verify the published replacement at {}",
                            final_path.display()
                        )
                    })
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
                            "Could not restore {} after displaced-target verification failed: {error:#}",
                            final_path.display()
                        )
                    })
                    .context(ConditionalPublishTargetChanged::Unverifiable {
                        path: final_path.to_path_buf(),
                    }),
            };
        }
    };
    if displaced != expected
        || modified.is_some_and(|time| {
            std::fs::metadata(&displaced_path)
                .and_then(|m| m.modified())
                .ok()
                != Some(time)
        })
    {
        let restore_result = restore_repair_target_if_unchanged_blocking(
            part_path,
            final_path,
            &displaced_path,
            replacement,
        );
        return match restore_result {
            Ok(true) => Err(ConditionalPublishTargetChanged::DuringPublication {
                path: final_path.to_path_buf(),
            }
            .into()),
            Ok(false) => Err(anyhow::anyhow!(
                "Refusing to replace {} because its bytes changed during conditional publication",
                final_path.display()
            ))
            .context(ConditionalPublishTargetChanged::Unverifiable {
                path: final_path.to_path_buf(),
            })
            .context(ConditionalPublishMustRetainPaths {
                paths: vec![displaced_path],
            }),
            Err(error) => Err(error)
                .with_context(|| {
                    format!(
                        "Could not restore {} after its bytes changed during conditional publication",
                        final_path.display()
                    )
                })
                .context(ConditionalPublishTargetChanged::Unverifiable {
                    path: final_path.to_path_buf(),
                }),
        };
    }

    if let Err(error) = std::fs::remove_file(&displaced_path) {
        tracing::warn!(target: "kei::download::file",
            path = %displaced_path.display(),
            %error,
            "Failed to remove displaced file after verified replacement"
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
                    "Restoring {} displaced different bytes to {}",
                    final_path.display(),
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
                    .with_context(|| {
                        format!(
                            "Could not verify the entry displaced while restoring {}",
                            final_path.display()
                        )
                    })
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

#[cfg(target_os = "linux")]
fn exchange_repair_files_blocking(
    part_path: &Path,
    final_path: &Path,
    _expected: ExistingFileFingerprint,
) -> anyhow::Result<PathBuf> {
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
            let source_message = source.to_string();
            let displaced = match fingerprint_regular_file_blocking(backup_path) {
                Ok(displaced) => displaced,
                Err(error) => {
                    return Err(error)
                        .with_context(|| {
                            format!(
                                "Could not verify the partially displaced repair target; it remains at {}",
                                backup_path.display()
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
                            "Could not restore {}; the original bytes remain at {}",
                            final_path.display(),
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
                    "Windows file replacement partially failed after moving {}; the original target was restored: {source_message}",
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
