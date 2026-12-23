//! How commands find and open an account's sync state.
//!
//! The state belongs to one account: its configured namespace and, once a
//! sync has signed in, its provider identity. Every command checks both
//! before reading or changing anything. A previous-engine state file is
//! upgraded on first use, by `sync` or by an offline command.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::account::AccountOwner;
use crate::account::error::StateError;

use super::State;

const ACCOUNT_KEY: &str = "account_key";
const PROVIDER_KEY: &str = "account_provider";

/// Where an account's state lives.
#[derive(Debug, Clone)]
pub(crate) struct Location {
    /// The previous engine's state file.
    pub(crate) legacy: PathBuf,
    /// The sync core's state file.
    pub(crate) current: PathBuf,
}

impl Location {
    pub(crate) async fn resolve(
        cookie_dir: &Path,
        username: &str,
        realm: &str,
    ) -> anyhow::Result<Self> {
        let legacy = super::legacy::state_path(cookie_dir, username, realm).await?;
        let current = State::path_for(&legacy);
        Ok(Self { legacy, current })
    }

    /// Whether any state exists for the account.
    pub(crate) fn exists(&self) -> bool {
        self.current_exists() || self.legacy.exists()
    }

    /// Whether the sync core's state file exists. A file a first sync left
    /// before it recorded the account does not count (see [`unfinished`]).
    /// Reads only.
    pub(crate) fn current_exists(&self) -> bool {
        self.current.exists() && !unfinished(&self.current)
    }
}

/// Whether `path` is a state file a first sync left before it recorded the
/// account: no account is recorded, and nothing else is either beyond the
/// bookkeeping row opening the state writes.
///
/// The v0.30 betas and release candidates created the file in place and
/// recorded the account in a second step, so a stop in between, such as a
/// kill or a full data folder, left such a file, and every later command
/// refused it as another Apple ID's. It holds nothing to keep. A file kei
/// cannot read counts as finished, so the account check still decides.
/// Opens the file read-only, creating nothing beside it when there is no
/// SQLite log.
fn unfinished(path: &Path) -> bool {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    super::legacy::open_without_writing(path)
        .ok()
        .and_then(|conn| holds_nothing(&conn).ok())
        .unwrap_or(false)
}

/// Whether no table in `conn` has a row, apart from the bookkeeping row
/// opening the state writes itself.
fn holds_nothing(conn: &rusqlite::Connection) -> rusqlite::Result<bool> {
    let tables = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for table in tables {
        let any: bool = if table == "kv" {
            conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM kv WHERE key <> ?1)",
                [super::state::PATH_KEY_VERSION_KEY],
                |row| row.get(0),
            )?
        } else {
            let quoted = table.replace('"', "\"\"");
            conn.query_row(
                &format!("SELECT EXISTS (SELECT 1 FROM \"{quoted}\")"),
                [],
                |row| row.get(0),
            )?
        };
        if any {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Where a command that runs without the account lock, such as `kei
/// status`, takes it before it upgrades, replaces or removes a state file.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AccountLock<'a> {
    pub(crate) cookie_dir: &'a Path,
    pub(crate) username: &'a str,
    pub(crate) realm: &'a str,
}

impl AccountLock<'_> {
    /// Take the account lock, or refuse while another kei holds it. The
    /// lock is released when the returned guard is dropped.
    pub(super) async fn take(
        self,
    ) -> anyhow::Result<std::sync::Arc<crate::auth::session::SessionStateGuard>> {
        Ok(crate::auth::session::SessionStateGuard::acquire(
            self.cookie_dir,
            self.username,
            self.realm,
        )
        .await?)
    }
}

/// Open the account's state, upgrading a previous-engine file first if
/// needed. Returns `None` when the account has no state. `directory` is the
/// download directory the upgrade resolves recorded paths against. The
/// caller holds the account lock, as `kei sync` does.
pub(crate) async fn open(
    location: &Location,
    owner: &AccountOwner,
    directory: Option<&Path>,
) -> anyhow::Result<Option<State>> {
    open_as(location, owner, directory, None).await
}

/// [`open`] for a command that runs without the account lock. It takes the
/// lock only to upgrade a previous release's state, and refuses while
/// another kei holds it.
pub(crate) async fn open_unlocked(
    location: &Location,
    owner: &AccountOwner,
    directory: Option<&Path>,
    lock: AccountLock<'_>,
) -> anyhow::Result<Option<State>> {
    open_as(location, owner, directory, Some(lock)).await
}

async fn open_as(
    location: &Location,
    owner: &AccountOwner,
    directory: Option<&Path>,
    lock: Option<AccountLock<'_>>,
) -> anyhow::Result<Option<State>> {
    if !location.current_exists() {
        if !location.legacy.exists() {
            return Ok(None);
        }
        let directory = directory.context(
            "Set [download].directory in the config file so kei can upgrade the previous state.",
        )?;
        // CONTRACT: RESTART_RESUMES_OWED_WORK
        // The upgrade removes a file a stopped first sync left and puts new
        // state in place, so a command without the account lock takes it
        // for the whole upgrade. Otherwise a sync could put its own state at
        // the path in between, and the upgrade would remove or replace it.
        let _guard = match lock {
            Some(lock) => Some(lock.take().await?),
            None => None,
        };
        // A sync may have upgraded the state before the lock was taken.
        if !location.current_exists()
            && let Some(import) = upgrade(location, owner, directory).await?
        {
            tracing::info!(
                recorded = import.recorded,
                carried_over = import.imported,
                changed_on_disk = import.changed_on_disk,
                outside_download_directory = import.outside,
                duplicates = import.duplicates,
                unreadable = import.unreadable,
                ambiguous = import.ambiguous,
                "Upgraded the state database; kei keeps the old one until it has read the whole library once"
            );
        }
    }
    let state = State::open(&location.current).await?;
    check(&state, owner).await?;
    Ok(Some(state))
}

/// Build the account's state from the previous release's, when there is no
/// state in the current format. The caller holds the account lock.
pub(super) async fn upgrade(
    location: &Location,
    owner: &AccountOwner,
    directory: &Path,
) -> anyhow::Result<Option<super::upgrade::ImportReport>> {
    // A file a stopped first sync left holds nothing, and the upgrade builds
    // the state only where none is, so it goes first.
    discard_unfinished(location).await?;
    super::upgrade::prepare(&location.legacy, &location.current, owner, directory).await
}

/// Open the account's state, or create it when there is none. The caller
/// holds the account lock, as `kei sync` and `kei import-existing` do.
pub(crate) async fn open_or_create(
    location: &Location,
    owner: &AccountOwner,
    directory: &Path,
) -> anyhow::Result<State> {
    match open(location, owner, Some(directory)).await? {
        Some(state) => Ok(state),
        None => create(location, owner).await,
    }
}

/// Open the account's state file read-only, without upgrading or binding
/// it. `None` when the account has no state in the current format. Refuses
/// state bound to another account.
pub(crate) fn open_read_only(
    location: &Location,
    owner: &AccountOwner,
) -> anyhow::Result<Option<rusqlite::Connection>> {
    if !location.current_exists() {
        return Ok(None);
    }
    let conn = rusqlite::Connection::open_with_flags(
        &location.current,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    check_without_binding(&conn, owner)?;
    Ok(Some(conn))
}

/// [`check`] for a read-only connection: refuse state bound to another
/// account, and leave state a sync has not bound to a provider identity
/// unbound. The next sync binds it.
fn check_without_binding(conn: &rusqlite::Connection, owner: &AccountOwner) -> anyhow::Result<()> {
    let kv = |key: &str| {
        rusqlite::OptionalExtension::optional(conn.query_row(
            "SELECT value FROM kv WHERE key = ?1",
            [key],
            |row| row.get::<_, String>(0),
        ))
    };
    if kv(ACCOUNT_KEY)?.as_deref() != Some(owner.key()) {
        return Err(StateError::AccountOwnerMismatch.into());
    }
    if let (Some(provider), Some(bound)) = (owner.provider_key(), kv(PROVIDER_KEY)?)
        && bound != provider
    {
        return Err(StateError::AccountOwnerMismatch.into());
    }
    Ok(())
}

/// Copy the account's state to `target` for a dry run, leaving the state
/// file byte-identical: it is read without upgrading or binding it, and
/// closed without changing its journal mode (#1334). Refuses state bound to
/// another account. Returns `false`, copying nothing, when the account has
/// no state in the current format.
///
/// The connection keeps SQLite's locks, because `kei status` and other
/// offline commands write the state without the account lock. It writes
/// nothing itself, with two exceptions that keep the copy readable: a log
/// SQLite creates for the read is removed when it closes, and a rollback a
/// stopped write left pending is completed. A log a stopped sync left is
/// read and left as found.
pub(crate) async fn copy_unchanged(
    location: &Location,
    owner: &AccountOwner,
    target: &Path,
) -> anyhow::Result<bool> {
    let (location, owner, target) = (location.clone(), owner.clone(), target.to_path_buf());
    tokio::task::spawn_blocking(move || {
        if !location.current_exists() {
            return Ok(false);
        }
        let conn = open_unchanged(&location.current)?;
        check_without_binding(&conn, &owner)?;
        super::state::copy_database(&conn, &target)?;
        Ok(true)
    })
    .await?
}

/// Open the state file at `path` so that reading it leaves it
/// byte-identical, as [`copy_unchanged`] describes.
fn open_unchanged(path: &Path) -> anyhow::Result<rusqlite::Connection> {
    let found_log = has_log(path);
    // Opened read-write without `State::open`'s setup: a read-only
    // connection could neither remove a log it creates nor complete a
    // pending rollback.
    let conn = rusqlite::Connection::open(path)
        .with_context(|| format!("Could not open the state database {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    if found_log {
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true,
        )?;
    }
    Ok(conn)
}

/// Whether SQLite's write-ahead log is beside the database at `path`.
/// SQLite keeps it beside a symlink's target. An entry that cannot be
/// checked counts as present.
fn has_log(path: &Path) -> bool {
    let Ok(path) = std::fs::canonicalize(path) else {
        return true;
    };
    let mut log = path.into_os_string();
    log.push("-wal");
    !matches!(
        std::fs::symlink_metadata(&log),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

/// Create state for an account that has none. Refuses existing state.
// CONTRACT: RESTART_RESUMES_OWED_WORK
// The state is built and bound to the account under its own name, then
// renamed into place, so a first sync stopped at any point leaves no state
// or bound state, never a file the next run takes for another account's.
pub(crate) async fn create(location: &Location, owner: &AccountOwner) -> anyhow::Result<State> {
    ensure_none(location).await?;
    if let Some(parent) = location.current.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let building = creating_path(&location.current);
    super::upgrade::remove_sqlite_files(&building).await?;
    let state = State::open(&building).await?;
    bind(&state, owner.key(), owner.provider_key()).await?;
    state.validate().await?;
    state.close().await?;
    crate::kill_point::reached("state-built-before-installed");
    // Only a file an earlier first sync left before it recorded the account
    // can be at the state path. It holds nothing, and a log left beside it
    // would be read as the new file's, so both go first.
    ensure_none(location).await?;
    super::upgrade::remove_sqlite_files(&location.current).await?;
    tokio::fs::rename(&building, &location.current)
        .await
        .with_context(|| {
            format!(
                "Could not put the new state database in place at {}",
                location.current.display()
            )
        })?;
    crate::fs_util::fsync_parent_dir_async(&location.current).await?;
    State::open(&location.current).await
}

/// Remove the state file, and its log, when a first sync left it before it
/// recorded the account (see [`unfinished`]). Anything else is kept.
///
/// The caller holds the account lock, so a sync cannot put its upgraded
/// state at the path between the check and the removal.
// CONTRACT: RESTART_RESUMES_OWED_WORK
// Only a file that records no account and nothing else is removed. Such a
// file holds no owed work, and the upgrade that follows rebuilds the state
// from the previous release's file, which is kept.
async fn discard_unfinished(location: &Location) -> anyhow::Result<()> {
    let current = location.current.clone();
    if tokio::task::spawn_blocking(move || unfinished(&current)).await? {
        super::upgrade::remove_sqlite_files(&location.current).await?;
        crate::fs_util::fsync_parent_dir_async(&location.current).await?;
    }
    Ok(())
}

/// Refuse when the account has state.
async fn ensure_none(location: &Location) -> anyhow::Result<()> {
    let location = location.clone();
    let exists = tokio::task::spawn_blocking(move || location.exists()).await?;
    anyhow::ensure!(!exists, "A state database already exists for this Apple ID");
    Ok(())
}

/// Where [`create`] builds new state before putting it in place.
fn creating_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".creating");
    PathBuf::from(name)
}

/// Record which account the state belongs to.
pub(crate) async fn bind(state: &State, key: &str, provider: Option<&str>) -> anyhow::Result<()> {
    state.set_kv(ACCOUNT_KEY, key).await?;
    if let Some(provider) = provider {
        state.set_kv(PROVIDER_KEY, provider).await?;
    }
    Ok(())
}

/// The provider identity the state is bound to, if a sync has signed in.
pub(super) async fn bound_provider(state: &State) -> anyhow::Result<Option<String>> {
    state.get_kv(PROVIDER_KEY).await
}

/// Refuse state bound to another account. An authenticated owner binds its
/// provider identity the first time it opens state that lacks one.
pub(super) async fn check(state: &State, owner: &AccountOwner) -> anyhow::Result<()> {
    let key = state.get_kv(ACCOUNT_KEY).await?;
    if key.as_deref() != Some(owner.key()) {
        return Err(StateError::AccountOwnerMismatch.into());
    }
    if let Some(provider) = owner.provider_key() {
        match state.get_kv(PROVIDER_KEY).await? {
            Some(bound) if bound != provider => return Err(StateError::AccountOwnerMismatch.into()),
            Some(_) => {}
            None => state.set_kv(PROVIDER_KEY, provider).await?,
        }
    }
    Ok(())
}

/// Refuse unless every existing state file, previous and current, belongs
/// to the account. Reads only: both files stay byte-identical, and state a
/// sync has not bound to a provider identity stays unbound.
pub(crate) async fn check_existing(
    location: &Location,
    owner: &AccountOwner,
) -> anyhow::Result<()> {
    if location.current_exists() {
        let (current, owner) = (location.current.clone(), owner.clone());
        tokio::task::spawn_blocking(move || {
            check_without_binding(&open_unchanged(&current)?, &owner)
        })
        .await??;
    }
    if location.legacy.exists() {
        let legacy = location.legacy.clone();
        let owner = owner.clone();
        tokio::task::spawn_blocking(move || {
            super::legacy::open_verified_read_only(&legacy, &owner).map(drop)
        })
        .await??;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::snapshot;
    use super::*;

    fn signed_in(user: &str, dsid: &str) -> AccountOwner {
        AccountOwner::authenticated(
            user,
            "com",
            &serde_json::from_value(serde_json::json!({"dsInfo": {"dsid": dsid}})).unwrap(),
        )
        .unwrap()
    }

    async fn location(root: &Path, user: &str) -> Location {
        Location::resolve(root, user, "com").await.unwrap()
    }

    fn lock<'a>(root: &'a Path, user: &'a str) -> AccountLock<'a> {
        AccountLock {
            cookie_dir: root,
            username: user,
            realm: "com",
        }
    }

    #[tokio::test]
    async fn state_opens_only_for_its_own_account() {
        let root = crate::test_helpers::state_dir();
        let mine = location(root.path(), "me@example.invalid").await;
        assert!(
            open(&mine, &signed_in("me@example.invalid", "1"), None)
                .await
                .unwrap()
                .is_none()
        );
        create(&mine, &signed_in("me@example.invalid", "1"))
            .await
            .unwrap();

        // The configured account can read it offline.
        let offline = AccountOwner::configured("me@example.invalid", "com");
        assert!(open(&mine, &offline, None).await.unwrap().is_some());

        // A different provider identity for the same name is refused.
        let error = open(&mine, &signed_in("me@example.invalid", "2"), None)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("belongs to a different Apple ID"));

        // Another account's file placed at this account's path is refused.
        let theirs = location(root.path(), "them@example.invalid").await;
        std::fs::copy(&mine.current, &theirs.current).unwrap();
        let error = open(
            &theirs,
            &AccountOwner::configured("them@example.invalid", "com"),
            None,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("belongs to a different Apple ID"));
        assert!(
            super::super::upgrade::reset(
                &theirs,
                &AccountOwner::configured("them@example.invalid", "com"),
                None,
                lock(root.path(), "them@example.invalid"),
            )
            .await
            .is_err()
        );
        assert!(theirs.current.exists());
    }

    #[tokio::test]
    async fn reset_replaces_both_state_files_after_checking_them() {
        let root = crate::test_helpers::state_dir();
        let owner = signed_in("me@example.invalid", "1");
        let mine = location(root.path(), "me@example.invalid").await;
        crate::test_helpers::legacy_state_db(&mine.legacy, &owner);
        let upgraded = open(&mine, &owner, Some(root.path()))
            .await
            .unwrap()
            .unwrap();
        upgraded.close().await.unwrap();
        assert!(mine.current.exists() && mine.legacy.exists());
        let configured = AccountOwner::configured("me@example.invalid", "com");
        super::super::upgrade::reset(
            &mine,
            &configured,
            None,
            lock(root.path(), "me@example.invalid"),
        )
        .await
        .unwrap();
        assert!(mine.current.exists() && !mine.legacy.exists());
        let state = open(&mine, &owner, None).await.unwrap().unwrap();
        assert!(state.zones().await.unwrap().is_empty());
    }

    /// The data folder's file names, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A first sync of the v0.30 betas or release candidates that stopped
    /// before it recorded the account left an empty file, or the tables with
    /// no row. Reading commands see no state and create nothing beside it.
    /// The next sync builds bound state in its place, also over what a
    /// stopped build left, and the run after that opens it as this account's.
    #[tokio::test]
    async fn state_a_first_sync_left_before_recording_the_account_is_created_again() {
        for with_tables in [false, true] {
            let root = crate::test_helpers::state_dir();
            let owner = signed_in("me@example.invalid", "1");
            let configured = AccountOwner::configured("me@example.invalid", "com");
            let mine = location(root.path(), "me@example.invalid").await;
            if with_tables {
                drop(State::open(&mine.current).await.unwrap());
            } else {
                std::fs::write(&mine.current, b"").unwrap();
            }
            let building = creating_path(&mine.current);
            std::fs::write(&building, b"left by a stopped build").unwrap();
            let before = names(root.path());

            assert!(!mine.current_exists() && !mine.exists(), "{with_tables}");
            assert!(open_read_only(&mine, &configured).unwrap().is_none());
            check_existing(&mine, &configured).await.unwrap();
            assert!(open(&mine, &owner, None).await.unwrap().is_none());
            assert_eq!(names(root.path()), before, "reading changed nothing");

            drop(create(&mine, &owner).await.unwrap());
            assert!(mine.current_exists());
            assert!(!building.exists());
            assert!(open_read_only(&mine, &configured).unwrap().is_some());
            let state = open(&mine, &owner, None).await.unwrap().unwrap();
            assert_eq!(
                bound_provider(&state).await.unwrap().as_deref(),
                owner.provider_key()
            );
            drop(state);
            assert!(create(&mine, &owner).await.is_err(), "bound state is kept");
        }
    }

    /// Beside a previous release's state, a file a stopped first sync left
    /// gives way to the upgrade instead of being refused as another Apple
    /// ID's. The old state is kept, and the next run opens the upgraded
    /// state without upgrading again.
    #[tokio::test]
    async fn state_a_first_sync_left_beside_previous_state_is_upgraded_over() {
        for with_tables in [false, true] {
            let root = crate::test_helpers::state_dir();
            let owner = signed_in("me@example.invalid", "1");
            let mine = location(root.path(), "me@example.invalid").await;
            crate::test_helpers::legacy_state_db(&mine.legacy, &owner);
            if with_tables {
                drop(State::open(&mine.current).await.unwrap());
            } else {
                std::fs::write(&mine.current, b"").unwrap();
            }
            assert!(!mine.current_exists() && mine.exists(), "{with_tables}");

            let state = open(&mine, &owner, Some(root.path()))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                bound_provider(&state).await.unwrap().as_deref(),
                owner.provider_key()
            );
            let legacy = mine.legacy.to_string_lossy().into_owned();
            let upgraded_from = state.get_kv(super::super::upgrade::LEGACY_KEY).await;
            assert_eq!(upgraded_from.unwrap(), Some(legacy.clone()));
            drop(state);
            assert!(mine.current_exists() && mine.legacy.exists());
            let after_upgrade = names(root.path());
            assert!(
                !after_upgrade
                    .iter()
                    .any(|name| name.ends_with(".importing")),
                "{after_upgrade:?}"
            );

            let state = open(&mine, &owner, Some(root.path()))
                .await
                .unwrap()
                .unwrap();
            let upgraded_from = state.get_kv(super::super::upgrade::LEGACY_KEY).await;
            assert_eq!(upgraded_from.unwrap(), Some(legacy));
            drop(state);
            assert_eq!(
                names(root.path()),
                after_upgrade,
                "the next run changes nothing"
            );
        }
    }

    /// A command without the account lock removes a file a stopped first
    /// sync left only while no other kei holds the lock. While a sync holds
    /// it, the command refuses and the file stays for the sync to replace.
    #[tokio::test]
    async fn state_a_first_sync_left_is_removed_only_under_the_account_lock() {
        let root = crate::test_helpers::state_dir();
        let owner = AccountOwner::configured("me@example.invalid", "com");
        let mine = location(root.path(), "me@example.invalid").await;
        crate::test_helpers::legacy_state_db(&mine.legacy, &signed_in("me@example.invalid", "1"));
        std::fs::write(&mine.current, b"").unwrap();

        let sync = crate::auth::session::SessionStateGuard::acquire(
            root.path(),
            "me@example.invalid",
            "com",
        )
        .await
        .unwrap();
        let held = lock(root.path(), "me@example.invalid");
        let error = open_unlocked(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Another kei instance is running"),
            "{error:#}"
        );
        let error = super::super::upgrade::reset(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Another kei instance is running"),
            "{error:#}"
        );
        assert_eq!(std::fs::metadata(&mine.current).unwrap().len(), 0);
        drop(sync);

        let state = open_unlocked(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap()
            .unwrap();
        drop(state);
        assert!(mine.current_exists() && mine.legacy.exists());
    }

    /// An offline command upgrades the previous release's state, and `kei
    /// reset state` replaces the state, only while no other kei holds the
    /// account lock. While a sync holds it, both refuse and change nothing.
    #[tokio::test]
    async fn contract_restart_resumes_owed_work_offline_upgrade_and_reset_wait_for_the_account_lock()
     {
        let root = crate::test_helpers::state_dir();
        let owner = AccountOwner::configured("me@example.invalid", "com");
        let mine = location(root.path(), "me@example.invalid").await;
        crate::test_helpers::legacy_state_db(&mine.legacy, &signed_in("me@example.invalid", "1"));
        let held = lock(root.path(), "me@example.invalid");

        let sync = held.take().await.unwrap();
        let before = names(root.path());
        let error = open_unlocked(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Another kei instance is running"),
            "{error:#}"
        );
        assert_eq!(names(root.path()), before, "the upgrade waited");
        drop(sync);

        drop(
            open_unlocked(&mine, &owner, Some(root.path()), held)
                .await
                .unwrap()
                .unwrap(),
        );
        let upgraded = std::fs::read(&mine.current).unwrap();

        let sync = held.take().await.unwrap();
        let error = super::super::upgrade::reset(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Another kei instance is running"),
            "{error:#}"
        );
        assert_eq!(std::fs::read(&mine.current).unwrap(), upgraded);
        assert!(mine.legacy.exists(), "the reset waited");
        drop(sync);

        super::super::upgrade::reset(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap();
        assert!(mine.current_exists() && !mine.legacy.exists());
    }

    /// A command that signed in already holds the account lock, as `kei
    /// list albums` does. It upgrades the previous release's state through
    /// [`open`]; [`open_unlocked`] would take the lock a second time and
    /// refuse the command itself.
    #[tokio::test]
    async fn a_command_holding_the_account_lock_upgrades_through_open() {
        let root = crate::test_helpers::state_dir();
        let owner = AccountOwner::configured("me@example.invalid", "com");
        let mine = location(root.path(), "me@example.invalid").await;
        crate::test_helpers::legacy_state_db(&mine.legacy, &signed_in("me@example.invalid", "1"));
        let held = lock(root.path(), "me@example.invalid");

        let signed_in_session = held.take().await.unwrap();
        let error = open_unlocked(&mine, &owner, Some(root.path()), held)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("Another kei instance is running"),
            "{error:#}"
        );
        let state = open(&mine, &owner, Some(root.path()))
            .await
            .unwrap()
            .unwrap();
        drop(state);
        drop(signed_in_session);
        assert!(mine.current_exists() && mine.legacy.exists());
    }

    /// `kei reset state` upgrades the previous release's state over a file
    /// a stopped first sync left, instead of refusing it as another Apple
    /// ID's.
    #[tokio::test]
    async fn reset_replaces_a_file_a_first_sync_left_beside_previous_state() {
        let root = crate::test_helpers::state_dir();
        let owner = signed_in("me@example.invalid", "1");
        let mine = location(root.path(), "me@example.invalid").await;
        crate::test_helpers::legacy_state_db(&mine.legacy, &owner);
        std::fs::write(&mine.current, b"").unwrap();
        let configured = AccountOwner::configured("me@example.invalid", "com");

        super::super::upgrade::reset(
            &mine,
            &configured,
            Some(root.path()),
            lock(root.path(), "me@example.invalid"),
        )
        .await
        .unwrap();
        assert!(mine.current_exists() && !mine.legacy.exists());
        let state = open(&mine, &owner, None).await.unwrap().unwrap();
        assert_eq!(
            bound_provider(&state).await.unwrap().as_deref(),
            owner.provider_key()
        );
    }

    /// A file with any record but no account is not one a stopped first
    /// sync left: it is still refused, and kept.
    #[tokio::test]
    async fn unbound_state_with_a_record_is_still_refused() {
        let root = crate::test_helpers::state_dir();
        let owner = signed_in("me@example.invalid", "1");
        let mine = location(root.path(), "me@example.invalid").await;
        let state = State::open(&mine.current).await.unwrap();
        state.set_kv("unrelated", "value").await.unwrap();
        drop(state);

        assert!(mine.current_exists());
        let error = open(&mine, &owner, None).await.unwrap_err();
        assert!(format!("{error:#}").contains("belongs to a different Apple ID"));
        assert!(create(&mine, &owner).await.is_err());
        assert!(mine.current.exists());
    }

    /// A dry run copies state a sync left in WAL mode without changing a
    /// byte of it or creating anything beside it, also when a stopped sync
    /// left its log. The copy holds every committed record, and state bound
    /// to another account is refused (#1334).
    #[tokio::test]
    async fn a_dry_run_copy_leaves_the_state_files_byte_identical() {
        let root = crate::test_helpers::state_dir();
        let elsewhere = crate::test_helpers::state_dir();
        let owner = signed_in("me@example.invalid", "1");
        let mine = location(root.path(), "me@example.invalid").await;
        let state = create(&mine, &owner).await.unwrap();
        state.set_kv("recorded", "before").await.unwrap();
        // Closed the way a killed or older sync leaves it: still in WAL mode.
        drop(state);
        let before = snapshot(root.path());
        let name = mine.current.file_name().unwrap().to_string_lossy();
        assert_eq!(before[name.as_ref()].0[18..20], [2, 2], "left in WAL mode");

        let target = elsewhere.path().join("preview.db");
        assert!(copy_unchanged(&mine, &owner, &target).await.unwrap());
        assert_eq!(snapshot(root.path()), before);
        let copy = State::open(&target).await.unwrap();
        assert_eq!(
            copy.get_kv("recorded").await.unwrap().as_deref(),
            Some("before")
        );
        copy.close().await.unwrap();

        // A sync that stopped with its log beside the state: the copy reads
        // the log and changes neither file.
        let writer = State::open(&mine.current).await.unwrap();
        writer.set_kv("recorded", "in the log").await.unwrap();
        let wal = PathBuf::from(format!("{}-wal", mine.current.display()));
        assert!(wal.exists());
        let (main, log) = (
            std::fs::read(&mine.current).unwrap(),
            std::fs::read(&wal).unwrap(),
        );
        let target = elsewhere.path().join("logged-preview.db");
        assert!(copy_unchanged(&mine, &owner, &target).await.unwrap());
        assert_eq!(std::fs::read(&mine.current).unwrap(), main);
        assert_eq!(std::fs::read(&wal).unwrap(), log);
        let copy = State::open(&target).await.unwrap();
        assert_eq!(
            copy.get_kv("recorded").await.unwrap().as_deref(),
            Some("in the log")
        );
        copy.close().await.unwrap();
        writer.close().await.unwrap();

        // Another provider identity, or another account, is refused.
        let refused = elsewhere.path().join("refused-preview.db");
        for other in [
            signed_in("me@example.invalid", "2"),
            AccountOwner::configured("them@example.invalid", "com"),
        ] {
            let error = copy_unchanged(&mine, &other, &refused).await.unwrap_err();
            assert!(format!("{error:#}").contains("belongs to a different Apple ID"));
            assert!(!refused.exists());
        }

        // No state in the current format: nothing to copy.
        let theirs = location(root.path(), "them@example.invalid").await;
        assert!(!copy_unchanged(&theirs, &owner, &refused).await.unwrap());
        assert!(!refused.exists());
    }

    /// The account check `kei reset state` runs before it asks for
    /// confirmation, and `kei import-existing` before it signs in, only
    /// reads: the state stays byte-identical, also when the reset is then
    /// cancelled, and an unbound provider identity stays unbound (#1334).
    #[tokio::test]
    async fn the_account_check_leaves_the_state_files_byte_identical() {
        let root = crate::test_helpers::state_dir();
        let owner = AccountOwner::configured("me@example.invalid", "com");
        let mine = location(root.path(), "me@example.invalid").await;
        let state = create(&mine, &owner).await.unwrap();
        state.set_kv("recorded", "before").await.unwrap();
        // Closed the way a killed or older sync leaves it: still in WAL mode.
        drop(state);
        let before = snapshot(root.path());

        check_existing(&mine, &owner).await.unwrap();
        check_existing(&mine, &signed_in("me@example.invalid", "1"))
            .await
            .unwrap();
        assert_eq!(snapshot(root.path()), before);
        let error = check_existing(
            &mine,
            &AccountOwner::configured("them@example.invalid", "com"),
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("belongs to a different Apple ID"));
        assert_eq!(snapshot(root.path()), before);
    }

    /// A write stopped while the state was in rollback-journal mode leaves
    /// a journal to roll back. A dry run completes the rollback, which a
    /// read-only connection cannot, and copies the last committed state.
    #[tokio::test]
    async fn a_dry_run_copy_completes_a_rollback_a_stopped_write_left() {
        let root = crate::test_helpers::state_dir();
        let elsewhere = crate::test_helpers::state_dir();
        let owner = signed_in("me@example.invalid", "1");
        let mine = location(root.path(), "me@example.invalid").await;
        let state = create(&mine, &owner).await.unwrap();
        state.set_kv("recorded", "committed").await.unwrap();
        state.close().await.unwrap();

        // A copy of the file and its journal taken mid-write is what a
        // write stopped at that point leaves.
        let writing = elsewhere.path().join("writing.db");
        std::fs::copy(&mine.current, &writing).unwrap();
        let writer = rusqlite::Connection::open(&writing).unwrap();
        // Unsynced, the journal is valid at once; a small cache spills the
        // uncommitted pages into the file.
        writer
            .execute_batch(
                "PRAGMA synchronous = OFF;
                 PRAGMA cache_size = 2;
                 BEGIN IMMEDIATE;
                 UPDATE kv SET value = 'not committed' WHERE key = 'recorded';
                 WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
                 INSERT INTO kv (key, value) SELECT 'filler' || i, hex(randomblob(500)) FROM n;",
            )
            .unwrap();
        let journal = |db: &Path| PathBuf::from(format!("{}-journal", db.display()));
        std::fs::copy(&writing, &mine.current).unwrap();
        std::fs::copy(journal(&writing), journal(&mine.current)).unwrap();
        drop(writer);

        let target = elsewhere.path().join("preview.db");
        assert!(copy_unchanged(&mine, &owner, &target).await.unwrap());
        let copy = State::open(&target).await.unwrap();
        assert_eq!(
            copy.get_kv("recorded").await.unwrap().as_deref(),
            Some("committed")
        );
        assert_eq!(copy.get_kv("filler1").await.unwrap(), None);
        copy.close().await.unwrap();
        assert!(!journal(&mine.current).exists(), "rolled back");
    }
}
