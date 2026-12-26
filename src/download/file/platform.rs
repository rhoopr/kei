//! Platform rename, exchange, hard-link, and directory durability primitives.

use std::path::Path;

use crate::fs_util::ConfinedPath;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::download) enum PublishResult {
    Published,
    DestinationExists,
}

/// Best-effort [`crate::fs_util::fsync_parent_dir`] of `entry`'s folder.
pub(super) fn sync_folder_best_effort(entry: &ConfinedPath) {
    if let Err(error) = crate::fs_util::fsync_parent_dir(entry.path()) {
        tracing::warn!(target: "kei::download::file",
            path = %entry.path().display(),
            %error,
            "Could not write a folder's latest change to disk; a power cut soon after could undo it"
        );
    }
}

/// `part` and `other`, with their folders taken as they are
/// ([`ConfinedPath::in_folder`]).
pub(super) fn entries(part: &Path, other: &Path) -> std::io::Result<(ConfinedPath, ConfinedPath)> {
    Ok((
        ConfinedPath::in_folder(part)?,
        ConfinedPath::in_folder(other)?,
    ))
}

pub(super) async fn publish_part_no_replace(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    let part = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    crate::fs_util::run_blocking(move || {
        let (part, final_entry) = entries(&part, &final_path)?;
        publish_entry_no_replace(&part, &final_entry)
    })
    .await?
}

/// Move `part` to `final_entry` unless something is already there: a
/// rename that refuses to replace where the system and filesystem have one
/// (`RENAME_NOREPLACE` on Linux, `RENAME_EXCL` on macOS, `MoveFileExW` on
/// Windows). Otherwise, as on NFS or exFAT, a Unix system makes a hard link
/// and then removes `part`; exFAT and FAT on macOS and rclone mounts refuse
/// both, so startup stops before syncing there. `EEXIST` means the
/// destination exists.
pub(super) fn publish_entry_no_replace(
    part: &ConfinedPath,
    final_entry: &ConfinedPath,
) -> std::io::Result<PublishResult> {
    match part.rename_no_replace_to(final_entry) {
        Ok(()) => Ok(PublishResult::Published),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(PublishResult::DestinationExists)
        }
        #[cfg(unix)]
        Err(e) if crate::fs_util::is_flagged_rename_unsupported(&e) => {
            match part.hard_link_to(final_entry) {
                Ok(()) => {
                    if let Err(rm_err) = part.remove_entry() {
                        tracing::warn!(target: "kei::download::file",
                            path = %part.path().display(),
                            error = %rm_err,
                            "Saved the file, but could not remove its temporary copy; it is safe to delete while kei is not running"
                        );
                    }
                    Ok(PublishResult::Published)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    Ok(PublishResult::DestinationExists)
                }
                Err(e) => destination_exists_or(no_hard_links(e), final_entry.path()),
            }
        }
        Err(e) => destination_exists_or(e, final_entry.path()),
    }
}

#[cfg(windows)]
pub(super) use crate::fs_util::move_file_no_replace_blocking;
#[cfg(windows)]
use crate::fs_util::windows_api_path;

#[cfg(windows)]
pub(super) fn replace_file_with_backup_blocking(
    final_path: &Path,
    replacement_path: &Path,
    backup_path: &Path,
) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{REPLACEFILE_WRITE_THROUGH, ReplaceFileW};

    let final_path = windows_api_path(final_path)?;
    let replacement = windows_api_path(replacement_path)?;
    let backup = windows_api_path(backup_path)?;
    // SAFETY: every path is a live NUL-terminated absolute Windows string
    // with extended-length support. The final
    // path exists, the replacement is the verified `.part` file, and Windows
    // atomically moves the displaced bytes to the distinct backup path.
    let rc = unsafe {
        ReplaceFileW(
            final_path.as_ptr(),
            replacement.as_ptr(),
            backup.as_ptr(),
            REPLACEFILE_WRITE_THROUGH,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if rc != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Linux gives `EPERM` for a hard link on a filesystem without them, such as
/// an rclone mount. Only called once the flagged rename was refused as
/// unsupported, so no way to publish is left there.
#[cfg(unix)]
fn no_hard_links(error: std::io::Error) -> std::io::Error {
    if error.raw_os_error() == Some(libc::EPERM) {
        std::io::Error::new(std::io::ErrorKind::Unsupported, error)
    } else {
        error
    }
}

fn destination_exists_or(err: std::io::Error, final_path: &Path) -> std::io::Result<PublishResult> {
    if final_path.try_exists().unwrap_or(false) {
        Ok(PublishResult::DestinationExists)
    } else {
        Err(err)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use crate::fs_util::windows_api_path;
    use std::path::Path;

    #[test]
    fn windows_api_paths_resolve_win32_syntax() {
        for (input, expected) in [
            (
                r"C:/photos/./nested/../media.jpg",
                r"\\?\C:\photos\media.jpg",
            ),
            (
                r"\\server\share\photos\media.jpg",
                r"\\?\UNC\server\share\photos\media.jpg",
            ),
            (r"\\?\C:\photos\media.jpg", r"\\?\C:\photos\media.jpg"),
            (
                r"\\?\UNC\server\share\media.jpg",
                r"\\?\UNC\server\share\media.jpg",
            ),
            (r"\\.\C:\photos\media.jpg", r"\\.\C:\photos\media.jpg"),
        ] {
            let mut units: Vec<u16> = expected.encode_utf16().collect();
            units.push(0);
            assert_eq!(
                windows_api_path(Path::new(input)).unwrap(),
                units,
                "{input}"
            );
        }
        let relative = Path::new("native-relative.jpg");
        assert_eq!(
            windows_api_path(relative).unwrap(),
            windows_api_path(&std::path::absolute(relative).unwrap()).unwrap()
        );
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::{ConfinedPath, PublishResult, entries, publish_entry_no_replace};
    use tempfile::TempDir;

    #[test]
    fn publication_refuses_an_existing_destination() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("a.jpg.kei-tmp");
        let final_path = dir.path().join("a.jpg");
        std::fs::write(&part, b"new").unwrap();

        let (part_entry, final_entry) = entries(&part, &final_path).unwrap();
        assert_eq!(
            publish_entry_no_replace(&part_entry, &final_entry).unwrap(),
            PublishResult::Published
        );
        assert!(!part.exists());
        assert_eq!(std::fs::read(&final_path).unwrap(), b"new");

        std::fs::write(&part, b"other").unwrap();
        assert_eq!(
            publish_entry_no_replace(&part_entry, &final_entry).unwrap(),
            PublishResult::DestinationExists
        );
        assert_eq!(std::fs::read(&part).unwrap(), b"other");
        assert_eq!(std::fs::read(&final_path).unwrap(), b"new");
    }

    /// A folder that became a link since the download started is refused
    /// at publication, and nothing lands where the link points.
    #[test]
    fn contract_publish_stays_below_download_folder_publication_refuses_a_folder_now_a_link() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let album = base.path().join("Trip");
        std::fs::create_dir(&album).unwrap();
        let part = album.join("a.jpg.kei-tmp");
        std::fs::write(&part, b"new").unwrap();
        std::fs::write(outside.path().join("a.jpg.kei-tmp"), b"outside").unwrap();
        let part_entry = ConfinedPath::open(base.path(), &part).unwrap();
        let final_entry = part_entry.sibling(&album.join("a.jpg")).unwrap();

        std::fs::rename(&album, base.path().join("moved")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &album).unwrap();

        let error = publish_entry_no_replace(&part_entry, &final_entry).unwrap_err();
        assert!(error.to_string().contains("is a link"), "{error}");
        assert!(!outside.path().join("a.jpg").exists());
        assert_eq!(
            std::fs::read(base.path().join("moved/a.jpg.kei-tmp")).unwrap(),
            b"new"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn exchange_swaps_two_files() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("a.jpg.kei-tmp");
        let final_path = dir.path().join("a.jpg");
        std::fs::write(&part, b"new").unwrap();
        std::fs::write(&final_path, b"old").unwrap();
        let (part_entry, final_entry) = entries(&part, &final_path).unwrap();
        part_entry.exchange_with(&final_entry).unwrap();
        assert_eq!(std::fs::read(&final_path).unwrap(), b"new");
        assert_eq!(std::fs::read(&part).unwrap(), b"old");
    }
}
