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
        let bytes = path.as_os_str().as_bytes();
        #[cfg(target_os = "macos")]
        hash.update(bytes.to_ascii_lowercase());
        #[cfg(not(target_os = "macos"))]
        hash.update(bytes);
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        for unit in path.as_os_str().encode_wide() {
            // Match the filesystem owner's ASCII case normalization without
            // converting through a lossy Unicode string.
            let unit = if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                unit + u16::from(b'a' - b'A')
            } else {
                unit
            };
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

/// Entries beside `path` where a replacement of it can leave the copy it
/// displaced: the staging file of any iCloud version of `path`, and the
/// Windows backup beside one (`.repair-backup`, or `.repair-backup-N` when
/// that name was taken). Nothing is opened; a missing folder lists none.
pub(super) fn displaced_candidates(path: &Path, suffix: &str) -> anyhow::Result<Vec<PathBuf>> {
    let prefix = staging_prefix(path)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let entries = match std::fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let backup = format!("{suffix}.repair-backup");
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(rest) = name.strip_prefix(&prefix) else {
            continue;
        };
        let staged = rest.ends_with(suffix)
            || rest.ends_with(&backup)
            || rest.rsplit_once('-').is_some_and(|(head, number)| {
                head.ends_with(&backup)
                    && !number.is_empty()
                    && number.bytes().all(|b| b.is_ascii_digit())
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
