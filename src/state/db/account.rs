//! Independent account ownership, checked before schema migration or state use.
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::state::error::StateError;

/// The newest previous-engine schema version the upgrade reads.
const LAST_LEGACY_SCHEMA_VERSION: i32 = 49;

const ACCOUNT_OWNER_FORMAT_VERSION: i64 = 1;

/// Configured scope plus an optional independently authenticated provider pin.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AccountOwner {
    key: String,
    provider: Option<String>,
}

impl AccountOwner {
    #[must_use]
    pub(crate) fn configured(username: &str, realm: &str) -> Self {
        Self {
            key: crate::account::namespace(username, realm),
            provider: None,
        }
    }

    /// The configured account namespace.
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// The authenticated provider fingerprint, if this owner was authenticated.
    pub(crate) fn provider_key(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    pub(crate) fn authenticated(
        username: &str,
        realm: &str,
        data: &crate::auth::AccountLoginResponse,
    ) -> Result<Self, StateError> {
        let dsid = data
            .ds_info
            .as_ref()
            .and_then(|info| info.dsid.as_deref())
            .filter(|value| !value.trim().is_empty())
            .ok_or(StateError::AccountIdentityUnavailable)?;
        Ok(Self {
            key: crate::account::namespace(username, realm),
            provider: Some(crate::account::provider_fingerprint(realm, dsid)),
        })
    }
}

fn owner_row(conn: &Connection) -> Result<Option<(i64, String, String)>, StateError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='account_owner')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    let count: i64 = conn.query_row("SELECT count(*) FROM account_owner", [], |row| row.get(0))?;
    if count != 1 {
        return Err(StateError::AccountOwnerMismatch);
    }
    conn.query_row(
        "SELECT version, account_key, provider_key FROM account_owner WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()
    .map_err(StateError::Migration)
}

pub(super) fn validate(conn: &Connection, owner: &AccountOwner) -> Result<(), StateError> {
    let row = owner_row(conn).map_err(|error| match error {
        StateError::Migration(source)
            if source.sqlite_error().is_some_and(|error| {
                error.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK
            }) =>
        {
            // SQLite must write before it can read a hot rollback journal.
            // Without a verified owner, recovering the original is not safe.
            StateError::AccountRollbackRecoveryRequired(source)
        }
        other => other,
    })?;
    let (version, key, provider) = row.ok_or(StateError::AccountOwnerMissing)?;
    if version != ACCOUNT_OWNER_FORMAT_VERSION
        || key != owner.key
        || (provider.len() != 64 || !provider.bytes().all(|byte| byte.is_ascii_hexdigit()))
        || owner
            .provider
            .as_ref()
            .is_some_and(|expected| expected != &provider)
    {
        return Err(StateError::AccountOwnerMismatch);
    }
    Ok(())
}

fn bind(conn: &Connection, owner: &AccountOwner) -> Result<(), StateError> {
    let provider = owner
        .provider
        .as_ref()
        .ok_or(StateError::AccountIdentityUnavailable)?;
    conn.execute_batch("BEGIN IMMEDIATE; CREATE TABLE account_owner (singleton INTEGER PRIMARY KEY CHECK(singleton=1), version INTEGER NOT NULL, account_key TEXT NOT NULL, provider_key TEXT NOT NULL);")?;
    conn.execute(
        "INSERT INTO account_owner VALUES (1, ?1, ?2, ?3)",
        (ACCOUNT_OWNER_FORMAT_VERSION, &owner.key, provider),
    )?;
    conn.execute_batch("COMMIT")?;
    Ok(())
}

/// Open an existing state file read-only after verifying it belongs to the
/// account. A configured owner checks the account; an authenticated owner
/// also checks the provider identity. Nothing in the file is changed.
pub(crate) fn open_verified_read_only(
    path: &Path,
    owner: &AccountOwner,
) -> Result<Connection, StateError> {
    let conn = open_read_only(path)?;
    validate(&conn, owner)?;
    Ok(conn)
}

pub(crate) fn open_read_only(path: &Path) -> Result<Connection, StateError> {
    open_read_only_via(path, immutable_uri(path))
}

/// Open `path` read-only with SQLite's locks, never immutable, so a commit
/// by another process is seen as busy or as a changed `data_version`.
fn open_read_only_locked(path: &Path) -> Result<Connection, StateError> {
    open_read_only_via(path, None)
}

fn open_read_only_via(path: &Path, immutable: Option<url::Url>) -> Result<Connection, StateError> {
    let conn = match immutable {
        Some(uri) => Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        ),
        None => Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY),
    }
    .map_err(|source| StateError::Open {
        path: path.to_path_buf(),
        source,
    })?;
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
        true,
    )?;
    Ok(conn)
}

/// The URI that opens `path` immutable, when that reads all of it.
///
/// A read-only connection to a WAL database creates `-wal` and `-shm` beside
/// it and cannot remove them when it closes, so even a dry run would leave
/// files in the data folder. With neither a `-wal` nor a `-journal`, no
/// connection has the file open in WAL mode and no rollback is pending, so
/// the file itself holds every committed page: an immutable read sees all of
/// it and creates nothing. Otherwise `None`: read through the WAL, which may
/// hold committed changes.
///
/// An immutable read takes no lock and cannot see a write that starts after
/// this check, so it relies on the previous release not running: the
/// upgrade guide has users stop every writer first. The commands that
/// upgrade before their first sync, such as `kei status` and `kei reset
/// state`, do not hold the account lock. `migrate-state` may read a file
/// outside the data folder, so it uses [`open_read_only_locked`].
fn immutable_uri(path: &Path) -> Option<url::Url> {
    // SQLite's unix VFS follows a symlink and keeps the companions beside
    // its target, so look for them there.
    #[cfg(unix)]
    let path = std::fs::canonicalize(path).ok()?;
    #[cfg(not(unix))]
    let path = std::path::absolute(path).ok()?;
    if has_companion(&path, "-wal") || has_companion(&path, "-journal") {
        return None;
    }
    immutable_file_uri(&path)
}

/// `file:` URI with `mode=ro&immutable=1` for an absolute `path`. `None` for
/// a Windows network share: SQLite refuses a URI with a host.
fn immutable_file_uri(path: &Path) -> Option<url::Url> {
    let mut uri = url::Url::from_file_path(path).ok()?;
    if uri.host().is_some() {
        return None;
    }
    uri.set_query(Some("mode=ro&immutable=1"));
    Some(uri)
}

/// Whether SQLite's `suffix` companion of `path` exists. An entry that
/// cannot be checked counts as present, so the caller reads through it.
fn has_companion(path: &Path, suffix: &str) -> bool {
    let mut companion = path.as_os_str().to_owned();
    companion.push(suffix);
    !matches!(
        std::fs::symlink_metadata(&companion),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

async fn entry_exists(path: &Path) -> Result<bool, StateError> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(StateError::TempPath {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Whether the sync core's file for `previous` exists. A link is followed,
/// as the sync core opens it, so a dangling link is not state.
async fn synced_state_exists(previous: &Path) -> Result<bool, StateError> {
    let path = crate::sync_core::State::path_for(previous);
    tokio::fs::try_exists(&path)
        .await
        .map_err(|source| StateError::TempPath { path, source })
}

/// Discover only the new namespace. An unowned legacy file is an explicit
/// migration requirement, never automatic fallback or permission for fresh state.
///
/// The account has state in the new namespace when either the previous
/// engine's file or the sync core's file exists. The upgrade removes the
/// previous engine's file after the first complete cycle, so the sync core's
/// file alone must count; a pre-namespace file next to it is then stale and
/// is neither read nor changed.
pub(crate) async fn state_path(
    directory: &Path,
    username: &str,
    realm: &str,
) -> Result<PathBuf, StateError> {
    let path = directory.join(format!("{}.db", crate::account::namespace(username, realm)));
    let legacy = directory.join(format!(
        "{}.db",
        crate::auth::session::sanitize_username(username)
    ));
    if !entry_exists(&path).await?
        && !synced_state_exists(&path).await?
        && entry_exists(&legacy).await?
    {
        return Err(StateError::LegacyAccountMigrationRequired);
    }
    Ok(path)
}

/// Copy a confirmed legacy snapshot, bind the staged copy and publish without
/// replacement. Source rows, checkpoints, debt and SQLite companions remain.
pub(crate) async fn adopt_legacy(
    source: &Path,
    destination: &Path,
    owner: &AccountOwner,
    username: &str,
    realm: &str,
) -> Result<(), StateError> {
    if owner.provider.is_none() {
        return Err(StateError::AccountIdentityUnavailable);
    }
    let source = source.to_path_buf();
    let destination = destination.to_path_buf();
    let owner = owner.clone();
    let username = username.to_string();
    let realm = realm.to_string();
    tokio::task::spawn_blocking(move || {
        let parent = destination
            .parent()
            .ok_or(StateError::AccountOwnerMismatch)?;
        std::fs::create_dir_all(parent).map_err(|source| StateError::ParentDir {
            path: parent.to_path_buf(),
            source,
        })?;
        let stage = parent.join(format!(".account-adoption-{}.db", uuid::Uuid::new_v4()));
        let result = (|| {
            copy_and_bind_legacy(&source, &stage, &owner, &username, &realm)?;
            // The caller holds the account lock, so a sync cannot create the
            // sync core's file between this check and publication.
            if std::fs::exists(crate::sync_core::State::path_for(&destination)).map_err(
                |source| StateError::TempPath {
                    path: destination.clone(),
                    source,
                },
            )? {
                return Err(StateError::AccountSyncStateExists);
            }
            // Same-directory hard-link publication is atomic and refuses an
            // existing destination. No rename-overwrite or cross-device copy.
            std::fs::hard_link(&stage, &destination).map_err(|source| StateError::TempPath {
                path: destination.clone(),
                source,
            })?;
            #[cfg(all(test, target_os = "linux"))]
            crate::test_helpers::process_death_point("account-adoption-published");
            crate::fs_util::fsync_parent_dir(&destination).map_err(|source| {
                StateError::TempPath {
                    path: destination.clone(),
                    source,
                }
            })?;
            #[cfg(all(test, target_os = "linux"))]
            crate::test_helpers::process_death_point("account-adoption-directory-synced");
            Ok(())
        })();
        // Only our private stage is removed. Never remove a published target
        // after an uncertain fsync result, or any legacy source/companion.
        let _ = std::fs::remove_file(&stage);
        result
    })
    .await?
}

fn copy_and_bind_legacy(
    source: &Path,
    stage: &Path,
    owner: &AccountOwner,
    username: &str,
    realm: &str,
) -> Result<(), StateError> {
    // Not immutable: the source may be outside the account lock, and the
    // busy and `data_version` checks below must see another process commit.
    let input = open_read_only_locked(source)
        .map_err(|_unreadable| StateError::AccountMigrationSourceUnreadable)?;
    // A bound DB is not a legacy adoption source, even for this owner.
    if owner_row(&input)?.is_some() {
        return Err(StateError::AccountOwnerMismatch);
    }
    let scoped: bool = input.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='scoped_db_sync_tokens')",
        [],
        |row| row.get(0),
    )?;
    if scoped {
        let conflict: bool = input.query_row("SELECT EXISTS(SELECT 1 FROM scoped_db_sync_tokens WHERE account != ?1 OR provider != 'icloud')", (&username,), |row| row.get(0))?;
        if conflict {
            return Err(StateError::AccountOwnerMismatch);
        }
        let mut statement = input.prepare("SELECT scope_json FROM scoped_db_sync_tokens")?;
        let scopes = statement.query_map([], |row| row.get::<_, String>(0))?;
        for scope in scopes {
            let value: serde_json::Value = serde_json::from_str(&scope?)
                .map_err(|_invalid| StateError::AccountOwnerMismatch)?;
            if value.get("domain").and_then(serde_json::Value::as_str) != Some(realm) {
                return Err(StateError::AccountOwnerMismatch);
            }
        }
    }
    let version: i32 = input.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > LAST_LEGACY_SCHEMA_VERSION {
        return Err(StateError::UnsupportedSchemaVersion {
            found: version,
            expected: LAST_LEGACY_SCHEMA_VERSION,
        });
    }
    let before: i64 = input.pragma_query_value(None, "data_version", |row| row.get(0))?;
    let mut output = Connection::open(stage).map_err(|error| StateError::Open {
        path: stage.to_path_buf(),
        source: error,
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(stage, std::fs::Permissions::from_mode(0o600)).map_err(
            |source| StateError::TempPath {
                path: stage.to_path_buf(),
                source,
            },
        )?;
    }
    #[cfg(all(test, target_os = "linux"))]
    crate::test_helpers::process_death_point("account-adoption-stage-open");
    // One bounded backup step returns Busy/Locked instead of waiting
    // indefinitely. SQLite copies a consistent snapshot, including WAL.
    match rusqlite::backup::Backup::new(&input, &mut output)?.step(-1)? {
        rusqlite::backup::StepResult::Done => {}
        _ => return Err(StateError::AccountMigrationBusy),
    }
    #[cfg(all(test, target_os = "linux"))]
    crate::test_helpers::process_death_point("account-adoption-copied");
    let after: i64 = input.pragma_query_value(None, "data_version", |row| row.get(0))?;
    if before != after {
        return Err(StateError::AccountMigrationBusy);
    }
    output.pragma_update(None, "journal_mode", "DELETE")?;
    output.pragma_update(None, "synchronous", "FULL")?;
    // The bound copy is upgraded into sync-core state on first use; its own
    // schema is read as it is.
    bind(&output, owner)?;
    validate(&output, owner)?;
    let integrity: String = output.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(StateError::AccountMigrationInvalid);
    }
    drop(output);
    // Windows FlushFileBuffers requires write access. This private stage is
    // opened without creation or truncation; the legacy source stays read-only.
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(stage)
        .map_err(|source| StateError::TempPath {
            path: stage.to_path_buf(),
            source,
        })?;
    file.sync_all().map_err(|source| StateError::TempPath {
        path: stage.to_path_buf(),
        source,
    })?;
    #[cfg(all(test, target_os = "linux"))]
    crate::test_helpers::process_death_point("account-adoption-stage-synced");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "first.last@example.invalid";

    fn names(directory: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let previous = directory.join(format!("{}.db", crate::account::namespace(USER, "com")));
        let current = crate::sync_core::State::path_for(&previous);
        let pre_namespace = directory.join(format!(
            "{}.db",
            crate::auth::session::sanitize_username(USER)
        ));
        (previous, current, pre_namespace)
    }

    #[tokio::test]
    async fn a_pre_namespace_file_alone_requires_explicit_migration() {
        let directory = tempfile::tempdir().unwrap();
        let (_, _, pre_namespace) = names(directory.path());
        std::fs::write(&pre_namespace, b"unowned").unwrap();
        assert!(matches!(
            state_path(directory.path(), USER, "com").await,
            Err(StateError::LegacyAccountMigrationRequired)
        ));
        assert_eq!(std::fs::read(&pre_namespace).unwrap(), b"unowned");
    }

    #[tokio::test]
    async fn namespaced_state_wins_over_a_stale_pre_namespace_file() {
        // Either namespaced file is the account's state: the previous engine's
        // before an upgrade finishes, the sync core's after it removed that.
        for keep_previous in [true, false] {
            let directory = tempfile::tempdir().unwrap();
            let (previous, current, pre_namespace) = names(directory.path());
            std::fs::write(&pre_namespace, b"stale").unwrap();
            let kept = if keep_previous { &previous } else { &current };
            std::fs::write(kept, b"namespaced").unwrap();
            assert_eq!(
                state_path(directory.path(), USER, "com").await.unwrap(),
                previous
            );
            assert_eq!(std::fs::read(&pre_namespace).unwrap(), b"stale");
            assert_eq!(std::fs::read(kept).unwrap(), b"namespaced");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_dangling_sync_state_link_is_not_state() {
        // The sync core follows the link and would find nothing, so this must
        // not stand in for state beside an unowned pre-namespace file.
        let directory = tempfile::tempdir().unwrap();
        let (_, current, pre_namespace) = names(directory.path());
        std::fs::write(&pre_namespace, b"unowned").unwrap();
        std::os::unix::fs::symlink(directory.path().join("missing"), &current).unwrap();
        assert!(matches!(
            state_path(directory.path(), USER, "com").await,
            Err(StateError::LegacyAccountMigrationRequired)
        ));
    }

    /// A released, unowned previous-engine file, as `migrate-state` adopts.
    fn unowned_legacy(path: &Path) {
        rusqlite::Connection::open(path)
            .unwrap()
            .execute_batch(include_str!(
                "../../../tests/data/released-v0240-schema.sql"
            ))
            .unwrap();
    }

    fn signed_in() -> AccountOwner {
        AccountOwner::authenticated(
            USER,
            "com",
            &serde_json::from_value(serde_json::json!({"dsInfo": {"dsid": "1"}})).unwrap(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn adoption_refuses_beside_sync_state_created_after_the_first_check() {
        let directory = tempfile::tempdir().unwrap();
        let (previous, current, pre_namespace) = names(directory.path());
        unowned_legacy(&pre_namespace);
        let source = std::fs::read(&pre_namespace).unwrap();
        // A sync created the sync core's file after `migrate-state` checked.
        std::fs::write(&current, b"sync state").unwrap();
        assert!(matches!(
            adopt_legacy(&pre_namespace, &previous, &signed_in(), USER, "com").await,
            Err(StateError::AccountSyncStateExists)
        ));
        assert!(!previous.exists(), "nothing published");
        assert_eq!(std::fs::read(&current).unwrap(), b"sync state");
        assert_eq!(std::fs::read(&pre_namespace).unwrap(), source);
        let entries: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 2, "stage removed: {entries:?}");

        // Without it, the same adoption publishes.
        std::fs::remove_file(&current).unwrap();
        adopt_legacy(&pre_namespace, &previous, &signed_in(), USER, "com")
            .await
            .unwrap();
        assert!(previous.exists());
        assert_eq!(std::fs::read(&pre_namespace).unwrap(), source);
    }

    #[tokio::test]
    async fn adoption_refuses_a_source_another_process_holds_for_writing() {
        // `migrate-state` may read a file outside the account lock. While
        // another process holds it for writing, the copy must see the lock
        // rather than read around it, and publish nothing.
        let directory = tempfile::tempdir().unwrap();
        let (previous, _, pre_namespace) = names(directory.path());
        unowned_legacy(&pre_namespace);
        let source = std::fs::read(&pre_namespace).unwrap();
        let writer = Connection::open(&pre_namespace).unwrap();
        writer
            .pragma_update(None, "journal_mode", "DELETE")
            .unwrap();
        writer.execute_batch("BEGIN EXCLUSIVE").unwrap();

        // The lock is seen either when reading the owner row or by the
        // bounded backup step.
        let error = adopt_legacy(&pre_namespace, &previous, &signed_in(), USER, "com")
            .await
            .unwrap_err();
        assert!(
            matches!(error, StateError::AccountMigrationBusy)
                || matches!(
                    &error,
                    StateError::Migration(rusqlite::Error::SqliteFailure(failure, _))
                        if failure.code == rusqlite::ErrorCode::DatabaseBusy
                ),
            "{error:?}"
        );
        assert!(!previous.exists(), "nothing published");

        // Once the writer lets go, the same adoption publishes.
        writer.execute_batch("ROLLBACK").unwrap();
        drop(writer);
        adopt_legacy(&pre_namespace, &previous, &signed_in(), USER, "com")
            .await
            .unwrap();
        assert!(previous.exists());
        assert_eq!(std::fs::read(&pre_namespace).unwrap(), source);
    }

    #[cfg(windows)]
    #[test]
    fn a_network_share_is_read_without_an_immutable_uri() {
        assert!(immutable_file_uri(Path::new(r"\\server\share\kei\account.db")).is_none());
        let local = immutable_file_uri(Path::new(r"C:\kei\account.db")).unwrap();
        assert_eq!(
            local.as_str(),
            "file:///C:/kei/account.db?mode=ro&immutable=1"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_local_path_gets_an_immutable_uri() {
        let uri = immutable_file_uri(Path::new("/var/kei/account.db")).unwrap();
        assert_eq!(
            uri.as_str(),
            "file:///var/kei/account.db?mode=ro&immutable=1"
        );
    }

    #[tokio::test]
    async fn no_state_at_all_is_a_fresh_account() {
        let directory = tempfile::tempdir().unwrap();
        let (previous, current, _) = names(directory.path());
        assert_eq!(
            state_path(directory.path(), USER, "com").await.unwrap(),
            previous
        );
        assert!(!previous.exists() && !current.exists());
    }
}
