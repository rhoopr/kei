//! No-overwrite media publication and identical-byte collision handling.

use std::path::{Path, PathBuf};

use anyhow::Context;
use tokio::fs;

use super::fingerprint::fingerprint_entry_blocking;
use super::platform::{
    PublishResult, publish_entry_no_replace, publish_part_no_replace, sync_folder_best_effort,
};
use super::replacement::{Entries, FinalPublication};

#[derive(Debug, thiserror::Error)]
#[error(
    "Did not save the download as {final_path}: a different file is already there, and kei leaves it alone"
)]
pub(in crate::download) struct FinalPathCollision {
    final_path: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "only installed output can acquire measured metadata field ownership"]
pub(in crate::download) enum PublicationOutcome {
    Installed,
    IdenticalExisting,
}

/// Publish a verified `.part` file according to the task's explicit policy.
/// Every rename, comparison and removal goes through the entries' open
/// folders, not a path looked up again after the download was checked.
pub(in crate::download) async fn publish_part_to_final(
    entries: &Entries,
    publication: FinalPublication,
) -> anyhow::Result<PublicationOutcome> {
    let entries = entries.try_clone()?;
    if let FinalPublication::ReplaceLocal {
        fingerprint,
        replacement,
    } = publication
    {
        return super::replacement::replace_file_if_unchanged(entries, fingerprint, replacement)
            .await
            .map(|()| PublicationOutcome::Installed);
    }
    crate::fs_util::run_blocking(move || publish_no_replace_blocking(&entries)).await?
}

fn publish_no_replace_blocking(entries: &Entries) -> anyhow::Result<PublicationOutcome> {
    let (part, final_entry) = (&entries.part, &entries.target);
    match publish_entry_no_replace(part, final_entry) {
        Ok(PublishResult::Published) => {
            // ext4 default `data=ordered` does not guarantee directory
            // entry durability after `rename` returns Ok: a power loss
            // between rename and the kernel committing the dir block
            // can leave the final path absent on reboot. Best-effort
            // fsync the folder so the worst case is one redundant
            // re-download next sync, not silent loss.
            sync_folder_best_effort(final_entry);
            Ok(PublicationOutcome::Installed)
        }
        Ok(PublishResult::DestinationExists) => {
            // CONTRACT: FILE_PUBLISH_NO_OVERWRITE
            let (part_fingerprint, part_identity) = fingerprint_entry_blocking(part)
                .context("Could not check the new download before saving it")?;
            let (final_fingerprint, _) = fingerprint_entry_blocking(final_entry)
                .context("Could not compare the download with the file already at its name")?;
            if part_fingerprint != final_fingerprint {
                return Err(FinalPathCollision {
                    final_path: final_entry.path().to_path_buf(),
                }
                .into());
            }

            tracing::debug!(target: "kei::download::file",
                path = %final_entry.path().display(),
                "Destination has identical bytes, removing redundant .part file"
            );
            // Only the file just compared is removed.
            match part_identity {
                Some(identity) => part.remove_regular(identity),
                None => part.remove_entry(),
            }
            .with_context(|| {
                format!(
                    "The same file is already saved, but kei could not remove the temporary copy {}",
                    part.path().display()
                )
            })?;
            Ok(PublicationOutcome::IdenticalExisting)
        }
        Err(e) => Err(e).with_context(|| {
            format!(
                "Could not move completed download from {} to {}",
                part.path().display(),
                final_entry.path().display()
            )
        }),
    }
}

/// Publish `part` to `final_path` the way [`publish_part_to_final`] does.
#[cfg(test)]
pub(in crate::download) async fn publish_path_to_final(
    part: &Path,
    final_path: &Path,
    publication: FinalPublication,
) -> anyhow::Result<PublicationOutcome> {
    publish_part_to_final(&Entries::open(part, final_path)?, publication).await
}

/// What to do about a download folder kei cannot publish into.
const UNPUBLISHABLE_ADVICE: &str = if cfg!(target_os = "macos") {
    "Format the drive as APFS or Mac OS Extended, or choose a download folder on another disk."
} else if cfg!(windows) {
    "Format the drive as NTFS, or choose a download folder on another disk."
} else {
    "Use a drive formatted with ext4, xfs or btrfs, or choose a download folder on another disk."
};

/// Test files are `<PREFIX><pid>-<nanos>-<n>.kei-tmp`, published from
/// `<PREFIX><pid>-<nanos>-<n>.source.kei-tmp`, so tools that skip
/// `*.kei-tmp` skip both.
const PROBE_PREFIX: &str = ".kei-publish-probe-";
const PROBE_SOURCE: &str = ".source";

/// What a publication test in a download folder found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderPublication {
    /// A test file was published without replacing anything.
    Publishable,
    /// The filesystem refused every no-replace route as unsupported. The
    /// message names the filesystem type and what to do.
    Unsupported(String),
    /// The test could not be run or gave no answer, as for a folder kei
    /// cannot write to or a transient error. The writability check and
    /// each copy report such errors; the next cycle tests again.
    Untested,
}

/// The device each folder last passed the test on, in this process.
static PASSED: std::sync::Mutex<Vec<(PathBuf, Option<u64>)>> = std::sync::Mutex::new(Vec::new());

/// Test whether kei can save copies in `directory` without risking
/// replacing a file already there, when it is due: the first time in this
/// process, after a test that did not pass, and when the folder's
/// filesystem (`fs_util::device_id`, as recorded in `download_device`)
/// changed since it passed. `None` when it is not due.
pub(crate) async fn folder_publication(directory: &Path) -> Option<FolderPublication> {
    // CONTRACT: DOWNLOAD_FOLDER_MUST_PUBLISH_WITHOUT_REPLACING
    let device = crate::fs_util::device_id(directory);
    if PASSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|(path, at)| path == directory && *at == device)
    {
        return None;
    }
    let found = probe_publication(directory).await;
    let mut list = PASSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    list.retain(|(path, _)| path != directory);
    if found == FolderPublication::Publishable {
        list.push((directory.to_path_buf(), device));
    }
    Some(found)
}

/// Publish an empty test file through the same no-replace route downloads
/// use, in `directory` or, when it does not exist yet, in its nearest
/// existing parent, then remove it. Neither the folder nor anything that
/// stays is created. Test files left by an earlier crash are removed first.
async fn probe_publication(directory: &Path) -> FolderPublication {
    let parent = directory
        .ancestors()
        .find(|path| !path.as_os_str().is_empty() && path.is_dir())
        .unwrap_or_else(|| Path::new("."));
    let parent = match fs::canonicalize(parent).await {
        Ok(parent) => parent,
        Err(error) => return untested(directory, &error),
    };
    remove_stale_probes(&parent).await;
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos()),
        COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let suffix = crate::download::PARTIAL_SUFFIX;
    let part = parent.join(format!("{PROBE_PREFIX}{id}{PROBE_SOURCE}{suffix}"));
    let target = parent.join(format!("{PROBE_PREFIX}{id}{suffix}"));
    if let Err(error) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .await
    {
        return untested(directory, &error);
    }
    match probe_publish(&part, &target).await {
        Ok(PublishResult::Published) => {
            remove_probe(&target).await;
            FolderPublication::Publishable
        }
        Ok(PublishResult::DestinationExists) => {
            remove_probe(&part).await;
            untested(directory, &"a file already had the test file's name")
        }
        Err(error) if operation_unsupported(&error) => {
            remove_probe(&part).await;
            let on = crate::fs_util::filesystem_type(&parent).map_or_else(
                || "a filesystem".to_owned(),
                |fstype| format!("a filesystem of type {fstype}"),
            );
            FolderPublication::Unsupported(format!(
                "The download folder {} is on {on}, where kei cannot save a file without \
                 risking replacing one already there: publishing a test file failed \
                 ({error}). {UNPUBLISHABLE_ADVICE}",
                directory.display()
            ))
        }
        Err(error) => {
            remove_probe(&part).await;
            untested(directory, &error)
        }
    }
}

fn untested(directory: &Path, error: &dyn std::fmt::Display) -> FolderPublication {
    tracing::warn!(
        "Could not check that kei can save files safely in the download folder {} ({error}); the sync continues",
        directory.display()
    );
    FolderPublication::Untested
}

/// The filesystem does not support the operation, as exFAT and FAT on
/// macOS refuse both `RENAME_EXCL` and hard links.
fn operation_unsupported(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::Unsupported {
        return true;
    }
    let Some(code) = error.raw_os_error() else {
        return false;
    };
    #[cfg(unix)]
    let unsupported = [libc::ENOTSUP, libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS];
    // ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER
    // and ERROR_CALL_NOT_IMPLEMENTED.
    #[cfg(windows)]
    let unsupported = [1, 50, 87, 120];
    #[cfg(not(any(unix, windows)))]
    let unsupported: [i32; 0] = [];
    unsupported.contains(&code)
}

/// Remove empty test files an earlier run left behind, by exact name.
async fn remove_stale_probes(parent: &Path) {
    let Ok(mut entries) = fs::read_dir(parent).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        if !name.to_str().is_some_and(is_probe_name) {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_file() && meta.len() == 0)
        {
            remove_probe(&path).await;
        }
    }
}

fn is_probe_name(name: &str) -> bool {
    use crate::fs_util::is_unique_temp_name;
    let suffix = crate::download::PARTIAL_SUFFIX;
    is_unique_temp_name(name, PROBE_PREFIX, suffix)
        || is_unique_temp_name(name, PROBE_PREFIX, &format!("{PROBE_SOURCE}{suffix}"))
}

async fn probe_publish(part: &Path, target: &Path) -> std::io::Result<PublishResult> {
    #[cfg(test)]
    if let Some(fault) = probe_fault_for_tests(part) {
        return fault.map(|()| PublishResult::DestinationExists);
    }
    publish_part_no_replace(part, target).await
}

async fn remove_probe(path: &Path) {
    if let Err(error) = fs::remove_file(path).await {
        tracing::debug!(path = %path.display(), %error, "Could not remove the publication test file");
    }
}

/// `Err(kind)` fails the probe's publish with that error, and `Ok(())`
/// reports that the destination exists.
#[cfg(test)]
type ProbeFault = Result<(), std::io::ErrorKind>;

#[cfg(test)]
static PROBE_FAULTS: std::sync::Mutex<Vec<(PathBuf, ProbeFault)>> =
    std::sync::Mutex::new(Vec::new());

/// Make the publication probe below `directory` fail, as on a filesystem
/// with neither hard links nor a no-replace rename, until the guard drops.
#[cfg(test)]
pub(crate) fn refuse_publication_for_tests(directory: &Path) -> RefusedPublication {
    fault_probe_for_tests(directory, Err(std::io::ErrorKind::Unsupported))
}

#[cfg(test)]
fn fault_probe_for_tests(directory: &Path, fault: ProbeFault) -> RefusedPublication {
    let directory = std::fs::canonicalize(directory).unwrap();
    PROBE_FAULTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((directory.clone(), fault));
    RefusedPublication(directory)
}

#[cfg(test)]
pub(crate) struct RefusedPublication(PathBuf);

#[cfg(test)]
impl Drop for RefusedPublication {
    fn drop(&mut self) {
        PROBE_FAULTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(directory, _)| directory != &self.0);
    }
}

#[cfg(test)]
fn probe_fault_for_tests(path: &Path) -> Option<std::io::Result<()>> {
    PROBE_FAULTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(directory, _)| path.starts_with(directory))
        .map(|(_, fault)| fault.map_err(|kind| std::io::Error::new(kind, "injected")))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::{
        FinalPathCollision, FinalPublication, FolderPublication, PublicationOutcome,
        publish_path_to_final as publish_part_to_final,
    };

    #[tokio::test]
    async fn publish_no_replace_happy_path() {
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

        let error = publish_part_to_final(&part, &final_path, FinalPublication::NoReplace)
            .await
            .expect_err("different bytes must collide");

        assert!(error.downcast_ref::<FinalPathCollision>().is_some());
        assert_eq!(tokio::fs::read(&final_path).await.unwrap(), b"winner");
        assert_eq!(tokio::fs::read(&part).await.unwrap(), b"loser");
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn the_publication_probe_leaves_nothing_behind() {
        let dir = TempDir::new().unwrap();
        assert_eq!(
            super::probe_publication(dir.path()).await,
            FolderPublication::Publishable
        );
        let missing = dir.path().join("photos/2024");
        assert_eq!(
            super::probe_publication(&missing).await,
            FolderPublication::Publishable
        );
        assert!(names(dir.path()).is_empty(), "no folder or test file stays");
    }

    #[tokio::test]
    async fn only_an_unsupported_publish_gets_the_filesystem_advice() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("photos");
        let refused = super::refuse_publication_for_tests(dir.path());
        let FolderPublication::Unsupported(problem) = super::probe_publication(&missing).await
        else {
            panic!("an unsupported publish stops the sync");
        };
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
        drop(refused);
        // A transient error, or a file already at the test name, is no
        // reason to reformat a drive: the test gives no answer.
        for fault in [Err(std::io::ErrorKind::PermissionDenied), Ok(())] {
            let _fault = super::fault_probe_for_tests(dir.path(), fault);
            assert_eq!(
                super::probe_publication(&missing).await,
                FolderPublication::Untested
            );
        }
        assert!(names(dir.path()).is_empty(), "{:?}", names(dir.path()));
    }

    #[tokio::test]
    async fn test_files_left_by_a_crash_are_removed_only_when_empty_and_named_exactly() {
        let dir = TempDir::new().unwrap();
        for (name, bytes) in [
            (".kei-publish-probe-1-22-3.kei-tmp", &b""[..]),
            (".kei-publish-probe-1-22-3.source.kei-tmp", b""),
            (".kei-publish-probe-4-55-6.kei-tmp", b"not empty"),
            (".kei-publish-probe-1.kei-tmp", b""),
            (".kei-publish-probe-a-b-c.kei-tmp", b""),
            ("IMG_0001.JPG.kei-tmp", b""),
        ] {
            std::fs::write(dir.path().join(name), bytes).unwrap();
        }
        assert_eq!(
            super::probe_publication(dir.path()).await,
            FolderPublication::Publishable
        );
        assert_eq!(
            names(dir.path()),
            [
                ".kei-publish-probe-1.kei-tmp",
                ".kei-publish-probe-4-55-6.kei-tmp",
                ".kei-publish-probe-a-b-c.kei-tmp",
                "IMG_0001.JPG.kei-tmp",
            ]
        );
    }

    #[tokio::test]
    async fn the_test_runs_again_after_a_failure_and_on_another_filesystem() {
        let dir = TempDir::new().unwrap();
        let photos = dir.path().join("photos");
        std::fs::create_dir(&photos).unwrap();
        // A test without an answer is no pass: it runs again.
        let fault =
            super::fault_probe_for_tests(&photos, Err(std::io::ErrorKind::PermissionDenied));
        for _ in 0..2 {
            assert_eq!(
                super::folder_publication(&photos).await,
                Some(FolderPublication::Untested)
            );
        }
        drop(fault);
        assert_eq!(
            super::folder_publication(&photos).await,
            Some(FolderPublication::Publishable)
        );
        assert_eq!(super::folder_publication(&photos).await, None, "not due");
        let refused = super::refuse_publication_for_tests(&photos);
        assert_eq!(super::folder_publication(&photos).await, None, "not due");
        #[cfg(unix)]
        {
            let device = crate::fs_util::device_id(&photos).unwrap();
            crate::fs_util::set_test_device(&photos, Some(device + 1));
            for _ in 0..2 {
                assert!(matches!(
                    super::folder_publication(&photos).await,
                    Some(FolderPublication::Unsupported(_))
                ));
            }
            drop(refused);
            assert_eq!(
                super::folder_publication(&photos).await,
                Some(FolderPublication::Publishable)
            );
            assert_eq!(super::folder_publication(&photos).await, None);
            crate::fs_util::set_test_device(&photos, None);
            assert_eq!(
                super::folder_publication(&photos).await,
                Some(FolderPublication::Publishable),
                "back on the first filesystem"
            );
        }
        #[cfg(not(unix))]
        drop(refused);
    }

    #[tokio::test]
    async fn publish_nonexistent_part_returns_error() {
        let dir = TempDir::new().unwrap();
        let part = dir.path().join("missing.part");
        let final_path = dir.path().join("photo.jpg");

        let result = publish_part_to_final(&part, &final_path, FinalPublication::NoReplace).await;
        assert!(result.is_err(), "should fail when .part doesn't exist");
    }
}
