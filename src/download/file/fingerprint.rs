//! File hashes and same-read size and media-prefix snapshots.

use std::path::Path;

use anyhow::Context;
use tokio::fs;

use super::icloud_checksum::{IcloudChecksum, IcloudHasher};

/// Size and SHA-256 of a file's exact bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExistingFileFingerprint {
    pub(crate) size: u64,
    pub(crate) sha256: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::download) struct ExistingFileSnapshot {
    pub(in crate::download) fingerprint: ExistingFileFingerprint,
    pub(in crate::download) prefix: [u8; 12],
    pub(in crate::download) prefix_len: usize,
}

/// Compute the SHA-256 hash of a file, returning a hex-encoded string.
///
/// Used for `local_checksum` / `download_checksum` in the state DB and
/// by `verify --checksums` for integrity checks.
#[cfg(test)]
pub(crate) async fn compute_sha256(path: &Path) -> anyhow::Result<String> {
    let fingerprint = fingerprint_file(path).await?;
    Ok(data_encoding::HEXLOWER.encode(&fingerprint.sha256))
}

/// Compute a file's size, hex-encoded SHA-256, and iCloud checksum in a single
/// read.
///
/// Used by `verify --checksums` and `reconcile --inspect-path` to check both
/// kei's recorded SHA-256 and iCloud's stored checksum without reading the
/// file twice.
pub(crate) async fn compute_sha256_and_icloud_checksum(
    path: &Path,
) -> anyhow::Result<(u64, String, IcloudChecksum)> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut file = crate::fs_util::open_regular_for_reading(&path)
            .with_context(|| format!("Could not open {} to check its contents", path.display()))?;
        let (fingerprint, icloud_checksum) = fingerprint_download_blocking(&mut file, &path)?;
        Ok((
            fingerprint.size,
            data_encoding::HEXLOWER.encode(&fingerprint.sha256),
            icloud_checksum,
        ))
    })
    .await?
}

/// Read one file handle to capture the size and SHA-256 of the same bytes.
pub(in crate::download) async fn fingerprint_file(
    path: &Path,
) -> anyhow::Result<ExistingFileFingerprint> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || fingerprint_file_blocking(&path)).await?
}

fn fingerprint_file_blocking(path: &Path) -> anyhow::Result<ExistingFileFingerprint> {
    Ok(fingerprint_file_snapshot_blocking(path)?.fingerprint)
}

fn fingerprint_file_snapshot_blocking(path: &Path) -> anyhow::Result<ExistingFileSnapshot> {
    let mut file = crate::fs_util::open_regular_for_reading(path)
        .with_context(|| format!("Could not open {} to check its contents", path.display()))?;
    fingerprint_open_file_snapshot_blocking(&mut file, path)
}

pub(in crate::download) fn fingerprint_open_file_snapshot_blocking(
    file: &mut std::fs::File,
    path: &Path,
) -> anyhow::Result<ExistingFileSnapshot> {
    read_snapshot_blocking(file, path, |_| {})
}

/// Fingerprint a finished download and compute the checksum iCloud should
/// have given for it, in one read.
pub(super) fn fingerprint_download_blocking(
    file: &mut std::fs::File,
    path: &Path,
) -> anyhow::Result<(ExistingFileFingerprint, IcloudChecksum)> {
    let mut icloud = IcloudHasher::new();
    let snapshot = read_snapshot_blocking(file, path, |bytes| icloud.update(bytes))?;
    Ok((snapshot.fingerprint, icloud.finish()))
}

/// Read `file` to its end once, giving each block to `also` as well.
fn read_snapshot_blocking(
    file: &mut std::fs::File,
    path: &Path,
    mut also: impl FnMut(&[u8]),
) -> anyhow::Result<ExistingFileSnapshot> {
    use sha2::{Digest, Sha256};

    let mut size = 0_u64;
    let mut sha256 = Sha256::new();
    let mut prefix = [0_u8; 12];
    let mut prefix_len = 0_usize;
    // 64 KiB reduces read() syscalls ~8x vs 8 KiB on multi-GB videos
    // without meaningful RSS impact on the blocking pool.
    let mut buf = [0u8; 65536];
    loop {
        use std::io::Read;
        let n = file
            .read(&mut buf)
            .with_context(|| format!("Could not read {} to check its contents", path.display()))?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if prefix_len < prefix.len() {
            let copy_len = (prefix.len() - prefix_len).min(n);
            #[allow(
                clippy::indexing_slicing,
                reason = "copy_len is bounded by both prefix and the bytes returned into buf"
            )]
            prefix[prefix_len..prefix_len + copy_len].copy_from_slice(&buf[..copy_len]);
            prefix_len += copy_len;
        }
        #[allow(
            clippy::indexing_slicing,
            reason = "`n` is bounded by buf.len() because read() returns bytes written"
        )]
        let block = &buf[..n];
        sha256.update(block);
        also(block);
    }
    #[cfg(test)]
    full_reads::record(path);
    Ok(ExistingFileSnapshot {
        fingerprint: ExistingFileFingerprint {
            size,
            sha256: sha256.finalize().into(),
        },
        prefix,
        prefix_len,
    })
}

/// Test-only count of whole-file reads per path, so tests can check how many
/// times a production cycle reads the same media file.
#[cfg(test)]
pub(crate) mod full_reads {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static READS: Mutex<Option<HashMap<PathBuf, usize>>> = Mutex::new(None);

    pub(crate) fn record(path: &Path) {
        let mut reads = READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *reads
            .get_or_insert_with(HashMap::new)
            .entry(path.to_path_buf())
            .or_default() += 1;
    }

    /// Whole-file reads of `path` since the last call for it.
    pub(crate) fn take(path: &Path) -> usize {
        take_all(|read| read == path)
    }

    /// Whole-file reads of the paths `matches` accepts since the last call
    /// for them.
    pub(crate) fn take_all(matches: impl Fn(&Path) -> bool) -> usize {
        let mut reads = READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reads
            .get_or_insert_with(HashMap::new)
            .extract_if(|path, _| matches(path))
            .map(|(_, count)| count)
            .sum()
    }
}

/// Fingerprint a replacement entry and reject links or special files.
pub(in crate::download) async fn fingerprint_regular_file(
    path: &Path,
) -> anyhow::Result<ExistingFileFingerprint> {
    let before = fs::symlink_metadata(path)
        .await
        .with_context(|| format!("Could not check {}", path.display()))?;
    anyhow::ensure!(
        before.file_type().is_file(),
        "{} is not a file (it may be a folder or a link)",
        path.display()
    );
    fingerprint_file(path).await
}

pub(in crate::download) fn fingerprint_regular_file_snapshot_blocking(
    path: &Path,
) -> anyhow::Result<ExistingFileSnapshot> {
    let before = std::fs::symlink_metadata(path)
        .with_context(|| format!("Could not check {}", path.display()))?;
    anyhow::ensure!(
        before.file_type().is_file(),
        "{} is not a file (it may be a folder or a link)",
        path.display()
    );
    fingerprint_file_snapshot_blocking(path)
}

/// Fingerprint the regular file at `entry`, without following a link there,
/// and give its identity where the filesystem has one.
pub(super) fn fingerprint_entry_blocking(
    entry: &crate::fs_util::ConfinedPath,
) -> anyhow::Result<(
    ExistingFileFingerprint,
    Option<crate::fs_util::FileIdentity>,
)> {
    let mut file = entry.open_regular().with_context(|| {
        format!(
            "Could not open {} to check its contents",
            entry.path().display()
        )
    })?;
    let identity = crate::fs_util::file_identity(&file).ok();
    let snapshot = fingerprint_open_file_snapshot_blocking(&mut file, entry.path())?;
    Ok((snapshot.fingerprint, identity))
}

/// Fingerprint a regular file below `root` without following any link along
/// the path or at the leaf, computing both its SHA-256 and iCloud checksum in
/// one read. Returns `Ok(None)` when the path is missing.
pub(in crate::download) fn fingerprint_confined_with_icloud_blocking(
    root: &Path,
    path: &Path,
) -> anyhow::Result<
    Option<(
        ExistingFileFingerprint,
        IcloudChecksum,
        Option<crate::fs_util::FileIdentity>,
    )>,
> {
    let entry = match crate::fs_util::ConfinedPath::open(root, path) {
        Ok(entry) => entry,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "Could not check {} below the download folder",
                    path.display()
                )
            });
        }
    };
    let mut file = match entry.open_regular() {
        Ok(file) => file,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None);
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "Could not open {} to check its contents",
                    entry.path().display()
                )
            });
        }
    };
    let identity = crate::fs_util::file_identity(&file).ok();
    let (fingerprint, icloud) = fingerprint_download_blocking(&mut file, entry.path())?;
    Ok(Some((fingerprint, icloud, identity)))
}

pub(super) fn fingerprint_regular_file_blocking(
    path: &Path,
) -> anyhow::Result<ExistingFileFingerprint> {
    Ok(fingerprint_regular_file_snapshot_blocking(path)?.fingerprint)
}

#[cfg(test)]
mod tests;
