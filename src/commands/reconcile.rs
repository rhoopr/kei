//! `kei reconcile`: owe again saved copies whose file is missing, confirm a
//! changed download folder, and confirm damage to one copy so the next sync
//! replaces exactly those bytes. It never deletes or changes files.

#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print a reconcile report to stdout"
)]

use crate::cli;
use crate::config;

use super::{LISTING_CAP, print_truncation_tail};

pub(crate) async fn run_reconcile(
    args: cli::ReconcileArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        args.action.is_none() || args.inspect_path.is_none(),
        "--inspect-path cannot be used with a reconcile subcommand."
    );
    if args.action.is_some() {
        anyhow::bail!(
            "`kei reconcile trust-legacy-files` is no longer needed. Run `kei sync` instead. Your files and kei's records were not changed."
        );
    }
    let (location, state) = super::core_state(globals, toml).await?;
    let Some(state) = state else {
        anyhow::ensure!(
            args.inspect_path.is_none(),
            "--inspect-path needs this account's state database, and there is none yet. Run `kei sync` first."
        );
        println!("No state database found at {}", location.current.display());
        println!("Run `kei sync` first to create it.");
        return Ok(());
    };
    let directory = super::state_directory(toml, &state).await?.ok_or_else(|| {
        anyhow::anyhow!(
            "Set [download].directory in the config file to reconcile downloaded files."
        )
    })?;

    if let Some(path) = args.inspect_path {
        return inspect(&state, &directory, &path, args.confirm_damage.as_deref()).await;
    }

    // After a change of the folder setting, reconcile confirms the change:
    // the configured folder becomes the download folder as it is.
    let (previous, missing, changed) =
        match crate::sync_core::changed_folder(&state, &directory).await? {
            Some((previous, look)) => (Some(previous), look.missing, look.changed),
            None => (
                None,
                crate::sync_core::missing_saved_copies(&state, &directory).await?,
                Vec::new(),
            ),
        };
    // Carried-over copies with no file are never taken over, so the next
    // sync downloads them as new copies; list them with the rest, and
    // forget them below so the download folder check no longer expects
    // their files.
    let mut carried = Vec::new();
    for copy in state.list_imported().await? {
        match tokio::fs::symlink_metadata(directory.join(&copy.path)).await {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                carried.push(copy.path);
            }
            Err(error) => anyhow::bail!("Could not check {}: {error}", copy.path),
        }
    }
    let total = missing.len() + carried.len();
    for path in missing.iter().chain(carried.iter()).take(LISTING_CAP) {
        println!("MISSING: {}", directory.join(path).display());
    }
    print_truncation_tail(total, total.min(LISTING_CAP));
    for path in changed.iter().take(LISTING_CAP) {
        println!("DIFFERENT: {}", directory.join(path).display());
    }
    print_truncation_tail(changed.len(), changed.len().min(LISTING_CAP));
    let different = changed.len();
    if args.dry_run {
        println!("Dry run: {total} missing files would be downloaded again by the next sync.");
    } else {
        match &previous {
            Some(_) => {
                crate::sync_core::use_folder(&state, &directory, missing, changed).await?;
            }
            None => {
                state.owe_again_at(missing, Vec::new()).await?;
            }
        }
        state.forget_imported(carried).await?;
        println!("{total} missing files will be downloaded again by the next sync.");
    }
    if let Some(previous) = &previous {
        print_folder_change(&directory, previous, different, args.dry_run);
    }
    Ok(())
}

/// What confirming a changed download folder does, beyond the missing
/// copies.
fn print_folder_change(directory: &std::path::Path, previous: &str, changed: usize, dry_run: bool) {
    let (keeps, uses) = if dry_run {
        ("would keep", "would use")
    } else {
        ("keeps", "now uses")
    };
    if changed > 0 {
        println!(
            "{changed} files differ from the copies kei saved. kei {keeps} them as they are and counts them as locally modified."
        );
    }
    println!(
        "kei {uses} {} as the download folder instead of {previous}. The files in {previous} are not changed.",
        directory.display()
    );
}

/// Print one copy's fingerprint and, when confirmed, owe it again so the
/// next sync replaces exactly these bytes.
pub(crate) async fn inspect(
    state: &crate::sync_core::State,
    directory: &std::path::Path,
    path: &std::path::Path,
    confirm: Option<&str>,
) -> anyhow::Result<()> {
    let path = std::path::absolute(path)?;
    let relative = path
        .strip_prefix(directory)
        .map_err(|_outside| {
            anyhow::anyhow!(
                "{} is not inside the download folder {}. Give --inspect-path a file in that folder.",
                path.display(),
                directory.display()
            )
        })?
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let row = state.file_at(&relative).await?.ok_or_else(|| {
        anyhow::anyhow!(
            "kei has no record of a file at {}. Check the path; `kei status --downloaded` lists downloaded files.",
            path.display()
        )
    })?;
    let (size, sha256) = crate::download::core_io::hash_file(&path)
        .await?
        .ok_or_else(|| anyhow::anyhow!("{} does not exist", path.display()))?;
    let token = format!("{sha256}:{size}");
    println!("Path: {}", path.display());
    println!("Fingerprint: {token}");
    println!(
        "Recorded: {}",
        row.sha256.as_deref().unwrap_or("no checksum recorded")
    );
    let Some(confirmed) = confirm else {
        return Ok(());
    };
    anyhow::ensure!(
        confirmed == token,
        "The file does not match that fingerprint, so the damage was not confirmed. The file may have changed, or the fingerprint was mistyped. Run `kei reconcile --inspect-path PATH` again and use the fingerprint it prints."
    );
    // A locally modified copy that holds its recorded bytes again needs no
    // confirmation: the next sync takes it back (#1308). A copy kei did not
    // write, or one no longer selected, is not taken back that way, so it
    // goes on to the checks below.
    anyhow::ensure!(
        row.state != crate::sync_core::state::FileState::Modified
            || row.held
            || !row.may_replace
            || !row.wanted
            || row.sha256.as_deref() != Some(sha256.as_str()),
        "The file holds what kei saved again, so it is not damaged. The next sync keeps it up to date. Nothing was changed."
    );
    // A copy kei did not write may match its recorded bytes: confirming it
    // is how the user lets kei replace it (#1048).
    anyhow::ensure!(
        !row.may_replace || row.sha256.as_deref() != Some(sha256.as_str()),
        "The file matches the checksum kei recorded, so it is not damaged. Nothing was changed."
    );
    // Checked before the confirmation is saved, so a failed check cannot
    // stop the command after it.
    let read_only = match crate::download::core_io::read_only(&path).await {
        Ok(read_only) => read_only == Some(true),
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "Could not check whether the file is read-only; confirming the damage anyway");
            false
        }
    };
    state.confirm_damage(row.id, &sha256).await?;
    println!("Damage confirmed. The next sync replaces this copy if it still has these bytes.");
    if read_only {
        println!(
            "The file is read-only, so kei will not replace it. Make it writable before the next sync."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_core::state::WantedFile;

    /// #1048: confirming a file sync found in place hands it to kei even
    /// while it holds its recorded bytes; a copy kei may already replace
    /// still needs a changed file to confirm.
    #[tokio::test]
    async fn confirming_a_file_kei_did_not_write_lets_the_next_sync_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let photos = dir.path().join("photos");
        std::fs::create_dir_all(&photos).unwrap();
        let path = photos.join("a.jpg");
        std::fs::write(&path, b"found").unwrap();
        let state = crate::sync_core::State::open(&dir.path().join("a.sync.db"))
            .await
            .unwrap();
        state
            .apply_plan(
                "Z",
                "A",
                vec![WantedFile {
                    rendition: "original".into(),
                    album: String::new(),
                    slot: String::new(),
                    row: None,
                    path: "a.jpg".into(),
                    size: 5,
                    checksum: "c".into(),
                    adopt: true,
                    missing: false,
                    imported: None,
                    kept: false,
                }],
            )
            .await
            .unwrap();
        let row = state.file_at("a.jpg").await.unwrap().unwrap();
        assert!(!row.may_replace);
        let (size, sha256) = crate::download::core_io::hash_file(&path)
            .await
            .unwrap()
            .unwrap();
        state.mark_adopted(row.id, &sha256, false).await.unwrap();
        let token = format!("{sha256}:{size}");

        inspect(&state, &photos, &path, Some(&token)).await.unwrap();
        let row = state.file_at("a.jpg").await.unwrap().unwrap();
        assert_eq!(row.state, crate::sync_core::state::FileState::Pending);
        assert!(row.may_replace);
        assert_eq!(row.sha256.as_deref(), Some(sha256.as_str()));

        state.mark_done(row.id, &sha256).await.unwrap();
        let error = inspect(&state, &photos, &path, Some(&token))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("not damaged"), "{error:#}");

        // #1308: a locally modified copy restored to its recorded bytes needs
        // no confirmation; the next sync takes it back.
        state.mark_modified(row.id).await.unwrap();
        let error = inspect(&state, &photos, &path, Some(&token))
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("next sync keeps it up to date"),
            "{error:#}"
        );
        let row = state.file_at("a.jpg").await.unwrap().unwrap();
        assert_eq!(row.state, crate::sync_core::state::FileState::Modified);

        // A copy kei did not write is not taken back by the next sync, so
        // confirming it still hands it to kei (#1048).
        let other = photos.join("b.jpg");
        std::fs::write(&other, b"found").unwrap();
        state
            .apply_plan(
                "Z",
                "B",
                vec![WantedFile {
                    rendition: "original".into(),
                    album: String::new(),
                    slot: String::new(),
                    row: None,
                    path: "b.jpg".into(),
                    size: 5,
                    checksum: "c".into(),
                    adopt: true,
                    missing: false,
                    imported: None,
                    kept: false,
                }],
            )
            .await
            .unwrap();
        let row = state.file_at("b.jpg").await.unwrap().unwrap();
        state.mark_adopted(row.id, &sha256, false).await.unwrap();
        state.mark_modified(row.id).await.unwrap();
        inspect(&state, &photos, &other, Some(&token))
            .await
            .unwrap();
        let row = state.file_at("b.jpg").await.unwrap().unwrap();
        assert_eq!(row.state, crate::sync_core::state::FileState::Pending);
        assert!(row.may_replace);
    }
}
