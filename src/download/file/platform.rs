//! Platform rename, exchange, hard-link, and directory durability primitives.

use std::path::Path;

use crate::fs_util::ConfinedPath;

#[cfg(windows)]
pub(super) fn fsync_parent_dir_best_effort_blocking(path: &Path) {
    if let Err(error) = crate::fs_util::fsync_parent_dir(path) {
        tracing::warn!(target: "kei::download::file",
            path = %path.display(),
            %error,
            "Could not write a folder's latest change to disk; a power cut soon after could undo it"
        );
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::download) enum PublishResult {
    Published,
    DestinationExists,
}

/// Best-effort [`ConfinedPath::sync_folder`] of `entry`'s open folder.
pub(super) fn sync_folder_best_effort(entry: &ConfinedPath) {
    if let Err(error) = entry.sync_folder() {
        tracing::warn!(target: "kei::download::file",
            path = %entry.path().display(),
            %error,
            "Could not write a folder's latest change to disk; a power cut soon after could undo it"
        );
    }
}

/// `part` and `other` in their folders ([`ConfinedPath::in_folder`]). When
/// they share a folder, it is opened once for both.
pub(super) fn entries(part: &Path, other: &Path) -> std::io::Result<(ConfinedPath, ConfinedPath)> {
    let part = ConfinedPath::in_folder(part)?;
    let other = match part.sibling(other) {
        Ok(other) => other,
        Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
            ConfinedPath::in_folder(other)?
        }
        Err(error) => return Err(error),
    };
    Ok((part, other))
}

pub(super) async fn publish_part_no_replace(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    let part = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    crate::fs_util::run_blocking(move || publish_no_replace_blocking(&part, &final_path)).await?
}

/// Move `part_path` to `final_path` unless something is already there,
/// through their open folders. See [`publish_entry_no_replace`].
pub(super) fn publish_no_replace_blocking(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    let (part, final_entry) = entries(part_path, final_path)?;
    publish_entry_no_replace(&part, &final_entry)
}

/// Move `part` to `final_entry` unless something is already there. Both
/// names are taken in their open folders, never looked up by path again:
/// a rename that refuses to replace where the system and filesystem have
/// one (`RENAME_NOREPLACE` on Linux, `RENAME_EXCL` on macOS, `MoveFileExW`
/// on Windows). Otherwise, as on NFS or exFAT, a Unix system makes a hard
/// link and then removes `part`; exFAT and FAT on macOS refuse both, so
/// startup stops before syncing there. `EEXIST` means the destination
/// exists.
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
                Err(e) => destination_exists_or(e, final_entry.path()),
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
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::Path;

    #[test]
    fn windows_api_paths_preserve_native_units_and_resolve_win32_syntax() {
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
        let mut native: Vec<u16> = r"C:\photos\".encode_utf16().collect();
        native.push(0xd800);
        native.extend(".jpg".encode_utf16());
        let mut expected: Vec<u16> = r"\\?\".encode_utf16().collect();
        expected.extend(&native);
        expected.push(0);
        assert_eq!(
            windows_api_path(Path::new(&OsString::from_wide(&native))).unwrap(),
            expected
        );
        native.push(0);
        assert_eq!(
            windows_api_path(Path::new(&OsString::from_wide(&native)))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::{PublishResult, entries, publish_entry_no_replace, publish_part_no_replace};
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

    #[tokio::test]
    async fn publish_part_no_replace_keeps_an_existing_destination() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("a.jpg.kei-tmp");
        let final_path = dir.path().join("a.jpg");
        std::fs::write(&final_path, b"kept").unwrap();
        std::fs::write(&part, b"new").unwrap();

        let result = publish_part_no_replace(&part, &final_path).await.unwrap();
        assert_eq!(result, PublishResult::DestinationExists);
        assert_eq!(std::fs::read(&final_path).unwrap(), b"kept");
        assert_eq!(std::fs::read(&part).unwrap(), b"new");
    }

    /// The folder is opened once. When it is swapped for a link after
    /// that, publication refuses instead of following the link, and
    /// nothing lands where the link points.
    #[test]
    fn publication_never_follows_a_folder_swapped_for_a_link() {
        let base = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let album = base.path().join("Trip");
        std::fs::create_dir(&album).unwrap();
        let part = album.join("a.jpg.kei-tmp");
        std::fs::write(&part, b"new").unwrap();
        let (part_entry, final_entry) = entries(&part, &album.join("a.jpg")).unwrap();

        std::fs::rename(&album, base.path().join("moved")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &album).unwrap();

        assert!(publish_entry_no_replace(&part_entry, &final_entry).is_err());
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        assert_eq!(
            std::fs::read(base.path().join("moved/a.jpg.kei-tmp")).unwrap(),
            b"new"
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn exchange_swaps_two_files_in_their_open_folder() {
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
