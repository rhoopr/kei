use super::{Entries, ReadOnlyTarget, aside_path, move_aside, replace, settle};
use crate::download::file::classify_conditional_publish_error;
use crate::download::file::fingerprint::fingerprint_regular_file_blocking;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fixture {
    _dir: TempDir,
    root: PathBuf,
    target: PathBuf,
    part: PathBuf,
}

fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_path_buf();
    let target = root.join("photo.jpg");
    let part = root.join("photo.part");
    fs::write(&target, b"original").unwrap();
    fs::write(&part, b"replaced").unwrap();
    Fixture {
        _dir: dir,
        root,
        target,
        part,
    }
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn fingerprint(path: &Path) -> crate::download::file::ExistingFileFingerprint {
    fingerprint_regular_file_blocking(path).unwrap()
}

#[test]
fn replace_installs_the_new_version_and_removes_the_old() {
    let f = fixture();
    let expected = fingerprint(&f.target);
    let new = fingerprint(&f.part);
    replace(
        &Entries::open(&f.part, &f.target).unwrap(),
        expected,
        Some(new),
        None,
        ReadOnlyTarget::Keep,
    )
    .unwrap();
    assert_eq!(fs::read(&f.target).unwrap(), b"replaced");
    assert!(!f.part.exists());
    assert!(!aside_path(&f.target).unwrap().exists());
}

/// Bytes or a time that changed since kei checked are put back, and the
/// new version stays for the caller.
#[test]
fn a_changed_file_is_put_back() {
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for change_time in [false, true] {
        let f = fixture();
        fs::File::options()
            .write(true)
            .open(&f.target)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let expected = fingerprint(&f.target);
        if change_time {
            fs::File::options()
                .write(true)
                .open(&f.target)
                .unwrap()
                .set_modified(time + std::time::Duration::from_secs(60))
                .unwrap();
        } else {
            fs::write(&f.target, b"user edt").unwrap();
        }
        let error = replace(
            &Entries::open(&f.part, &f.target).unwrap(),
            expected,
            None,
            Some(time),
            ReadOnlyTarget::Keep,
        )
        .unwrap_err();
        assert!(classify_conditional_publish_error(&error).target_changed);
        let kept: &[u8] = if change_time {
            b"original"
        } else {
            b"user edt"
        };
        assert_eq!(fs::read(&f.target).unwrap(), kept);
        assert_eq!(fs::read(&f.part).unwrap(), b"replaced");
        assert!(!aside_path(&f.target).unwrap().exists());
    }
}

/// An approved new version that changed after kei checked it is found
/// once installed; the old version is kept.
#[test]
fn a_changed_new_version_keeps_the_old_one() {
    let f = fixture();
    let expected = fingerprint(&f.target);
    let approved = fingerprint(&f.part);
    fs::write(&f.part, b"tampered").unwrap();
    let error = replace(
        &Entries::open(&f.part, &f.target).unwrap(),
        expected,
        Some(approved),
        None,
        ReadOnlyTarget::Keep,
    )
    .unwrap_err();
    let disposition = classify_conditional_publish_error(&error);
    let aside = aside_path(&f.target).unwrap();
    assert!(disposition.retained_paths.contains(&aside));
    assert_eq!(fs::read(&aside).unwrap(), b"original");
}

#[test]
fn replace_refuses_while_an_earlier_file_is_moved_aside() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::write(&aside, b"earlier").unwrap();
    let expected = fingerprint(&f.target);
    assert!(
        replace(
            &Entries::open(&f.part, &f.target).unwrap(),
            expected,
            None,
            None,
            ReadOnlyTarget::Keep
        )
        .is_err()
    );
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
    assert_eq!(fs::read(&aside).unwrap(), b"earlier");
    assert_eq!(fs::read(&f.part).unwrap(), b"replaced");
}

/// The swap a filesystem that supports it uses is refused as well, so the
/// warning that kei does not replace the file holds on every filesystem.
#[test]
fn every_replacement_route_refuses_while_an_earlier_file_is_moved_aside() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::write(&aside, b"earlier").unwrap();
    assert!(super::super::replacement_blocked_blocking(&f.target).unwrap());
    let error = crate::download::file::publish_file_if_unchanged_blocking(
        &f.part,
        &f.target,
        fingerprint(&f.target),
        fingerprint(&f.part),
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("Check it, then delete it"),
        "{error:#}"
    );
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
    assert_eq!(fs::read(&aside).unwrap(), b"earlier");
    assert_eq!(fs::read(&f.part).unwrap(), b"replaced");

    fs::remove_file(&aside).unwrap();
    assert!(!super::super::replacement_blocked_blocking(&f.target).unwrap());
    crate::download::file::publish_file_if_unchanged_blocking(
        &f.part,
        &f.target,
        fingerprint(&f.target),
        fingerprint(&f.part),
    )
    .unwrap();
    assert_eq!(fs::read(&f.target).unwrap(), b"replaced");
}

#[test]
fn replace_refuses_the_target_as_its_new_version() {
    let f = fixture();
    let expected = fingerprint(&f.target);
    assert!(
        replace(
            &Entries::open(&f.target, &f.target).unwrap(),
            expected,
            None,
            None,
            ReadOnlyTarget::Keep
        )
        .is_err()
    );
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
}

/// Stopped after the old version was moved aside: it goes back.
#[test]
fn settle_puts_back_a_file_moved_aside_when_nothing_took_its_place() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::rename(&f.target, &aside).unwrap();
    settle(&f.root, &f.target, Some(sha(b"original"))).unwrap();
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
    assert!(!aside.exists());
    // Without a recorded hash too, as for a sidecar.
    fs::rename(&f.target, &aside).unwrap();
    settle(&f.root, &f.target, None).unwrap();
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
    assert!(!aside.exists());
}

// Stopped after the new version was installed: the old one goes only while
// it holds the bytes the copy's row recorded.
#[test]
fn contract_temp_file_delete_requires_durable_ownership_of_a_file_moved_aside() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::rename(&f.target, &aside).unwrap();
    fs::rename(&f.part, &f.target).unwrap();

    // Nothing records it, or it holds other bytes: it stays.
    settle(&f.root, &f.target, None).unwrap();
    settle(&f.root, &f.target, Some(sha(b"something else"))).unwrap();
    assert_eq!(fs::read(&aside).unwrap(), b"original");

    // A link with the name is never followed or removed.
    fs::rename(&aside, f.root.join("saved")).unwrap();
    std::os::unix::fs::symlink(f.root.join("saved"), &aside).unwrap();
    settle(&f.root, &f.target, Some(sha(b"original"))).unwrap();
    assert!(fs::symlink_metadata(&aside).unwrap().is_symlink());
    fs::remove_file(&aside).unwrap();
    fs::rename(f.root.join("saved"), &aside).unwrap();

    settle(&f.root, &f.target, Some(sha(b"original"))).unwrap();
    assert!(!aside.exists());
    assert_eq!(fs::read(&f.target).unwrap(), b"replaced");
}

/// A put-back by hard link that stopped before its second name went.
#[test]
fn settle_removes_a_second_name_of_the_file_in_place() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::hard_link(&f.target, &aside).unwrap();
    settle(&f.root, &f.target, None).unwrap();
    assert!(!aside.exists());
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
}

/// A link or a pipe at the copy's path is not a second name of the file
/// moved aside: that file stays, and settling does not block.
#[test]
fn settle_keeps_the_file_moved_aside_behind_a_link_or_pipe() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::rename(&f.target, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &f.target).unwrap();
    settle(&f.root, &f.target, None).unwrap();
    assert_eq!(fs::read(&aside).unwrap(), b"original");

    fs::remove_file(&f.target).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&f.target)
        .status()
        .unwrap();
    assert!(made.success());
    settle(&f.root, &f.target, None).unwrap();
    assert_eq!(fs::read(&aside).unwrap(), b"original");
}

/// A folder an earlier kei left is reported and left as it is.
#[test]
fn settle_leaves_an_earlier_versions_folder_alone() {
    let f = fixture();
    let name = f.target.file_name().unwrap();
    let legacy = f.root.join(format!(
        ".kei-replace-{}",
        data_encoding::HEXLOWER.encode(&Sha256::digest(name.as_encoded_bytes()))
    ));
    fs::create_dir(&legacy).unwrap();
    fs::write(legacy.join("original"), b"earlier").unwrap();
    settle(&f.root, &f.target, Some(sha(b"original"))).unwrap();
    assert_eq!(fs::read(legacy.join("original")).unwrap(), b"earlier");
    assert_eq!(fs::read(&f.target).unwrap(), b"original");
}

#[cfg(target_os = "linux")]
#[test]
fn unsupported_filesystem_classification_preserves_the_error_chain() {
    for code in [libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS] {
        let error = anyhow::Error::from(std::io::Error::from_raw_os_error(code))
            .context("outer publication context");
        let disposition = classify_conditional_publish_error(&error);
        assert!(disposition.filesystem_unsupported);
        assert!(!disposition.target_changed);
        assert!(disposition.retained_paths.is_empty());
    }
    for code in [libc::EPERM, libc::ENOSPC, libc::EIO] {
        let error = std::io::Error::from_raw_os_error(code).into();
        assert!(!classify_conditional_publish_error(&error).filesystem_unsupported);
    }
}

/// Runs real replacement routes in a child whose `renameat2` refuses every
/// flag, as NFS does, so they take the move-aside path.
#[cfg(target_os = "linux")]
#[test]
fn unsupported_rename_flags_take_the_move_aside_route() {
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    #[repr(C)]
    struct SyscallData {
        number: i32,
        architecture: u32,
        instruction_pointer: u64,
        arguments: [u64; 6],
    }
    const FLAGS_ARGUMENT: usize = 4;
    const FLAGS_OFFSET: usize = std::mem::offset_of!(SyscallData, arguments)
        + FLAGS_ARGUMENT * std::mem::size_of::<u64>()
        + if cfg!(target_endian = "big") { 4 } else { 0 };
    let routes = [
        "sync_core::tests::replacement::contract_replace_requires_recorded_bytes_new_versions_replace_only_untouched_files",
        "sync_core::tests::replacement::confirmed_damage_is_replaced_by_the_next_sync_only_while_unchanged",
        #[cfg(feature = "xmp")]
        "download::metadata::sidecar::tests::write_sidecar_creates_xmp_file_next_to_media",
        #[cfg(feature = "xmp")]
        "download::metadata::sidecar::tests::write_sidecar_replaces_the_title_and_leaves_no_temp",
    ];
    for error in [libc::EOPNOTSUPP, libc::EINVAL, libc::ENOSYS] {
        for route in &routes {
            let dir = TempDir::new().unwrap();
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args([route, "--exact", "--test-threads=1"]);
            command.env("TMPDIR", dir.path());
            // SAFETY: pre_exec calls only prctl, with stack-owned C filter
            // storage. The kernel copies it before returning; only the child
            // is filtered. No Rust locks, allocations, or other threads run
            // in this closure before exec.
            let install_filter = move || {
                let filter = [
                    libc::sock_filter {
                        code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
                        jt: 0,
                        jf: 0,
                        k: std::mem::offset_of!(SyscallData, number) as u32,
                    },
                    libc::sock_filter {
                        code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
                        jt: 0,
                        jf: 3,
                        k: libc::SYS_renameat2 as u32,
                    },
                    libc::sock_filter {
                        code: (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16,
                        jt: 0,
                        jf: 0,
                        k: FLAGS_OFFSET as u32,
                    },
                    libc::sock_filter {
                        code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
                        jt: 1,
                        jf: 0,
                        k: 0,
                    },
                    libc::sock_filter {
                        code: (libc::BPF_RET | libc::BPF_K) as u16,
                        jt: 0,
                        jf: 0,
                        k: libc::SECCOMP_RET_ERRNO | error as u32,
                    },
                    libc::sock_filter {
                        code: (libc::BPF_RET | libc::BPF_K) as u16,
                        jt: 0,
                        jf: 0,
                        k: libc::SECCOMP_RET_ALLOW,
                    },
                ];
                let program = libc::sock_fprog {
                    len: filter.len() as u16,
                    filter: filter.as_ptr().cast_mut(),
                };
                // SAFETY: PR_SET_NO_NEW_PRIVS takes only integer arguments.
                if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // SAFETY: the kernel copies the live C filter before returning.
                if unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program) }
                    != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            };
            // SAFETY: the closure calls only prctl before exec, with live stack
            // storage, and does not allocate or acquire process-local locks.
            unsafe {
                command.pre_exec(install_filter);
            }
            let output = command.output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("running 1 test"),
                "errno={error}, route={route}, status={}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

/// Moving the old version aside never replaces a file already at the aside
/// name, even one that appeared after the check for it.
#[test]
fn moving_aside_keeps_a_file_already_at_the_aside_name() {
    let f = fixture();
    let aside = aside_path(&f.target).unwrap();
    fs::write(&aside, b"earlier").unwrap();
    let (target, aside_entry) = super::entries(&f.target).unwrap();
    let error = move_aside(&target, &aside_entry).unwrap_err();
    assert!(
        format!("{error:#}").contains("another file appeared"),
        "{error:#}"
    );
    assert_eq!(fs::read(&aside).unwrap(), b"earlier");
    assert_eq!(fs::read(&f.target).unwrap(), b"original");

    fs::remove_file(&aside).unwrap();
    move_aside(&target, &aside_entry).unwrap();
    assert_eq!(fs::read(&aside).unwrap(), b"original");
    assert!(!f.target.exists());
}
