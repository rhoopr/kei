use crate::cli;
use crate::config;
use crate::output::println;
use crate::sync_core::state::{Completeness, FileState};

use super::{LISTING_CAP, print_truncation_tail};

/// Run the status command.
pub(crate) async fn run_status(
    args: cli::StatusArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<()> {
    let (location, state) = super::core_state(globals, toml).await?;
    let Some(state) = state else {
        println!("No sync yet. Run `kei sync` to start.");
        // Another data folder than the service's looks the same as no sync.
        if let Some(folder) = location.current.parent() {
            println!("kei looked in the data folder {}", folder.display());
        }
        return Ok(());
    };
    // Read before the counts, so they are never older than a finished run.
    let mut last = state.last_run().await?;
    let mut running = false;
    // A sync that was killed, lost power or stopped on an error leaves its
    // run unfinished too, but no longer holds the account lock.
    if last.as_ref().is_some_and(|run| run.finished_at.is_none()) {
        let (username, _, domain, cookie_dir) =
            config::resolve_auth(globals, &cli::PasswordArgs::default(), toml)?;
        running = crate::auth::session_lock_held(&cookie_dir, &username, domain.as_str()).await?;
        if !running {
            // It may have finished since the first read.
            last = state.last_run().await?;
        }
    }
    let completeness = state.completeness().await?;
    let carried_over = state.list_imported().await?;
    // Only a file still there is left over; one the user removed is not.
    let directory = super::state_directory(toml, &state).await?;
    let (temporary, leftovers): (Vec<_>, Vec<_>) =
        crate::sync_core::upgrade::leftovers_on_disk(&state, directory.as_deref())
            .await?
            .into_iter()
            .partition(|leftover| leftover.temporary);
    let shared_folders =
        crate::sync_core::plan::shared_album_folders(&state, directory.as_deref()).await?;
    let config = status_config(globals, toml);
    let zones = state.zones().await?;

    println!("{}", backup_line(last.as_ref(), running, completeness));
    println!("  Scope: {}", scope_line(&state, &config, &zones).await?);
    println!("  {BACKUP_RECORD_BASIS}");
    if let Some(run) = &last {
        println!();
        match run.finished_at {
            None if running => {
                println!("Sync in progress:   started {}", local_time(run.started_at))
            }
            None => println!(
                "Last sync:           stopped before it finished (started {}); the next sync \
                 continues from there",
                local_time(run.started_at)
            ),
            Some(finished) => {
                println!("Last sync started:   {}", local_time(run.started_at));
                println!(
                    "Last sync finished:  {} ({}; {} downloaded, {} failed)",
                    local_time(finished),
                    run.outcome.as_deref().unwrap_or("unknown"),
                    run.downloaded,
                    run.failed
                );
            }
        }
    }
    println!();
    println!("Backup:");
    println!("  Saved:            {}", completeness.done);
    println!(
        "  Owed:             {}",
        noted(
            completeness.pending,
            "retried on its own: the next sync saves them"
        )
    );
    println!(
        "  Failed:           {}",
        noted(
            completeness.failed,
            "retried on its own: every sync at first, then up to once a day; see --failed"
        )
    );
    println!(
        "  Locally modified: {}",
        noted(
            completeness.modified,
            "needs you: kei keeps your changes. If a file is damaged rather than edited, \
             run `kei reconcile --inspect-path PATH`, then add `--confirm-damage` with the \
             fingerprint it prints; the next sync replaces it"
        )
    );
    print_held_copies(&state).await?;
    if !carried_over.is_empty() {
        println!(
            "  Carried over:     {} (saved before an upgrade or `kei reset state`; the next sync takes them over)",
            carried_over.len()
        );
    }
    if !leftovers.is_empty() {
        println!(
            "  Leftovers:        {} (saved before an upgrade or `kei reset state`, not taken over; \
             untracked, see --leftovers)",
            leftovers.len()
        );
    }
    if !temporary.is_empty() {
        println!(
            "  Temporary files:  {} (left by a metadata write kei was stopped during; check \
             them, then delete them, see --leftovers)",
            temporary.len()
        );
    }
    if let Ok(config) = &config
        && config.metadata.writes_anything()
    {
        let selected = selected_zones(config, &zones);
        let metadata = crate::sync_core::metadata::backlog(&state, selected).await?;
        println!();
        println!("Metadata:");
        println!(
            "  Owed:             {}",
            noted(metadata.owed, "retried on its own by the next sync")
        );
        println!(
            "  Refused:          {}",
            noted(
                metadata.refused,
                "needs you: kei cannot write metadata into these files as they are built; \
                 it tries again only after the file, its iCloud details, your [metadata] \
                 settings or kei itself change"
            )
        );
    }
    if !shared_folders.is_empty() {
        println!();
        println!("Albums sharing a folder (their copies are mixed; kei moves nothing):");
        for (folder, albums) in shared_folders.iter().take(LISTING_CAP) {
            println!("  {}: {albums} albums", folder.join("/"));
        }
        print_truncation_tail(shared_folders.len(), shared_folders.len().min(LISTING_CAP));
    }
    if !zones.is_empty() {
        println!();
        println!("Libraries:");
        for zone in &zones {
            let position = if zone.listed && zone.has_position {
                "caught up; the next sync reads only changes"
            } else if zone.has_position {
                "listing in progress; the next sync resumes it"
            } else {
                "the next sync lists the whole library"
            };
            println!("  {}: {position}", zone.zone);
        }
    }
    println!();
    println!("State Database: {}", location.current.display());

    let sections: [(bool, &str, &[FileState]); 3] = [
        (args.failed, "Failed copies:", &[FileState::Failed]),
        (
            args.pending,
            "Owed copies:",
            &[FileState::Pending, FileState::Adopt],
        ),
        (args.downloaded, "Saved copies:", &[FileState::Done]),
    ];
    for (wanted, heading, states) in sections {
        if !wanted {
            continue;
        }
        let mut files = state.list_files(states).await?;
        files.retain(|file| file.wanted);
        let mut lines: Vec<String> = files
            .iter()
            .map(|file| match &file.last_error {
                Some(error) if states.contains(&FileState::Failed) => {
                    format!("  {} - {error}", file.path)
                }
                _ => format!("  {}", file.path),
            })
            .collect();
        if states.contains(&FileState::Done) {
            lines.extend(
                carried_over
                    .iter()
                    .map(|copy| format!("  {} (carried over)", copy.path)),
            );
        }
        if lines.is_empty() {
            continue;
        }
        println!();
        println!("{heading}");
        for line in lines.iter().take(LISTING_CAP) {
            println!("{line}");
        }
        print_truncation_tail(lines.len(), lines.len().min(LISTING_CAP));
    }
    if args.leftovers && !leftovers.is_empty() {
        println!();
        println!(
            "Leftover files (kei saved these before an upgrade or `kei reset state` and no longer \
             tracks them. One can be the only copy of a photo, so check each file before you \
             delete it. `kei reset leftovers` dismisses this list):"
        );
        for leftover in leftovers.iter().take(LISTING_CAP) {
            println!("  {} ({} bytes)", leftover.path, leftover.size);
        }
        print_truncation_tail(leftovers.len(), leftovers.len().min(LISTING_CAP));
    }
    if args.leftovers && !temporary.is_empty() {
        println!();
        println!(
            "Temporary metadata files (left by a metadata write kei was stopped during. The \
             photo or the file changed since, so kei keeps them: they may hold an earlier \
             version of the photo. Check them, then delete them while kei is not running. \
             `kei reset leftovers` dismisses this list):"
        );
        for leftover in temporary.iter().take(LISTING_CAP) {
            println!("  {} ({} bytes)", leftover.path, leftover.size);
        }
        print_truncation_tail(temporary.len(), temporary.len().min(LISTING_CAP));
    }
    Ok(())
}

/// A run's time on this computer's clock, with the UTC offset so it can be
/// matched to the log, which is in UTC.
fn local_time(seconds: i64) -> String {
    crate::dates::Timestamp::from_second(seconds)
        .and_then(|time| {
            crate::dates::LocalTime::in_host_zone(time).render("%Y-%m-%d %H:%M:%S %:z")
        })
        .unwrap_or_else(|_| "unknown".to_owned())
}

/// One line saying whether the recorded backup is complete.
fn backup_line(
    last: Option<&crate::sync_core::state::RunRow>,
    running: bool,
    completeness: Completeness,
) -> String {
    let Some(last) = last else {
        return backup_record("no sync has completed yet");
    };
    if running {
        return backup_record("sync is currently in progress");
    }
    let mut reasons = Vec::new();
    match last.outcome.as_deref() {
        Some("complete") => {}
        Some("interrupted") => reasons.push("last sync was interrupted".to_owned()),
        Some(other) => reasons.push(format!("last sync status is {other}")),
        None => reasons.push("last sync stopped before it finished".to_owned()),
    }
    if completeness.failed > 0 {
        reasons.push(format!(
            "{} {}",
            count_phrase(completeness.failed, "failed copy", "failed copies"),
            remain_verb(completeness.failed)
        ));
    }
    if completeness.pending > 0 {
        reasons.push(format!(
            "{} {}",
            count_phrase(completeness.pending, "owed copy", "owed copies"),
            remain_verb(completeness.pending)
        ));
    }
    if completeness.needs_you > 0 {
        reasons.push(format!(
            "{} kept until you act while iCloud has a newer version or edit of {}",
            count_phrase(completeness.needs_you, "copy is", "copies are"),
            if completeness.needs_you == 1 {
                "it"
            } else {
                "them"
            }
        ));
    }
    if reasons.is_empty() {
        backup_record(
            "last sync completed and no copy is recorded as owed, failed or kept from an iCloud \
             update",
        )
    } else {
        backup_record(&reasons.join("; "))
    }
}

const BACKUP_RECORD_BASIS: &str = "Based on kei's records only. It does not check iCloud for photos kei has not seen, or check the files on disk (`kei verify --checksums` does that).";

fn backup_record(headline: &str) -> String {
    format!("Backup record: {headline}")
}

/// A count, with what happens to those copies when there are any.
fn noted(count: u64, note: &str) -> String {
    if count == 0 {
        count.to_string()
    } else {
        format!("{count} ({note})")
    }
}

/// The resolved config, when `kei status` has a config file to read the
/// selection from. The error says why the scope is unknown.
fn status_config(
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
) -> Result<config::Config, String> {
    let Some(toml) = toml else {
        return Err("no config file, so the selection is not known".to_owned());
    };
    config::Config::build(
        globals,
        &cli::PasswordArgs::default(),
        cli::SyncArgs::default(),
        Some(toml),
    )
    .map_err(|error| format!("the config could not be read: {error:#}"))
}

/// The recorded libraries the config selects now, as sync would resolve
/// them.
fn selected_zones(
    config: &config::Config,
    zones: &[crate::sync_core::state::ZoneRow],
) -> Vec<String> {
    zones
        .iter()
        .filter(|zone| config.filters.selection.libraries.selects_zone(&zone.zone))
        .map(|zone| zone.zone.clone())
        .collect()
}

/// Whether the selection covers the whole library, from the same owner the
/// sync summary and `report.json` use. Photos in an unselected Shared
/// Library are counted against the libraries the config selects, as sync
/// counts them; without a config nothing is counted.
async fn scope_line(
    state: &crate::sync_core::State,
    config: &Result<config::Config, String>,
    zones: &[crate::sync_core::state::ZoneRow],
) -> anyhow::Result<String> {
    Ok(match config {
        Ok(config) => {
            let unselected_shared = state
                .uncovered_stand_ins(selected_zones(config, zones))
                .await?
                .0;
            let known: Vec<String> = zones.iter().map(|zone| zone.zone.clone()).collect();
            config.backup_scope(unselected_shared, &known).to_string()
        }
        Err(why) => format!("unknown ({why})"),
    })
}

fn count_phrase(count: u64, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

const fn remain_verb(count: u64) -> &'static str {
    if count == 1 { "remains" } else { "remain" }
}

/// Copies kei kept as they are and will not replace or rewrite until the
/// user acts (#1048).
async fn print_held_copies(state: &crate::sync_core::State) -> anyhow::Result<()> {
    let held = state.held_copies().await?;
    if held.not_written_by_kei > 0 {
        println!(
            "  Not written by kei; needs you: {} (kept as they are; `kei import-existing` lets \
             kei update them)",
            held.not_written_by_kei
        );
    }
    if held.read_only > 0 {
        println!(
            "  Read-only; needs you: {} (kept as they are; kei updates them once they are writable)",
            held.read_only
        );
    }
    Ok(())
}
