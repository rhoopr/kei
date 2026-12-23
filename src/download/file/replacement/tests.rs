use tempfile::TempDir;

use super::super::fingerprint::{fingerprint_file, fingerprint_regular_file_blocking};
use super::super::publication::publish_path_to_final;
#[cfg(windows)]
use super::finish_windows_repair_exchange_blocking;
#[cfg(windows)]
use super::repair_backup_path;
use super::{
    FinalPublication, classify_conditional_publish_error,
    publish_file_if_unchanged_at_mtime_blocking, restore_repair_target_if_unchanged_with,
};

fn local_copy_with_mtime(
    dir: &TempDir,
) -> (
    std::path::PathBuf,
    std::path::PathBuf,
    std::time::SystemTime,
) {
    let target = dir.path().join("copy.jpg");
    let part = dir.path().join("copy.part");
    std::fs::write(&target, b"local bytes").unwrap();
    std::fs::write(&part, b"cloud bytes").unwrap();
    let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    set_mtime(&target, modified);
    (target, part, modified)
}

fn set_mtime(path: &std::path::Path, time: std::time::SystemTime) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

#[tokio::test]
async fn local_policy_publication_rejects_byte_races() {
    let dir = TempDir::new().unwrap();
    let (target, part, modified) = local_copy_with_mtime(&dir);
    let fingerprint = fingerprint_file(&target).await.unwrap();
    std::fs::write(&target, b"other bytes").unwrap();
    set_mtime(&target, modified);
    let error = publish_path_to_final(
        &part,
        &target,
        FinalPublication::ReplaceLocal {
            fingerprint,
            replacement: fingerprint_regular_file_blocking(&part).unwrap(),
        },
    )
    .await
    .unwrap_err();
    assert!(classify_conditional_publish_error(&error).target_changed);
    assert_eq!(std::fs::read(&target).unwrap(), b"other bytes");
    assert_eq!(
        std::fs::metadata(&target).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(std::fs::read(&part).unwrap(), b"cloud bytes");
}

#[test]
fn mtime_bound_publication_rejects_mtime_races() {
    let dir = TempDir::new().unwrap();
    let (target, part, modified) = local_copy_with_mtime(&dir);
    let fingerprint = fingerprint_regular_file_blocking(&target).unwrap();
    let replacement = fingerprint_regular_file_blocking(&part).unwrap();
    let touched = modified + std::time::Duration::from_secs(60);
    set_mtime(&target, touched);
    let error = publish_file_if_unchanged_at_mtime_blocking(
        &part,
        &target,
        fingerprint,
        replacement,
        modified,
    )
    .unwrap_err();
    assert!(classify_conditional_publish_error(&error).target_changed);
    assert_eq!(std::fs::read(&target).unwrap(), b"local bytes");
    assert_eq!(
        std::fs::metadata(&target).unwrap().modified().unwrap(),
        touched
    );
    assert_eq!(std::fs::read(&part).unwrap(), b"cloud bytes");
}

#[test]
fn restore_rejects_second_edit_displaced_to_part_path() {
    let dir = TempDir::new().unwrap();
    let part = dir.path().join("photo.part");
    let final_path = dir.path().join("photo.jpg");
    let swap_path = dir.path().join("swap.tmp");
    std::fs::write(&part, b"original target").unwrap();
    std::fs::write(&final_path, b"prepared replacement").unwrap();
    let replacement = fingerprint_regular_file_blocking(&final_path).unwrap();

    let error = restore_repair_target_if_unchanged_with(
        &part,
        &final_path,
        &part,
        replacement,
        |part, final_path, _displaced| {
            std::fs::write(final_path, b"second concurrent edit")?;
            std::fs::rename(final_path, &swap_path)?;
            std::fs::rename(part, final_path)?;
            std::fs::rename(&swap_path, part)
        },
    )
    .unwrap_err();

    let disposition = classify_conditional_publish_error(&error);
    assert!(disposition.target_changed);
    assert!(disposition.retained_paths.contains(&part));
    assert_eq!(std::fs::read(&final_path).unwrap(), b"original target");
    assert_eq!(std::fs::read(&part).unwrap(), b"second concurrent edit");
}

#[cfg(windows)]
#[tokio::test]
async fn windows_partial_replace_failure_restores_original_path() {
    use windows_sys::Win32::Foundation::ERROR_UNABLE_TO_MOVE_REPLACEMENT_2;

    let dir = TempDir::new().unwrap();
    let long_parent = dir
        .path()
        .join("nested".repeat(20))
        .join("nested".repeat(20));
    tokio::fs::create_dir_all(&long_parent).await.unwrap();
    for parent in [dir.path(), long_parent.as_path()] {
        let part = parent.join("photo.part");
        let final_path = parent.join("photo.jpg");
        let backup_path = repair_backup_path(&part).unwrap();
        tokio::fs::write(&final_path, b"bad").await.unwrap();
        tokio::fs::write(&part, b"verified replacement")
            .await
            .unwrap();
        let expected = fingerprint_file(&final_path).await.unwrap();

        tokio::fs::rename(&final_path, &backup_path).await.unwrap();
        let error_code = i32::try_from(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2).unwrap();
        let error = finish_windows_repair_exchange_blocking(
            &final_path,
            &backup_path,
            expected,
            Err(std::io::Error::from_raw_os_error(error_code)),
        )
        .unwrap_err();

        let error_chain = format!("{error:#}");
        assert!(
            error_chain.contains("kei put the original back"),
            "{error_chain}"
        );
        assert_eq!(tokio::fs::read(&final_path).await.unwrap(), b"bad");
        assert_eq!(
            tokio::fs::read(&part).await.unwrap(),
            b"verified replacement"
        );
        assert!(
            !backup_path.exists(),
            "restored backup path must be removed"
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_long_path_replacement_retains_backup_and_guarded_restore() {
    use super::{exchange_repair_files_blocking, restore_repair_target_if_unchanged_blocking};
    use std::os::windows::ffi::OsStrExt;

    let dir = TempDir::new().unwrap();
    let parent = dir
        .path()
        .join("nested".repeat(20))
        .join("nested".repeat(20));
    std::fs::create_dir_all(&parent).unwrap();
    let part = parent.join("photo.part");
    let final_path = parent.join("photo.jpg");
    assert!(part.as_os_str().encode_wide().count() > 260);
    assert!(final_path.as_os_str().encode_wide().count() > 260);
    std::fs::write(&final_path, b"owned previous bytes").unwrap();
    std::fs::write(&part, b"verified replacement").unwrap();
    let original = fingerprint_regular_file_blocking(&final_path).unwrap();
    let replacement = fingerprint_regular_file_blocking(&part).unwrap();
    let entries = super::Entries::open(&part, &final_path).unwrap();
    let backup = exchange_repair_files_blocking(&entries, original).unwrap();
    assert_eq!(std::fs::read(&backup).unwrap(), b"owned previous bytes");
    assert_eq!(std::fs::read(&final_path).unwrap(), b"verified replacement");
    assert!(!part.exists());
    // A late writer must survive while the previous bytes remain in the backup.
    std::fs::write(&final_path, b"late foreign writer").unwrap();
    assert!(!restore_repair_target_if_unchanged_blocking(&entries, &backup, replacement).unwrap());
    assert_eq!(std::fs::read(&final_path).unwrap(), b"late foreign writer");
    assert_eq!(std::fs::read(&backup).unwrap(), b"owned previous bytes");
    assert!(!part.exists());
    // Restoring the exact installed bytes permits the owner's guarded rollback.
    std::fs::write(&final_path, b"verified replacement").unwrap();
    assert!(restore_repair_target_if_unchanged_blocking(&entries, &backup, replacement).unwrap());
    assert_eq!(std::fs::read(&final_path).unwrap(), b"owned previous bytes");
    assert_eq!(std::fs::read(&part).unwrap(), b"verified replacement");
    assert!(!backup.exists());
}

/// A backup an earlier run left is kept, and the next free name is used,
/// so a leftover no longer blocks every later replacement of the file.
#[cfg(windows)]
#[test]
fn a_leftover_repair_backup_is_kept_and_the_next_name_is_used() {
    let dir = TempDir::new().unwrap();
    let part = dir.path().join("photo.part");
    let mut first = part.clone().into_os_string();
    first.push(".repair-backup");
    let first = std::path::PathBuf::from(first);
    assert_eq!(repair_backup_path(&part).unwrap(), first);

    std::fs::write(&first, b"left by an earlier run").unwrap();
    let mut second = first.clone().into_os_string();
    second.push("-1");
    assert_eq!(
        repair_backup_path(&part).unwrap(),
        std::path::PathBuf::from(second)
    );
    assert_eq!(std::fs::read(&first).unwrap(), b"left by an earlier run");
}

/// A download's replacement never leaves the copy it displaces at the
/// download's staging name, where a later download of the same version
/// resumes. A copy a stopped run left at the swap name with bytes this
/// replacement is between is cleared; anything else there stops it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_replaced_download_never_leaves_the_old_copy_at_its_staging_name() {
    use super::swap_path;

    let dir = TempDir::new().unwrap();
    let target = dir.path().join("copy.jpg");
    let part = dir.path().join("copy.kei-tmp");
    let swap = swap_path(&part);
    assert_eq!(swap, dir.path().join("copy.swap.kei-tmp"));

    let replace = |old: &'static [u8], new: &'static [u8], left: Option<&'static [u8]>| {
        std::fs::write(&target, old).unwrap();
        std::fs::write(&part, new).unwrap();
        if let Some(left) = left {
            std::fs::write(&swap, left).unwrap();
        }
        let fingerprint = fingerprint_regular_file_blocking(&target).unwrap();
        let replacement = fingerprint_regular_file_blocking(&part).unwrap();
        publish_path_to_final(
            &part,
            &target,
            FinalPublication::ReplaceLocal {
                fingerprint,
                replacement,
            },
        )
    };

    // No leftover, the old copy left over, and the new copy left over.
    for left in [None, Some(&b"old"[..]), Some(&b"new"[..])] {
        assert_eq!(
            replace(b"old", b"new", left).await.unwrap(),
            super::super::publication::PublicationOutcome::Installed
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert!(!part.exists(), "nothing is left at the staging name");
        assert!(!swap.exists());
    }

    // Bytes kei cannot place stay, and the copy is not replaced.
    let error = replace(b"old", b"new", Some(b"user")).await.unwrap_err();
    assert!(format!("{error:#}").contains("is in the way"), "{error:#}");
    assert!(
        classify_conditional_publish_error(&error)
            .retained_paths
            .contains(&part)
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    assert_eq!(std::fs::read(&part).unwrap(), b"new");
    assert_eq!(std::fs::read(&swap).unwrap(), b"user");
}

/// The cleanup after a stopped replacement finds the old copy at the swap
/// name.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_displaced_copy_at_the_swap_name_is_a_cleanup_candidate() {
    let dir = TempDir::new().unwrap();
    let copy = dir.path().join("IMG_0001.JPG");
    let part = super::super::staging::staging_path(&copy, b"v2", ".kei-tmp").unwrap();
    let swap = super::swap_path(&part);
    std::fs::write(&swap, b"old").unwrap();
    assert_eq!(
        super::super::staging::displaced_candidates(&copy, ".kei-tmp").unwrap(),
        [swap]
    );
}

/// A read-only copy, its new version, and the mode the filesystem reports for
/// the copy: an SMB share can show `0444` as `0555`.
#[cfg(unix)]
fn read_only_copy(dir: &TempDir) -> (std::path::PathBuf, std::path::PathBuf, u32) {
    use std::os::unix::fs::PermissionsExt;
    let (target, part, _) = local_copy_with_mtime(dir);
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o444)).unwrap();
    let kept = std::fs::metadata(&target).unwrap().permissions();
    assert!(
        kept.readonly(),
        "the filesystem did not keep read-only {}, so it cannot hold a read-only copy",
        target.display()
    );
    (target, part, kept.mode() & 0o777)
}

#[cfg(unix)]
fn assert_kept_read_only(
    error: &anyhow::Error,
    target: &std::path::Path,
    part: &std::path::Path,
    mode: u32,
) {
    use std::os::unix::fs::PermissionsExt;
    let disposition = classify_conditional_publish_error(error);
    assert!(disposition.read_only, "{error:#}");
    assert!(!disposition.target_changed, "{error:#}");
    assert!(disposition.retained_paths.is_empty(), "{error:#}");
    assert_eq!(std::fs::read(target).unwrap(), b"local bytes");
    assert_eq!(
        std::fs::metadata(target).unwrap().permissions().mode() & 0o777,
        mode
    );
    assert_eq!(std::fs::read(part).unwrap(), b"cloud bytes");
}

/// A copy that turned read-only after the caller's last look is put back
/// at the swap.
#[cfg(unix)]
#[test]
fn a_copy_read_only_at_the_swap_is_put_back() {
    let dir = TempDir::new().unwrap();
    let (target, part, mode) = read_only_copy(&dir);
    let error = super::publish_file_if_unchanged_blocking(
        &part,
        &target,
        fingerprint_regular_file_blocking(&target).unwrap(),
        fingerprint_regular_file_blocking(&part).unwrap(),
    )
    .unwrap_err();
    assert_kept_read_only(&error, &target, &part, mode);
}

/// The same holds on a filesystem that cannot swap two files.
#[cfg(target_os = "linux")]
#[test]
fn a_copy_read_only_when_moved_aside_is_put_back() {
    let dir = TempDir::new().unwrap();
    let (target, part, mode) = read_only_copy(&dir);
    let error = super::super::move_aside::replace(
        &super::Entries::open(&part, &target).unwrap(),
        fingerprint_regular_file_blocking(&target).unwrap(),
        Some(fingerprint_regular_file_blocking(&part).unwrap()),
        None,
        super::ReadOnlyTarget::Keep,
    )
    .unwrap_err();
    assert_kept_read_only(&error, &target, &part, mode);
}

/// A read-only sidecar is replaced like any other file: only media copies
/// are kept for being read-only.
#[cfg(unix)]
#[test]
fn a_read_only_sidecar_is_still_replaced() {
    let dir = TempDir::new().unwrap();
    let (target, part, _) = read_only_copy(&dir);
    super::replace_file_if_unchanged_blocking(
        &part,
        &target,
        fingerprint_regular_file_blocking(&target).unwrap(),
        super::NewBytes::Unmeasured,
        None,
        super::ReadOnlyTarget::Replace,
    )
    .unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"cloud bytes");
    assert!(!part.exists());
}

/// After a replacement that did not happen, the new file goes back to its
/// staging name, or is removed when something took that name; a file with
/// other bytes at the swap name is kept.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_new_file_left_at_the_swap_name_goes_back_or_is_removed() {
    use crate::fs_util::ConfinedPath;

    let dir = TempDir::new().unwrap();
    let part = dir.path().join("copy.kei-tmp");
    let swap = super::swap_path(&part);
    std::fs::write(&swap, b"new").unwrap();
    let replacement = fingerprint_regular_file_blocking(&swap).unwrap();
    let staged = ConfinedPath::in_folder(&swap).unwrap();
    let part_entry = staged.sibling(&part).unwrap();

    super::unstage(&staged, &part_entry, replacement);
    assert_eq!(std::fs::read(&part).unwrap(), b"new");
    assert!(!swap.exists());

    std::fs::write(&swap, b"new").unwrap();
    std::fs::write(&part, b"other").unwrap();
    super::unstage(&staged, &part_entry, replacement);
    assert!(!swap.exists());
    assert_eq!(std::fs::read(&part).unwrap(), b"other");

    std::fs::write(&swap, b"user").unwrap();
    super::unstage(&staged, &part_entry, replacement);
    assert_eq!(std::fs::read(&swap).unwrap(), b"user");
}
