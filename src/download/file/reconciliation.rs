//! Confined local copies and retained verification through state finalization.

use std::path::Path;

use anyhow::Context;

use super::fingerprint::{ExistingFileFingerprint, fingerprint_open_file_snapshot_blocking};
use crate::fs_util::{ConfinedParents, ConfinedPath, FileIdentity, file_identity};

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
    path: &Path,
    expected: ExistingFileFingerprint,
    expected_identity: Option<FileIdentity>,
) -> anyhow::Result<RecordedTemp> {
    let parent = path
        .parent()
        .context("A temporary file has no parent folder")?;
    let confined = match ConfinedPath::open(parent, path, ConfinedParents::Existing) {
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
            return Ok(RecordedTemp::Kept("it is not a regular file"));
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
    if actual != expected {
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
        .with_context(|| format!("Could not sync the folder of {}", path.display()))?;
    Ok(RecordedTemp::Removed)
}

#[cfg(test)]
mod tests {
    use super::{RecordedTemp, remove_recorded_temp_blocking};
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
            remove_recorded_temp_blocking(&temp, fingerprint(b"prepared"), Some(recorded)).unwrap(),
            RecordedTemp::Kept("its bytes changed")
        );
        assert_eq!(std::fs::read(&temp).unwrap(), b"prepared and edited");

        // Another file with the recorded bytes is kept.
        let other = dir.path().join("other");
        std::fs::write(&other, b"prepared").unwrap();
        std::fs::rename(&other, &temp).unwrap();
        assert_ne!(identity(&temp), recorded);
        assert_eq!(
            remove_recorded_temp_blocking(&temp, fingerprint(b"prepared"), Some(recorded)).unwrap(),
            RecordedTemp::Kept("it is a different file")
        );
        assert_eq!(std::fs::read(&temp).unwrap(), b"prepared");

        // The recorded file with its bytes is removed, once.
        let recorded = identity(&temp);
        assert_eq!(
            remove_recorded_temp_blocking(&temp, fingerprint(b"prepared"), Some(recorded)).unwrap(),
            RecordedTemp::Removed
        );
        assert!(!temp.exists());
        assert_eq!(
            remove_recorded_temp_blocking(&temp, fingerprint(b"prepared"), Some(recorded)).unwrap(),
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
            remove_recorded_temp_blocking(&temp, fingerprint(b"prepared"), Some(recorded)).unwrap(),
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
            remove_recorded_temp_blocking(&temp, fingerprint(b"prepared"), Some(identity(&target)))
                .unwrap(),
            RecordedTemp::Kept("it is not a regular file")
        );
        assert!(std::fs::symlink_metadata(&temp).is_ok());
        assert_eq!(std::fs::read(&target).unwrap(), b"prepared");
    }
}
