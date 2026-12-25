//! The saved session files: which exist, their lock generation, and atomic writes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tokio::fs;

use super::{SessionGeneration, SessionStateGuard};

/// Whether any of `paths` exists, probed on the blocking pool.
pub(super) async fn any_exists(paths: Vec<PathBuf>) -> std::io::Result<bool> {
    crate::fs_util::run_blocking(move || paths.iter().any(|path| path.exists())).await
}

/// Read `path` on the blocking pool when its metadata satisfies `present`.
///
/// `None` means the path is missing, unreadable to `stat`, or rejected by
/// `present`; the probe and the read share one trip to the blocking pool.
pub(super) async fn read_present(
    path: &Path,
    present: fn(&std::fs::Metadata) -> bool,
) -> Option<std::io::Result<String>> {
    let path = path.to_owned();
    crate::fs_util::run_blocking(move || {
        let metadata = std::fs::metadata(&path).ok()?;
        present(&metadata).then(|| std::fs::read_to_string(&path))
    })
    .await
    .unwrap_or_else(|error| Some(Err(error)))
}

pub(crate) fn persisted_auth_files(cookie_dir: &Path, username: &str, realm: &str) -> [PathBuf; 3] {
    let sanitized = crate::account::namespace(username, realm);
    [
        cookie_dir.join(&sanitized),
        cookie_dir.join(format!("{sanitized}.session")),
        cookie_dir.join(format!("{sanitized}.cache")),
    ]
}

/// The account's session lock file.
pub(super) fn lock_path(cookie_dir: &Path, username: &str, realm: &str) -> PathBuf {
    cookie_dir.join(format!(
        "{}.lock",
        crate::account::namespace(username, realm)
    ))
}

pub(super) fn read_lock_generation(file: &std::fs::File) -> Result<u64> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = file.try_clone()?;
    file.seek(SeekFrom::Start(0))?;
    let mut value = String::new();
    file.read_to_string(&mut value)?;
    let value = value.trim();
    if value.is_empty() {
        Ok(0)
    } else {
        value.parse().context("kei's session lock file is damaged")
    }
}

/// The generation the account's session lock file records now, read without
/// taking the lock: 0 when there is no lock file yet. It changes whenever the
/// saved session is discarded.
pub(crate) async fn saved_session_generation(
    cookie_dir: &Path,
    username: &str,
    realm: &str,
) -> Result<SessionGeneration> {
    let lock_path = lock_path(cookie_dir, username, realm);
    tokio::task::spawn_blocking(move || match std::fs::File::open(&lock_path) {
        Ok(file) => read_lock_generation(&file).map(SessionGeneration),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SessionGeneration(0)),
        Err(e) => Err(anyhow::Error::new(e).context(format!(
            "Could not read session lock file {}",
            lock_path.display()
        ))),
    })
    .await?
}

/// Whether another process holds the account's session lock, as a running
/// sync does. It creates no lock file, and lets the lock go at once. A lock
/// file it cannot open or test counts as held.
pub(crate) async fn session_lock_held(
    cookie_dir: &Path,
    username: &str,
    realm: &str,
) -> std::io::Result<bool> {
    let lock_path = lock_path(cookie_dir, username, realm);
    crate::fs_util::run_blocking(move || match std::fs::File::open(&lock_path) {
        Ok(file) => !matches!(fs4::fs_std::FileExt::try_lock_shared(&file), Ok(true)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    })
    .await
}

pub(super) fn write_lock_generation(file: &std::fs::File, generation: u64) -> Result<()> {
    use std::io::{Seek, SeekFrom, Write};

    let mut file = file.try_clone()?;
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    write!(file, "{generation}")?;
    file.sync_all()?;
    Ok(())
}

/// Atomically write `data` to `path` via a temp file + rename.
///
/// Sets 0o600 permissions on Unix before renaming, so the file is never
/// world-readable even momentarily. The temp file is fsynced before the
/// rename and the parent directory is fsynced afterwards (Unix only) so
/// a power loss between the rename returning and the kernel committing
/// data + directory blocks can't leave `path` pointing at uninitialised
/// content or vanish on the next mount.
pub(super) async fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    use tokio::io::AsyncWriteExt;

    let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .await
            .with_context(|| format!("Could not open temporary file {}", tmp.display()))?;
        f.write_all(data)
            .await
            .with_context(|| format!("Could not write temporary file {}", tmp.display()))?;
        f.sync_all()
            .await
            .with_context(|| format!("Could not save temporary file {} to disk", tmp.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await?;
    }
    fs::rename(&tmp, path)
        .await
        .with_context(|| format!("Could not rename {} to {}", tmp.display(), path.display()))?;
    crate::fs_util::fsync_parent_dir_async_best_effort(path).await;
    Ok(())
}

/// Strip routing state from a persisted session file, keeping only `trust_token`
/// and `client_id`.
///
/// Clearing `session_token` forces `authenticate()` through the SRP path instead
/// of the validate shortcut. Preserving `trust_token` lets SRP send it in
/// `trustTokens`, so Apple can recognise a trusted device and skip 2FA.
///
/// Deletes the file if it is corrupt or unreadable (falling back to the old
/// delete-everything behaviour).
pub(super) async fn strip_session_routing_state_file(session_file: &Path) {
    let contents = match fs::read_to_string(session_file).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            tracing::warn!(
                path = %session_file.display(),
                error = %e,
                "kei cannot read the saved session file, so it could not reset it. Check the file's permissions (PUID/PGID in Docker)."
            );
            return;
        }
        Err(e) => {
            tracing::warn!(
                path = %session_file.display(),
                error = %e,
                "Could not read the saved session file; deleting it and signing in again"
            );
            crate::fs_util::log_remove_async(session_file).await;
            return;
        }
    };

    let mut map: HashMap<String, String> = match serde_json::from_str(&contents) {
        Ok(m) => m,
        Err(_) => {
            crate::fs_util::log_remove_async(session_file).await;
            return;
        }
    };

    map.retain(|k, _| k == "trust_token" || k == "client_id");

    match serde_json::to_string_pretty(&map) {
        Ok(json) => {
            if let Err(e) = atomic_write(session_file, json.as_bytes()).await {
                tracing::warn!(
                    error = %e,
                    "Could not update the saved session file; deleting it and signing in again"
                );
                crate::fs_util::log_remove_async(session_file).await;
            }
        }
        Err(e) => {
            tracing::warn!(error = %e, "Could not serialise stripped session, removing");
            crate::fs_util::log_remove_async(session_file).await;
        }
    }

    // Invalidate validation cache since session is being reset
    let cache_file = session_file.with_extension("cache");
    crate::fs_util::log_remove_async(&cache_file).await;
}

pub(crate) async fn strip_session_routing_state(
    cookie_dir: &Path,
    username: &str,
    realm: &str,
    expected_generation: Option<SessionGeneration>,
) -> Result<(), crate::auth::error::SignInError> {
    let guard = SessionStateGuard::acquire_with_generation(
        cookie_dir,
        username,
        realm,
        expected_generation,
    )
    .await?;
    let session_file = guard.files()[1].clone();
    strip_session_routing_state_file(&session_file).await;
    Ok(())
}
