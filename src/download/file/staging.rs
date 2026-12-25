//! Stable staging identity and destination lifetime coordination.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

fn destination_digest(path: &Path) -> anyhow::Result<Sha256> {
    let path = crate::fs_util::absolute_confined_path(path)?;
    let mut hash = Sha256::new();
    hash.update(b"kei-download-destination-v1\0");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hash.update(path.as_os_str().as_bytes());
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        for unit in path.as_os_str().encode_wide() {
            hash.update(unit.to_le_bytes());
        }
    }
    Ok(hash)
}

fn staging_prefix(path: &Path) -> anyhow::Result<String> {
    let destination = data_encoding::BASE32_NOPAD.encode(&destination_digest(path)?.finalize());
    Ok(format!("kei-v1-{destination}-"))
}

pub(super) fn staging_path(path: &Path, checksum: &[u8], suffix: &str) -> anyhow::Result<PathBuf> {
    let prefix = staging_prefix(path)?;
    let mut generation = Sha256::new();
    generation.update(b"kei-provider-generation-v1\0");
    generation.update(checksum);
    let generation = data_encoding::BASE32_NOPAD.encode(&generation.finalize());
    Ok(path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{prefix}{generation}{suffix}")))
}

/// What Windows adds to a staging file's name for the copy a replacement
/// displaces. The second name is used while a backup a stopped run left has
/// the first.
pub(super) const REPAIR_BACKUPS: [&str; 2] = [".repair-backup", ".repair-backup-1"];

/// Entries beside `path` where a replacement of it can leave the copy it
/// displaced: the staging file of any iCloud version of `path`, and the
/// Windows backups beside one ([`REPAIR_BACKUPS`]). Nothing is opened; a
/// missing folder lists none.
pub(super) fn displaced_candidates(path: &Path, suffix: &str) -> anyhow::Result<Vec<PathBuf>> {
    let prefix = staging_prefix(path)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let staged = rest.ends_with(suffix)
            || REPAIR_BACKUPS.iter().any(|backup| {
                rest.strip_suffix(backup)
                    .is_some_and(|staged| staged.ends_with(suffix))
            });
        if staged {
            found.push(parent.join(name));
        }
    }
    found.sort();
    Ok(found)
}

#[cfg(test)]
mod tests;
