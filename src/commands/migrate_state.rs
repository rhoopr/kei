#![allow(clippy::print_stdout, reason = "CLI migration status")]

use crate::{auth, cli, config};

/// Adoption is deliberately separate from sync and requires an explicit source
/// and ownership attestation. Cached authentication is never adoption evidence.
pub(crate) async fn run_migrate_state(
    args: cli::MigrateStateArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        args.confirm_ownership,
        "migrate-state needs --confirm-ownership, because kei cannot tell from a file name which Apple ID a database belongs to."
    );
    let sources = config::resolve_password_sources(globals, &args.password, toml)?;
    let (username, password, domain, directory) =
        config::resolve_auth(globals, &args.password, toml)?;
    crate::config::require_apple_id(&username)?;
    let destination = directory.join(format!(
        "{}.db",
        crate::account::namespace(&username, domain.as_str())
    ));
    anyhow::ensure!(
        matches!(tokio::fs::symlink_metadata(&destination).await, Err(error) if error.kind() == std::io::ErrorKind::NotFound),
        "This account already has a state database, and migrate-state never overwrites or merges one. Nothing was changed."
    );
    // The sync core's file is the account's state once an upgrade has run;
    // adopting beside it would leave a second copy that nothing reads.
    // Refuse before signing in; adoption checks again under the account lock.
    if tokio::fs::try_exists(crate::sync_core::State::path_for(&destination)).await? {
        return Err(crate::account::error::StateError::AccountSyncStateExists.into());
    }
    anyhow::ensure!(
        tokio::fs::metadata(&args.legacy_db).await?.is_file(),
        "--legacy-db must point to an existing database file."
    );
    // Coordinate with older sync/login processes without changing an existing
    // legacy lock's contents or generation. Operators must also stop old offline
    // state commands; the SQLite backup detects commits during copying.
    let legacy_lock = args.legacy_db.parent().unwrap_or(&directory).join(format!(
        "{}.lock",
        auth::session::sanitize_username(&username)
    ));
    let _legacy_guard = if tokio::fs::try_exists(&legacy_lock).await? {
        use fs4::fs_std::FileExt;
        let file = tokio::fs::File::open(&legacy_lock).await?.into_std().await;
        anyhow::ensure!(
            file.try_lock_exclusive()?,
            "An older kei is still using this database. Stop it, then run `kei migrate-state` again."
        );
        Some(file)
    } else {
        None
    };
    let password_provider = super::super::make_provider_from_auth(
        password,
        &sources,
        &username,
        &directory,
        domain.as_str(),
        input_mode,
    );
    let authenticated = auth::authenticate_fresh_for_adoption(
        &directory,
        &username,
        &password_provider,
        domain.as_str(),
        args.code.as_deref(),
        input_mode,
    )
    .await?;
    let owner = crate::account::AccountOwner::authenticated(
        &username,
        domain.as_str(),
        &authenticated.data,
    )?;
    crate::sync_core::legacy::adopt_legacy(
        &args.legacy_db,
        &destination,
        &owner,
        &username,
        domain.as_str(),
    )
    .await?;
    println!(
        "Old state database copied into {}. The old files were left in place. A password saved in the old encrypted file was not copied; if you used one, save it again with `{}`.",
        destination.display(),
        cli::command_for_config("password set", globals.config_source.recovery_path())
    );
    Ok(())
}
