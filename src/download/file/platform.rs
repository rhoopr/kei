//! Platform rename, exchange, hard-link, and directory durability primitives.

use std::path::Path;

#[cfg(all(unix, not(target_os = "linux")))]
use tokio::fs;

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

#[cfg(target_os = "linux")]
pub(super) async fn publish_part_no_replace(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    let part = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    tokio::task::spawn_blocking(move || publish_no_replace_blocking(&part, &final_path))
        .await
        .map_err(std::io::Error::other)?
}

/// Move `part_path` to `final_path` unless something is already there.
/// `RENAME_NOREPLACE` where the filesystem has it; otherwise a hard link
/// and then removal of `part_path`, as on NFS.
#[cfg(target_os = "linux")]
pub(super) fn publish_no_replace_blocking(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    match renameat2_no_replace_blocking(part_path, final_path) {
        Ok(()) => Ok(PublishResult::Published),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(PublishResult::DestinationExists)
        }
        Err(e) if is_renameat2_unsupported(&e) => match std::fs::hard_link(part_path, final_path) {
            Ok(()) => {
                if let Err(rm_err) = std::fs::remove_file(part_path) {
                    tracing::warn!(target: "kei::download::file",
                        path = %part_path.display(),
                        error = %rm_err,
                        "Saved the file, but could not remove its temporary copy; it is safe to delete while kei is not running"
                    );
                }
                Ok(PublishResult::Published)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Ok(PublishResult::DestinationExists)
            }
            Err(e) => destination_exists_or(e, final_path),
        },
        Err(e) => destination_exists_or(e, final_path),
    }
}

#[cfg(target_os = "linux")]
fn renameat2_no_replace_blocking(part_path: &Path, final_path: &Path) -> std::io::Result<()> {
    renameat2_blocking(part_path, final_path, libc::RENAME_NOREPLACE)
}

#[cfg(target_os = "linux")]
pub(super) fn renameat2_exchange_blocking(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<()> {
    renameat2_blocking(part_path, final_path, libc::RENAME_EXCHANGE)
}

#[cfg(target_os = "linux")]
fn renameat2_blocking(
    part_path: &Path,
    final_path: &Path,
    flags: libc::c_uint,
) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let part_c = CString::new(part_path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let final_c = CString::new(final_path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    // SAFETY: both path arguments are valid NUL-terminated C strings, AT_FDCWD
    // asks the kernel to resolve them from the current working directory when
    // they are relative, and callers pass one documented renameat2 flag. No
    // Rust references are shared with the kernel after the call.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            part_c.as_ptr(),
            libc::AT_FDCWD,
            final_c.as_ptr(),
            flags,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Whether the filesystem refuses to swap two files, so a replacement
/// moves the old file aside instead.
#[cfg(target_os = "linux")]
pub(super) fn is_exchange_unsupported(e: &std::io::Error) -> bool {
    is_renameat2_unsupported(e)
}

/// Whether the filesystem refuses to swap two files, as some SMB shares
/// do, so a replacement moves the old file aside instead.
#[cfg(target_os = "macos")]
pub(super) fn is_exchange_unsupported(e: &std::io::Error) -> bool {
    is_renamex_unsupported(e)
}

#[cfg(target_os = "linux")]
fn is_renameat2_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)
    )
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(super) async fn publish_part_no_replace(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    publish_part_by_hard_link(part_path, final_path)
        .await
        .or_else(|link_err| destination_exists_or(link_err, final_path))
}

/// `renamex_np` with `RENAME_EXCL` publishes in one step. A filesystem that
/// refuses the flag falls back to the hard link; exFAT and FAT refuse both,
/// so startup stops before syncing there. `EEXIST` still means the
/// destination exists.
#[cfg(target_os = "macos")]
pub(super) async fn publish_part_no_replace(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    let part = part_path.to_path_buf();
    let final_path = final_path.to_path_buf();
    tokio::task::spawn_blocking(move || publish_no_replace_blocking(&part, &final_path))
        .await
        .map_err(std::io::Error::other)?
}

/// Move `part_path` to `final_path` unless something is already there.
#[cfg(target_os = "macos")]
pub(super) fn publish_no_replace_blocking(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    match renamex_blocking(part_path, final_path, libc::RENAME_EXCL) {
        Ok(()) => Ok(PublishResult::Published),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(PublishResult::DestinationExists)
        }
        Err(e) if is_renamex_unsupported(&e) => match std::fs::hard_link(part_path, final_path) {
            Ok(()) => {
                if let Err(rm_err) = std::fs::remove_file(part_path) {
                    tracing::warn!(target: "kei::download::file",
                        path = %part_path.display(),
                        error = %rm_err,
                        "Saved the file, but could not remove its temporary copy; it is safe to delete while kei is not running"
                    );
                }
                Ok(PublishResult::Published)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                Ok(PublishResult::DestinationExists)
            }
            Err(e) => destination_exists_or(e, final_path),
        },
        Err(e) => destination_exists_or(e, final_path),
    }
}

#[cfg(target_os = "macos")]
fn is_renamex_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS)
    )
}

#[cfg(target_os = "macos")]
pub(super) fn rename_exchange_blocking(part_path: &Path, final_path: &Path) -> std::io::Result<()> {
    renamex_blocking(part_path, final_path, libc::RENAME_SWAP)
}

#[cfg(target_os = "macos")]
fn renamex_blocking(
    part_path: &Path,
    final_path: &Path,
    flags: libc::c_uint,
) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let part = CString::new(part_path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let final_path = CString::new(final_path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    // SAFETY: both paths are owned, NUL-terminated C strings that outlive the
    // call, and callers pass one documented flag: RENAME_EXCL, which refuses
    // an existing destination with EEXIST, or RENAME_SWAP, which atomically
    // exchanges two existing entries. The kernel keeps no Rust references.
    let rc = unsafe { libc::renamex_np(part.as_ptr(), final_path.as_ptr(), flags) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
async fn publish_part_by_hard_link(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    match fs::hard_link(part_path, final_path).await {
        Ok(()) => {
            if let Err(rm_err) = fs::remove_file(part_path).await {
                tracing::warn!(target: "kei::download::file",
                    path = %part_path.display(),
                    error = %rm_err,
                    "Saved the file, but could not remove its temporary copy; it is safe to delete while kei is not running"
                );
            }
            Ok(PublishResult::Published)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(PublishResult::DestinationExists)
        }
        Err(e) => Err(e),
    }
}

#[cfg(windows)]
pub(super) async fn publish_part_no_replace(
    part_path: &Path,
    final_path: &Path,
) -> std::io::Result<PublishResult> {
    let part = part_path.to_path_buf();
    let final_path_buf = final_path.to_path_buf();
    let rename_result =
        tokio::task::spawn_blocking(move || move_file_no_replace_blocking(&part, &final_path_buf))
            .await
            .map_err(std::io::Error::other)?;

    match rename_result {
        Ok(()) => Ok(PublishResult::Published),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            Ok(PublishResult::DestinationExists)
        }
        Err(e) => destination_exists_or(e, final_path),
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

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::{PublishResult, publish_part_no_replace, renamex_blocking};
    use tempfile::TempDir;

    #[test]
    fn renamex_excl_publishes_and_refuses_an_existing_destination() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("a.jpg.kei-tmp");
        let final_path = dir.path().join("a.jpg");
        std::fs::write(&part, b"new").unwrap();

        renamex_blocking(&part, &final_path, libc::RENAME_EXCL).unwrap();
        assert!(!part.exists());
        assert_eq!(std::fs::read(&final_path).unwrap(), b"new");

        std::fs::write(&part, b"other").unwrap();
        let err = renamex_blocking(&part, &final_path, libc::RENAME_EXCL).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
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
}
