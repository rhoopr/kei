//! No-overwrite media publication and identical-byte collision handling.

use std::path::{Path, PathBuf};

use anyhow::Context;
use tokio::fs;

use super::fingerprint::fingerprint_regular_file;
use super::platform::{PublishResult, publish_part_no_replace};
use super::replacement::FinalPublication;

#[derive(Debug, thiserror::Error)]
#[error(
    "Refusing to deduplicate {part_path} with {final_path} because their verified bytes differ"
)]
pub(in crate::download) struct FinalPathCollision {
    part_path: PathBuf,
    final_path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "only installed output can acquire measured metadata field ownership"]
pub(in crate::download) enum PublicationOutcome {
    Installed,
    IdenticalExisting,
}

/// Rename a `.part` file to its final destination, handling the case where
/// a concurrent download already placed identical bytes at the final path.
#[cfg(test)]
pub(in crate::download) async fn rename_part_to_final(
    part_path: &Path,
    final_path: &Path,
) -> anyhow::Result<()> {
    publish_part_to_final(part_path, final_path, FinalPublication::NoReplace)
        .await
        .map(|_| ())
}

/// Publish a verified `.part` file according to the task's explicit policy.
pub(in crate::download) async fn publish_part_to_final(
    part_path: &Path,
    final_path: &Path,
    publication: FinalPublication,
) -> anyhow::Result<PublicationOutcome> {
    if let FinalPublication::ReplaceLocal {
        fingerprint,
        modified,
    } = publication
    {
        return super::replacement::replace_local_file_if_unchanged(
            part_path,
            final_path,
            fingerprint,
            modified,
        )
        .await
        .map(|()| PublicationOutcome::Installed);
    }

    match publish_part_no_replace(part_path, final_path).await {
        Ok(PublishResult::Published) => {
            // ext4 default `data=ordered` does not guarantee directory
            // entry durability after `rename` returns Ok: a power loss
            // between rename and the kernel committing the dir block
            // can leave `final_path` absent on reboot. Best-effort
            // fsync the parent so the worst case is one redundant
            // re-download next sync, not silent loss.
            crate::fs_util::fsync_parent_dir_async_best_effort(final_path).await;
            Ok(PublicationOutcome::Installed)
        }
        Ok(PublishResult::DestinationExists) => {
            // CONTRACT: FILE_PUBLISH_NO_OVERWRITE
            let part_fingerprint = fingerprint_regular_file(part_path)
                .await
                .with_context(|| format!("Could not verify {}", part_path.display()))?;
            let final_fingerprint = fingerprint_regular_file(final_path)
                .await
                .with_context(|| format!("Could not verify {}", final_path.display()))?;
            if part_fingerprint != final_fingerprint {
                return Err(FinalPathCollision {
                    part_path: part_path.to_path_buf(),
                    final_path: final_path.to_path_buf(),
                }
                .into());
            }

            tracing::debug!(target: "kei::download::file",
                path = %final_path.display(),
                "Destination has identical bytes, removing redundant .part file"
            );
            fs::remove_file(part_path).await.with_context(|| {
                format!(
                    "Could not remove redundant completed download {}",
                    part_path.display()
                )
            })?;
            Ok(PublicationOutcome::IdenticalExisting)
        }
        Err(e) => Err(e).with_context(|| {
            format!(
                "Could not move completed download from {} to {}",
                part_path.display(),
                final_path.display()
            )
        }),
    }
}

/// What to do about a download folder kei cannot publish into.
const UNPUBLISHABLE_ADVICE: &str = if cfg!(target_os = "macos") {
    "Format the drive as APFS or Mac OS Extended, or choose a download folder on another disk."
} else if cfg!(windows) {
    "Format the drive as NTFS, or choose a download folder on another disk."
} else {
    "Use a drive formatted with ext4, xfs or btrfs, or choose a download folder on another disk."
};

/// Why kei cannot save copies in `directory` without risking replacing a
/// file already there, if it cannot. Publishes an empty test file through
/// the same no-replace route downloads use, in the folder or, when the
/// folder does not exist yet, in its nearest existing parent, then removes
/// it. Neither the folder nor anything in it is created. A folder kei cannot
/// create files in at all is left to the writability check: `None`.
pub(crate) async fn unpublishable_folder(directory: &Path) -> Option<String> {
    // CONTRACT: DOWNLOAD_FOLDER_MUST_PUBLISH_WITHOUT_REPLACING
    let parent = directory
        .ancestors()
        .find(|path| !path.as_os_str().is_empty() && path.is_dir())
        .unwrap_or_else(|| Path::new("."));
    let parent = fs::canonicalize(parent).await.ok()?;
    let name = format!(".kei-publish-probe-{}", std::process::id());
    let part = parent.join(format!("{name}{}", crate::download::PARTIAL_SUFFIX));
    let target = parent.join(name);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .await
        .ok()?;
    match probe_publish(&part, &target).await {
        Ok(PublishResult::Published) => {
            remove_probe(&target).await;
            None
        }
        Ok(PublishResult::DestinationExists) => {
            remove_probe(&part).await;
            None
        }
        Err(error) => {
            remove_probe(&part).await;
            let on = crate::fs_util::filesystem_type(&parent).map_or_else(
                || "a filesystem".to_owned(),
                |fstype| format!("a filesystem of type {fstype}"),
            );
            Some(format!(
                "The download folder {} is on {on}, where kei cannot save a file without \
                 risking replacing one already there: publishing a test file failed \
                 ({error}). {UNPUBLISHABLE_ADVICE}",
                directory.display()
            ))
        }
    }
}

async fn probe_publish(part: &Path, target: &Path) -> std::io::Result<PublishResult> {
    #[cfg(test)]
    if refused_for_tests(part) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Operation not supported",
        ));
    }
    publish_part_no_replace(part, target).await
}

async fn remove_probe(path: &Path) {
    if let Err(error) = fs::remove_file(path).await {
        tracing::debug!(path = %path.display(), %error, "Could not remove the publication test file");
    }
}

#[cfg(test)]
static REFUSED_FOR_TESTS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Make the publication probe below `directory` fail, as on a filesystem
/// with neither hard links nor a no-replace rename, until the guard drops.
#[cfg(test)]
pub(crate) fn refuse_publication_for_tests(directory: &Path) -> RefusedPublication {
    let directory = std::fs::canonicalize(directory).unwrap();
    REFUSED_FOR_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(directory.clone());
    RefusedPublication(directory)
}

#[cfg(test)]
pub(crate) struct RefusedPublication(PathBuf);

#[cfg(test)]
impl Drop for RefusedPublication {
    fn drop(&mut self) {
        REFUSED_FOR_TESTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|directory| directory != &self.0);
    }
}

#[cfg(test)]
fn refused_for_tests(path: &Path) -> bool {
    REFUSED_FOR_TESTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|directory| path.starts_with(directory))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::super::rename_part_to_final;
    use super::{FinalPathCollision, FinalPublication, PublicationOutcome, publish_part_to_final};

    #[tokio::test]
    async fn rename_part_to_final_happy_path() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("photo.part");
        let final_path = dir.path().join("photo.jpg");
        tokio::fs::write(&part, b"image data").await.unwrap();

        assert_eq!(
            publish_part_to_final(&part, &final_path, FinalPublication::NoReplace)
                .await
                .unwrap(),
            PublicationOutcome::Installed
        );

        assert!(!part.exists());
        assert!(final_path.exists());
        assert_eq!(tokio::fs::read(&final_path).await.unwrap(), b"image data");
    }

    #[tokio::test]
    async fn contract_file_publish_no_overwrite_destination_already_exists() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("photo.part");
        let final_path = dir.path().join("photo.jpg");
        tokio::fs::write(&final_path, b"existing").await.unwrap();
        tokio::fs::write(&part, b"existing").await.unwrap();

        // Should succeed without replacing the existing final file. On Linux,
        // plain rename(old, new) would overwrite `photo.jpg`; the publish path
        // must use no-overwrite semantics before cleaning the redundant .part.
        assert_eq!(
            publish_part_to_final(&part, &final_path, FinalPublication::NoReplace)
                .await
                .unwrap(),
            PublicationOutcome::IdenticalExisting
        );

        assert!(!part.exists(), ".part should not remain");
        assert!(final_path.exists(), "final file should exist");
        assert_eq!(
            tokio::fs::read(&final_path).await.unwrap(),
            b"existing",
            "existing final file must not be replaced by duplicate .part bytes"
        );
    }

    #[tokio::test]
    async fn contract_file_publish_different_destination_returns_typed_collision() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("photo.part");
        let final_path = dir.path().join("photo.jpg");
        tokio::fs::write(&final_path, b"winner").await.unwrap();
        tokio::fs::write(&part, b"loser").await.unwrap();

        let error = rename_part_to_final(&part, &final_path)
            .await
            .expect_err("different bytes must collide");

        assert!(error.downcast_ref::<FinalPathCollision>().is_some());
        assert_eq!(tokio::fs::read(&final_path).await.unwrap(), b"winner");
        assert_eq!(tokio::fs::read(&part).await.unwrap(), b"loser");
    }

    #[tokio::test]
    async fn the_publication_probe_leaves_nothing_behind() {
        let dir = TempDir::new().unwrap();
        assert_eq!(super::unpublishable_folder(dir.path()).await, None);
        let missing = dir.path().join("photos/2024");
        assert_eq!(super::unpublishable_folder(&missing).await, None);
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());

        let refused = super::refuse_publication_for_tests(dir.path());
        let problem = super::unpublishable_folder(&missing).await.unwrap();
        assert!(
            problem.starts_with(&format!(
                "The download folder {} is on a filesystem",
                missing.display()
            )),
            "{problem}"
        );
        assert!(
            problem.contains("cannot save a file without risking replacing one already there"),
            "{problem}"
        );
        assert!(
            problem.contains("or choose a download folder on another disk"),
            "{problem}"
        );
        assert!(
            std::fs::read_dir(dir.path()).unwrap().next().is_none(),
            "the probe is removed and no folder is created"
        );
        drop(refused);
        assert_eq!(super::unpublishable_folder(&missing).await, None);
    }

    #[tokio::test]
    async fn rename_part_to_final_nonexistent_part_returns_error() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("missing.part");
        let final_path = dir.path().join("photo.jpg");

        let result = rename_part_to_final(&part, &final_path).await;
        assert!(result.is_err(), "should fail when .part doesn't exist");
    }
}
