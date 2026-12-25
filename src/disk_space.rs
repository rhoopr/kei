//! Free disk space checks, and the message for a full data folder.

pub(crate) mod full;

use std::path::Path;

use crate::{config, fs_util};

/// Query available disk space on the filesystem containing `path`.
///
/// Returns `None` if the statvfs call fails (e.g. path doesn't exist yet), or
/// if the filesystem gives no size at all, as some network and FUSE mounts do.
#[cfg(unix)]
pub(crate) fn available_disk_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    /// Widen a platform-dependent statvfs field to u64. `as u64` is the only
    /// portable way since the underlying types (`c_ulong`, `fsblkcnt_t`) vary
    /// across targets.
    #[inline]
    fn widen(v: impl Into<u64>) -> u64 {
        v.into()
    }

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: zeroed is valid for libc::statvfs (all-zero bit pattern is a
    // valid struct — every field is an integer type).
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is a valid NUL-terminated C string that outlives the
    // call. statvfs writes into the provided buffer and does not retain the
    // pointer.
    if unsafe { libc::statvfs(c_path.as_ptr(), &raw mut stat) } != 0 {
        return None;
    }
    (stat.f_blocks != 0).then(|| widen(stat.f_bavail) * widen(stat.f_frsize))
}

#[cfg(windows)]
pub(crate) fn available_disk_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_bytes_available = 0u64;
    // SAFETY: `wide_path` is a NUL-terminated UTF-16 string that outlives
    // the call. The output pointers are valid for writes for the duration of
    // the call, and null total-byte pointers are allowed by the Win32 API.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide_path.as_ptr(),
            &raw mut free_bytes_available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free_bytes_available)
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn available_disk_space(_path: &Path) -> Option<u64> {
    None
}

/// Minimum free disk space (1 GiB) required before kei is allowed to start a
/// sync. Below this, even a moderate-size video could push the filesystem
/// past full mid-write (which is a kei-data-sacred risk: torn writes,
/// truncated `.part` files, no clean rename target).
pub(crate) const MIN_FREE_BYTES: u64 = 1_073_741_824;

/// Bail when `available_bytes` is below [`MIN_FREE_BYTES`]. Pure / synchronous
/// so it can be unit-tested without statvfs or a real filesystem.
///
/// Production callers compute `available_bytes` from
/// [`available_disk_space`] (or any future probe) and forward it here so the
/// abort message is identical regardless of platform.
pub(crate) fn check_min_disk_space(available_bytes: u64, directory: &Path) -> anyhow::Result<()> {
    if available_bytes < MIN_FREE_BYTES {
        let avail_mb = available_bytes / (1024 * 1024);
        anyhow::bail!(
            "Not enough disk space: only {avail_mb} MiB is available in {}. kei needs at least 1 GiB.",
            directory.display()
        );
    }
    Ok(())
}

/// The download folder's write probe is
/// `<WRITE_PROBE_PREFIX><pid>-<nanos>-<n><WRITE_PROBE_SUFFIX>`.
const WRITE_PROBE_PREFIX: &str = ".kei_probe-";
const WRITE_PROBE_SUFFIX: &str = ".kei-tmp";
/// A write probe this old was left by a kei stopped before removing it.
const STALE_WRITE_PROBE: std::time::Duration = std::time::Duration::from_secs(3600);

/// Create the download folder if needed, check that a file can be written
/// there, and check [`MIN_FREE_BYTES`]. Startup runs it before signing in,
/// and a cycle runs it after a publication test passes that startup could
/// not pass.
pub(crate) async fn check_download_folder(directory: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;
    crate::fs_util::create_dir_all_durable_async(directory)
        .await
        .with_context(|| {
            format!(
                "Could not create the download folder {}",
                directory.display()
            )
        })?;
    // A unique name, created new: the probe never opens or truncates a file
    // that is already there, such as another kei's probe or a link.
    let probe = crate::fs_util::unique_temp_name(directory, WRITE_PROBE_PREFIX, WRITE_PROBE_SUFFIX);
    tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .await
        .with_context(|| {
            format!(
                "kei cannot write to the download folder {}. Check its permissions (PUID/PGID in Docker).",
                directory.display()
            )
        })?;
    if let Err(e) = tokio::fs::remove_file(&probe).await {
        tracing::trace!(
            probe = %probe.display(),
            error = %e,
            "Could not clean up writability-probe file; harmless leakage"
        );
    }
    // The sweep lists the folder, which can hold many files.
    let folder = directory.to_path_buf();
    let _ = crate::fs_util::run_blocking(move || {
        crate::fs_util::remove_stale_temps(
            &folder,
            WRITE_PROBE_PREFIX,
            WRITE_PROBE_SUFFIX,
            STALE_WRITE_PROBE,
        );
    })
    .await;
    if let Some(avail) = available_disk_space(directory) {
        check_min_disk_space(avail, directory)?;
    }
    Ok(())
}

/// Replace a state database error caused by a full data folder with a plain
/// message naming the folder. `data_dir` is `KEI_DATA_DIR` and the config
/// file's `data_dir`, resolved as the command resolved them. Any other
/// error, or one kei cannot check, is returned unchanged. A sync cycle
/// checks its own errors while its state is open (`sync_core::run_cycle`);
/// this covers the rest, such as opening the state.
pub(super) async fn explain_full_data_folder(
    error: anyhow::Error,
    data_dir: (Option<String>, Option<String>),
) -> anyhow::Error {
    let (cli, configured) = data_dir;
    // Finding the default data folder looks at the disk.
    let folder = fs_util::run_blocking(move || {
        config::resolve_data_dir(cli.as_deref(), configured.as_deref()).ok()
    })
    .await
    .ok()
    .flatten();
    full::explain(error, folder.as_deref()).await
}

#[cfg(test)]
mod tests;
