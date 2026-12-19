//! Confined local copies and retained verification through state finalization.

use std::path::Path;

use anyhow::Context;

use super::fingerprint::{ExistingFileFingerprint, fingerprint_open_file_snapshot_blocking};
use crate::fs_util::{ConfinedPath, ConfinedRoot, FileIdentity, file_identity};

/// What [`remove_recorded_temp_blocking`] found at a recorded path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordedTemp {
    /// It was the file kei recorded; it is removed and its folder synced.
    Removed,
    /// Nothing is there.
    Missing,
    /// Something else is there, and it is left as it is.
    Kept(&'static str),
}

// CONTRACT: TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP
// A temporary file a stopped run left is removed only while it is the exact
// file kei recorded (its inode, or its file id on Windows where the
// filesystem gives one) and still holds the bytes kei wrote; its folder is
// synced afterwards. Links, folders and any other file stay. Only the file
// number is compared, not the device or volume number, which can change when
// a network or removable volume is mounted again; the bytes must still match.
pub(crate) fn remove_recorded_temp_blocking(
    root: &Path,
    path: &Path,
    expected: ExistingFileFingerprint,
    expected_identity: Option<FileIdentity>,
) -> anyhow::Result<RecordedTemp> {
    remove_checked(root, path, |actual| *actual == expected, expected_identity)
}

// CONTRACT: TEMP_FILE_DELETE_REQUIRES_DURABLE_OWNERSHIP
// After a replacement of `path` was found finished on restart, the copy it
// displaced to a staging path for `path` is removed only while it holds
// `recorded`, the bytes the copy's row recorded before the replacement.
// Each file is removed only if it is still the one whose bytes were just
// checked; links, folders and files with other bytes stay. A file that
// cannot be checked or removed is logged and stays, and the others are
// still tried. Returns how many were removed.
pub(crate) fn remove_displaced_copies_blocking(
    root: &Path,
    path: &Path,
    suffix: &str,
    recorded: [u8; 32],
) -> anyhow::Result<usize> {
    let mut removed = 0;
    for candidate in super::staging::displaced_candidates(path, suffix)? {
        match remove_displaced_copy_blocking(root, &candidate, recorded) {
            Ok(RecordedTemp::Removed) => {
                tracing::info!(target: "kei::download::file",
                    path = %candidate.display(),
                    "Removed the old copy an interrupted replacement left");
                removed += 1;
            }
            Ok(RecordedTemp::Missing | RecordedTemp::Kept(_)) => {}
            Err(error) => {
                tracing::warn!(target: "kei::download::file",
                    path = %candidate.display(),
                    error = %format!("{error:#}"),
                    "Could not check a file an interrupted replacement may have left; kei leaves it in place");
            }
        }
    }
    Ok(removed)
}

/// Remove the regular file at `path`, a copy a finished replacement
/// displaced there, only while it holds `recorded`, the bytes the copy's
/// row recorded before the replacement.
pub(crate) fn remove_displaced_copy_blocking(
    root: &Path,
    path: &Path,
    recorded: [u8; 32],
) -> anyhow::Result<RecordedTemp> {
    remove_checked(root, path, |actual| actual.sha256 == recorded, None)
}

/// Remove the regular file at `path` while `accept` takes its bytes and,
/// with `expected_identity`, it is that file. The file removed is always
/// the one whose bytes were checked, where the filesystem gives an id.
/// `root` is the download folder `path` is below: no folder between them
/// is followed when it is a link.
pub(super) fn remove_checked(
    root: &Path,
    path: &Path,
    accept: impl FnOnce(&ExistingFileFingerprint) -> bool,
    expected_identity: Option<FileIdentity>,
) -> anyhow::Result<RecordedTemp> {
    // CONTRACT: PUBLISH_STAYS_BELOW_DOWNLOAD_FOLDER
    let confined = match ConfinedPath::open(root, path, ConfinedRoot::Trusted) {
        Ok(confined) => confined,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecordedTemp::Missing);
        }
        Err(error) => return Err(error.into()),
    };
    // No-follow: a link at the path is never opened or removed.
    let mut file = match confined.open_regular() {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecordedTemp::Missing);
        }
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            return Ok(RecordedTemp::Kept(
                "it is not a file (it may be a folder or a link)",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let identity = file_identity(&file).ok();
    if let Some(expected_identity) = expected_identity
        && !identity.is_some_and(|identity| identity.same_file_number(expected_identity))
    {
        return Ok(RecordedTemp::Kept("it is a different file"));
    }
    let actual = fingerprint_open_file_snapshot_blocking(&mut file, path)?.fingerprint;
    if !accept(&actual) {
        return Ok(RecordedTemp::Kept("its bytes changed"));
    }
    drop(file);
    let removed = match identity {
        // The file just checked must still be at the path when it goes.
        Some(identity) => confined.remove_regular(identity),
        // Only a Windows filesystem without file ids; the bytes were checked.
        None => std::fs::remove_file(path),
    };
    match removed {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecordedTemp::Kept("it changed while kei checked it"));
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("Could not remove temporary file {}", path.display()));
        }
    }
    crate::fs_util::fsync_parent_dir(path)
        .with_context(|| format!("Could not flush the folder of {} to disk", path.display()))?;
    Ok(RecordedTemp::Removed)
}

#[cfg(test)]
mod tests {
    use super::{RecordedTemp, remove_displaced_copies_blocking, remove_recorded_temp_blocking};
    use crate::download::file::ExistingFileFingerprint;
    use crate::fs_util::file_identity;
    use sha2::{Digest, Sha256};

    fn fingerprint(bytes: &[u8]) -> ExistingFileFingerprint {
        ExistingFileFingerprint {
            size: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        }
    }

    fn identity(path: &std::path::Path) -> crate::fs_util::FileIdentity {
        file_identity(&std::fs::File::open(path).unwrap()).unwrap()
    }

    #[test]
    fn contract_temp_file_delete_requires_durable_ownership_removes_only_the_recorded_file() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join(".kei-metadata-1-0.kei-tmp");
        std::fs::write(&temp, b"prepared").unwrap();
        let recorded = identity(&temp);

        // The recorded file with changed bytes is kept.
        std::fs::write(&temp, b"prepared and edited").unwrap();
        assert_eq!(
            remove_recorded_temp_blocking(
                temp.parent().unwrap(),
                &temp,
                fingerprint(b"prepared"),
                Some(recorded)
            )
            .unwrap(),
            RecordedTemp::Kept("its bytes changed")
        );
        assert_eq!(std::fs::read(&temp).unwrap(), b"prepared and edited");

        // Another file with the recorded bytes is kept.
        let other = dir.path().join("other");
        std::fs::write(&other, b"prepared").unwrap();
        std::fs::rename(&other, &temp).unwrap();
        assert_ne!(identity(&temp), recorded);
        assert_eq!(
            remove_recorded_temp_blocking(
                temp.parent().unwrap(),
                &temp,
                fingerprint(b"prepared"),
                Some(recorded)
            )
            .unwrap(),
            RecordedTemp::Kept("it is a different file")
        );
        assert_eq!(std::fs::read(&temp).unwrap(), b"prepared");

        // The recorded file with its bytes is removed, once.
        let recorded = identity(&temp);
        assert_eq!(
            remove_recorded_temp_blocking(
                temp.parent().unwrap(),
                &temp,
                fingerprint(b"prepared"),
                Some(recorded)
            )
            .unwrap(),
            RecordedTemp::Removed
        );
        assert!(!temp.exists());
        assert_eq!(
            remove_recorded_temp_blocking(
                temp.parent().unwrap(),
                &temp,
                fingerprint(b"prepared"),
                Some(recorded)
            )
            .unwrap(),
            RecordedTemp::Missing
        );
    }

    /// A volume mounted again can report another device number for the same
    /// file; the file number and bytes still identify it.
    #[test]
    fn contract_temp_file_delete_requires_durable_ownership_survives_a_new_device_number() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join(".kei-metadata-1-0.kei-tmp");
        std::fs::write(&temp, b"prepared").unwrap();
        let recorded = identity(&temp).remounted();
        assert_ne!(recorded, identity(&temp));
        assert_eq!(
            remove_recorded_temp_blocking(
                temp.parent().unwrap(),
                &temp,
                fingerprint(b"prepared"),
                Some(recorded)
            )
            .unwrap(),
            RecordedTemp::Removed
        );
        assert!(!temp.exists());
    }

    #[cfg(unix)]
    #[test]
    fn contract_temp_file_delete_requires_durable_ownership_never_follows_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("photo.jpg");
        std::fs::write(&target, b"prepared").unwrap();
        let temp = dir.path().join(".kei-metadata-1-0.kei-tmp");
        std::os::unix::fs::symlink(&target, &temp).unwrap();
        assert_eq!(
            remove_recorded_temp_blocking(
                temp.parent().unwrap(),
                &temp,
                fingerprint(b"prepared"),
                Some(identity(&target))
            )
            .unwrap(),
            RecordedTemp::Kept("it is not a file (it may be a folder or a link)")
        );
        assert!(std::fs::symlink_metadata(&temp).is_ok());
        assert_eq!(std::fs::read(&target).unwrap(), b"prepared");
    }

    /// A temporary file is removed only from the download folder: not
    /// through a linked folder inside it (a symlink, or a junction on
    /// Windows), even when the file there is the one kei recorded.
    #[test]
    fn contract_publish_stays_below_download_folder_temp_files_are_never_removed_through_a_link() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let photos = base.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        crate::test_helpers::link_folder(outside.path(), &photos.join("Trip"));
        let target = outside.path().join(".kei-metadata-1-0.kei-tmp");
        std::fs::write(&target, b"prepared").unwrap();
        let temp = photos.join("Trip/.kei-metadata-1-0.kei-tmp");

        assert!(
            remove_recorded_temp_blocking(
                &photos,
                &temp,
                fingerprint(b"prepared"),
                Some(identity(&target))
            )
            .is_err()
        );
        let recorded: [u8; 32] = Sha256::digest(b"prepared").into();
        let copy = photos.join("Trip/IMG_0001.JPG");
        let displaced =
            crate::download::file::staging::staging_path(&copy, b"v2", ".kei-part").unwrap();
        std::fs::write(&displaced, b"prepared").unwrap();
        assert_eq!(
            remove_displaced_copies_blocking(&photos, &copy, ".kei-part", recorded).unwrap(),
            0
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"prepared");
        assert_eq!(std::fs::read(&displaced).unwrap(), b"prepared");
    }

    /// Only staging files of this copy that hold the recorded old bytes go:
    /// not one with other bytes, not a link to the old bytes, and not the
    /// copy itself.
    #[test]
    fn contract_temp_file_delete_requires_durable_ownership_removes_only_displaced_recorded_bytes()
    {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("IMG_0001.JPG");
        std::fs::write(&copy, b"new version").unwrap();
        let staging = |checksum: &[u8]| {
            crate::download::file::staging::staging_path(&copy, checksum, ".kei-part").unwrap()
        };
        let displaced = staging(b"v2");
        let partial = staging(b"v3");
        std::fs::write(&displaced, b"old version").unwrap();
        std::fs::write(&partial, b"old vers").unwrap();
        #[cfg(unix)]
        let linked = {
            let target = dir.path().join("elsewhere.jpg");
            std::fs::write(&target, b"old version").unwrap();
            let linked = staging(b"v4");
            std::os::unix::fs::symlink(&target, &linked).unwrap();
            linked
        };
        let recorded: [u8; 32] = Sha256::digest(b"old version").into();

        assert_eq!(
            remove_displaced_copies_blocking(copy.parent().unwrap(), &copy, ".kei-part", recorded)
                .unwrap(),
            1
        );
        assert!(!displaced.exists());
        assert_eq!(std::fs::read(&partial).unwrap(), b"old vers");
        assert_eq!(std::fs::read(&copy).unwrap(), b"new version");
        #[cfg(unix)]
        assert!(std::fs::symlink_metadata(&linked).is_ok());
        assert_eq!(
            remove_displaced_copies_blocking(copy.parent().unwrap(), &copy, ".kei-part", recorded)
                .unwrap(),
            0
        );
    }

    /// A copy at the top of a download folder that is itself a link: the
    /// copy's own folder is the link, and its displaced copy still goes.
    #[cfg(unix)]
    #[test]
    fn contract_temp_file_delete_requires_durable_ownership_works_in_a_linked_download_folder() {
        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let photos = base.path().join("photos");
        std::os::unix::fs::symlink(&real, &photos).unwrap();
        let copy = photos.join("IMG_0001.JPG");
        std::fs::write(&copy, b"new version").unwrap();
        let displaced =
            crate::download::file::staging::staging_path(&copy, b"v2", ".kei-part").unwrap();
        std::fs::write(&displaced, b"old version").unwrap();

        let recorded: [u8; 32] = Sha256::digest(b"old version").into();
        assert_eq!(
            remove_displaced_copies_blocking(copy.parent().unwrap(), &copy, ".kei-part", recorded)
                .unwrap(),
            1
        );
        assert!(!displaced.exists());
        assert_eq!(std::fs::read(&copy).unwrap(), b"new version");
    }
}
