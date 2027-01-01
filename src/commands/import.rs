//! `kei import-existing`: adopt local files already at the paths a sync
//! would plan, without downloading anything.

use crate::auth;
use crate::cli;
use crate::config;
use crate::download::filter::PathDerivationConfig;
use crate::output::println;
use crate::retry;
use crate::systemd::SystemdNotifier;

use crate::startup::{init_photos_service, resolve_libraries};

use super::{LISTING_CAP, print_truncation_tail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MatchScope {
    AdjacentDays,
    FullContent,
}

impl MatchScope {
    fn from_args(args: &cli::ImportArgs) -> Option<Self> {
        if args.match_content {
            Some(Self::FullContent)
        } else if args.match_adjacent_days {
            Some(Self::AdjacentDays)
        } else {
            None
        }
    }

    const fn flag(self) -> &'static str {
        match self {
            Self::AdjacentDays => "--match-adjacent-days",
            Self::FullContent => "--match-content",
        }
    }

    const fn location_label(self) -> &'static str {
        match self {
            Self::AdjacentDays => "adjacent or planned folders",
            Self::FullContent => "the download folder",
        }
    }
}

async fn run_match_pass(
    scope: MatchScope,
    state: &crate::sync_core::State,
    core: &crate::sync_core::CoreConfig,
    zones: &[String],
    dry_run: bool,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<crate::sync_core::content_match::MatchReport> {
    match scope {
        MatchScope::AdjacentDays => {
            crate::sync_core::adjacent::match_adjacent_days(state, core, zones, dry_run, cancel)
                .await
        }
        MatchScope::FullContent => {
            crate::sync_core::content_match::match_by_content(state, core, zones, dry_run, cancel)
                .await
        }
    }
}

pub(crate) async fn run_import_existing(
    args: cli::ImportArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let shutdown_token = crate::shutdown::install_signal_handler(
        SystemdNotifier::new(false),
        crate::personality::Mode::Off,
    )?;
    let path_config = build_import_path_config(toml)?;
    let directory = path_config.directory.to_path_buf();
    match tokio::fs::metadata(&directory).await {
        Ok(m) if m.is_dir() => {}
        Ok(_) => anyhow::bail!(
            "[download].directory is set to {}, which is not a folder. Set it to the folder that holds your photos.",
            directory.display()
        ),
        Err(e) => anyhow::bail!(
            "Could not open the download folder {} set in [download].directory: {e}. Check the path, then run import-existing again.",
            directory.display()
        ),
    }

    let match_scope = MatchScope::from_args(&args);
    if args.offline {
        let Some(scope) = match_scope else {
            anyhow::bail!("`--offline` requires `--match-adjacent-days` or `--match-content`.");
        };
        return run_import_offline(scope, args, globals, toml, path_config, shutdown_token).await;
    }

    let sources = config::resolve_password_sources(globals, &args.password, toml)?;
    let (username, password, domain, cookie_directory) =
        config::resolve_auth(globals, &args.password, toml)?;
    let location =
        crate::sync_core::access::Location::resolve(&cookie_directory, &username, domain.as_str())
            .await?;
    // Refuse another account's state before signing in.
    crate::sync_core::access::check_existing(
        &location,
        &crate::account::AccountOwner::configured(&username, domain.as_str()),
    )
    .await?;
    let password_provider = super::super::make_provider_from_auth(
        password,
        &sources,
        &username,
        &cookie_directory,
        domain.as_str(),
        input_mode,
    );
    let auth_result = auth::authenticate_in_input_mode(
        &cookie_directory,
        &username,
        &password_provider,
        domain.as_str(),
        None,
        None,
        None,
        input_mode,
    )
    .await?;
    let owner =
        crate::account::AccountOwner::authenticated(&username, domain.as_str(), &auth_result.data)?;
    let (shared_session, photos_service) = init_photos_service(
        auth_result,
        retry::RetryConfig::default(),
        crate::personality::Mode::Off,
    )
    .await?;
    let toml_filters = toml.and_then(|t| t.filters.as_ref());
    let library_source = crate::selection::SelectorSource::for_libraries(&args.libraries);
    let selection = config::resolve_selection(args.libraries.clone(), toml_filters)?;
    let libraries =
        resolve_libraries(&selection.libraries, library_source, &photos_service).await?;

    // A preview plans into a throwaway state file and transfers nothing.
    let scratch = args
        .dry_run
        .then(|| location.current.with_extension("preview.db"));
    if let Some(scratch) = &scratch {
        remove_scratch(scratch).await?;
    }
    let state = match &scratch {
        Some(scratch) => {
            // Preview against a copy of the current state, as sync's dry
            // run does, so only the changes since the last listing are read.
            // The real state is only read: what it records stays as it was.
            let copied =
                crate::sync_core::access::copy_unchanged(&location, &owner, scratch).await?;
            if !copied && location.legacy.exists() {
                crate::sync_core::upgrade::prepare(&location.legacy, scratch, &owner, &directory)
                    .await?;
            }
            crate::sync_core::State::open(scratch).await?
        }
        None => crate::sync_core::access::open_or_create(&location, &owner, &directory).await?,
    };
    let core = build_import_core_config(directory, path_config, &selection, args.dry_run);
    let client = shared_session.read().await.download_client().clone();
    let library_names: Vec<&str> = libraries
        .iter()
        .map(|library| library.zone_name())
        .collect();
    let unshortened_folders = find_unshortened_library_folders(&core, &library_names).await;
    warn_unshortened_library_folders(&core.directory, &unshortened_folders);
    let (report, granted) =
        match import_cycle(&state, &libraries, &core, &client, &shutdown_token).await {
            Ok(result) => result,
            Err(failure) => {
                cleanup_after_failure(state, scratch.as_deref()).await;
                return Err(failure);
            }
        };

    let selected_zones: Vec<String> = library_names
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    let matched = if let Some(scope) = match_scope {
        match run_match_pass(
            scope,
            &state,
            &core,
            &selected_zones,
            args.dry_run,
            &shutdown_token,
        )
        .await
        {
            Ok(result) => Some((scope, result)),
            Err(failure) => {
                cleanup_after_failure(state, scratch.as_deref()).await;
                return Err(failure);
            }
        }
    } else {
        None
    };

    let matched_paths =
        dry_run_matched_paths(args.dry_run, matched.as_ref().map(|(_, report)| report));
    let summary = match state
        .import_summary(selected_zones, matched_paths, UNMATCHED_SAMPLE_CAP)
        .await
    {
        Ok(summary) => summary,
        Err(failure) => {
            cleanup_after_failure(state, scratch.as_deref()).await;
            return Err(failure);
        }
    };
    if let Some(scratch) = &scratch {
        state.close().await?;
        remove_scratch(scratch).await?;
        if let Some((_, match_report)) = &matched {
            print_match_listings(&core.directory, match_report);
        }
        println!("Dry run: the state database was not changed.");
        println!("  Local files that match a photo: {}", summary.adopt);
        if let Some((scope, match_report)) = &matched {
            print_match_summary_lines(*scope, match_report, true);
        }
        println!("  Already recorded:               {}", summary.done);
        println!("{}", format_unmatched_line(&summary, true));
        print_import_diagnostics(&summary, SummaryMode::OnlineDryRun);
    } else {
        let adopted: u64 = report.zones.iter().map(|zone| zone.drain.adopted).sum();
        let extra_adopted = matched
            .as_ref()
            .map_or(0, |(_, report)| report.matched.len() as u64);
        println!("Adopted {adopted} existing local files.");
        if let Some((scope, match_report)) = &matched {
            println!(
                "Adopted {} verified local files from {} ({}).",
                match_report.matched.len(),
                scope.location_label(),
                crate::sync_stats::approximate_size(match_report.matched_bytes),
            );
            print_match_summary_lines(*scope, match_report, false);
        }
        if granted.copies > 0 {
            println!(
                "  Found by an earlier sync: {} (kei now updates these like its own downloads \
                 while they are unchanged; the next sync updates {} that were held back)",
                granted.copies, granted.released
            );
        }
        let total_adopted = adopted.saturating_add(extra_adopted);
        println!(
            "  Already recorded:              {}",
            summary
                .done
                .saturating_sub(usize::try_from(total_adopted).unwrap_or(usize::MAX))
        );
        println!("{}", format_unmatched_line(&summary, false));
        if report.completeness.failed > 0 {
            println!(
                "  Could not adopt:               {} (a different file is at the planned path)",
                report.completeness.failed
            );
        }
        print_import_diagnostics(&summary, SummaryMode::Apply);
    }
    if !unshortened_folders.is_empty() {
        println!();
        for mismatch in &unshortened_folders {
            println!("{}", format_unshortened_library_note(mismatch));
        }
    }
    Ok(())
}

/// Offline checksum-verified discovery and adoption against an existing state
/// database, without signing in to iCloud.
async fn run_import_offline(
    scope: MatchScope,
    args: cli::ImportArgs,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    path_config: PathDerivationConfig,
    shutdown_token: tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    let directory = path_config.directory.to_path_buf();
    let (username, _, domain, cookie_directory) =
        config::resolve_auth(globals, &cli::PasswordArgs::default(), toml)?;
    config::require_apple_id(&username)?;
    let location =
        crate::sync_core::access::Location::resolve(&cookie_directory, &username, domain.as_str())
            .await?;
    let owner = crate::account::AccountOwner::configured(&username, domain.as_str());
    let toml_filters = toml.and_then(|t| t.filters.as_ref());
    let selection = config::resolve_selection(args.libraries.clone(), toml_filters)?;

    let (_lock_guard, state) = if args.dry_run {
        let lock = crate::sync_core::access::AccountLock {
            cookie_dir: &cookie_directory,
            username: &username,
            realm: domain.as_str(),
        };
        let state =
            crate::sync_core::access::open_unlocked(&location, &owner, Some(&directory), lock)
                .await?;
        (None, state)
    } else {
        let guard = auth::session::SessionStateGuard::acquire(
            &cookie_directory,
            &username,
            domain.as_str(),
        )
        .await?;
        let state = crate::sync_core::access::open(&location, &owner, Some(&directory)).await?;
        (Some(guard), state)
    };
    let Some(state) = state else {
        anyhow::bail!(
            "No state database was found for this account. Run `kei import-existing` once without `--offline` first, then run it again with `{} --offline`.",
            scope.flag()
        );
    };

    let recorded_zones: Vec<String> = state
        .zones()
        .await?
        .into_iter()
        .map(|row| row.zone)
        .collect();
    for entry in &selection.libraries.named {
        let matched = recorded_zones.iter().any(|zone| {
            let truncated = crate::download::paths::truncate_library_zone(zone);
            crate::selection::library_entry_matches_zone(entry, zone, truncated)
        });
        if !matched {
            state.close().await?;
            anyhow::bail!(
                "Library \"{entry}\" is not recorded in the state database yet. Run `kei import-existing` without `--offline` first, or check `--library` and `[filters].libraries`."
            );
        }
    }
    let zones: Vec<String> = recorded_zones
        .into_iter()
        .filter(|zone| selection.libraries.selects_zone(zone))
        .collect();
    if zones.is_empty() {
        state.close().await?;
        anyhow::bail!(
            "No matching libraries are recorded in the state database yet. Run `kei import-existing` without `--offline` first, or check `--library` and `[filters].libraries`."
        );
    }

    let core = build_import_core_config(directory, path_config, &selection, args.dry_run);
    let match_report =
        match run_match_pass(scope, &state, &core, &zones, args.dry_run, &shutdown_token).await {
            Ok(report) => report,
            Err(failure) => {
                cleanup_after_failure(state, None).await;
                return Err(failure);
            }
        };

    let matched_paths = dry_run_matched_paths(args.dry_run, Some(&match_report));
    let summary = match state
        .import_summary(zones, matched_paths, UNMATCHED_SAMPLE_CAP)
        .await
    {
        Ok(summary) => summary,
        Err(failure) => {
            cleanup_after_failure(state, None).await;
            return Err(failure);
        }
    };
    state.close().await?;

    if args.dry_run {
        print_match_listings(&core.directory, &match_report);
        println!("Dry run: the state database was not changed.");
        print_match_summary_lines(scope, &match_report, true);
        println!("  Already recorded:               {}", summary.done);
        println!("{}", format_unmatched_line(&summary, true));
        print_import_diagnostics(&summary, SummaryMode::OfflineDryRun);
    } else {
        println!(
            "Adopted {} verified local files from {} ({}).",
            match_report.matched.len(),
            scope.location_label(),
            crate::sync_stats::approximate_size(match_report.matched_bytes),
        );
        print_match_summary_lines(scope, &match_report, false);
        println!(
            "  Already recorded:              {}",
            summary.done.saturating_sub(match_report.matched.len())
        );
        println!("{}", format_unmatched_line(&summary, false));
        print_import_diagnostics(&summary, SummaryMode::Apply);
    }
    Ok(())
}

/// Maximum number of unmatched planned paths printed in the `import-existing` summary.
const UNMATCHED_SAMPLE_CAP: usize = 20;

/// Which `import-existing` run is being summarized, so per-library counts and
/// hints match what the run actually checked and wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SummaryMode {
    /// Online `--dry-run`: exact-path `adopt` rows plus any verified match pass.
    OnlineDryRun,
    /// Offline `--dry-run`: only the verified match pass runs; any leftover
    /// `adopt` rows from an earlier interrupted run are not part of this pass.
    OfflineDryRun,
    /// Non-dry-run apply (online or offline): matches are already recorded as `done`.
    Apply,
}

fn dry_run_matched_paths(
    dry_run: bool,
    matched: Option<&crate::sync_core::content_match::MatchReport>,
) -> std::collections::HashSet<String> {
    if !dry_run {
        return std::collections::HashSet::new();
    }
    matched
        .map(|report| {
            report
                .matched
                .iter()
                .map(|item| item.planned.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn format_unmatched_line(
    summary: &crate::sync_core::state::ImportSummary,
    dry_run: bool,
) -> String {
    match (dry_run, summary.unmatched_breakdown.breakdown()) {
        (true, Some(breakdown)) => format!(
            "  Copies with no local file yet:  {} ({breakdown})",
            summary.unmatched
        ),
        (true, None) => format!("  Copies with no local file yet:  {}", summary.unmatched),
        (false, Some(breakdown)) => format!(
            "  Copies with no local file yet: {} ({breakdown}; run `kei sync` to download them)",
            summary.unmatched
        ),
        (false, None) => format!(
            "  Copies with no local file yet: {} (run `kei sync` to download them)",
            summary.unmatched
        ),
    }
}

fn format_import_diagnostics(
    summary: &crate::sync_core::state::ImportSummary,
    mode: SummaryMode,
) -> Vec<String> {
    let mut lines = Vec::new();
    if summary.libraries.len() > 1 {
        lines.push(String::new());
        lines.push("By library:".to_owned());
        for lib in &summary.libraries {
            match mode {
                SummaryMode::OnlineDryRun => {
                    let matched = lib.adopt + lib.matched_extra;
                    lines.push(format!(
                        "  {}: {matched} matched, {} already recorded, {} unmatched",
                        lib.zone, lib.done, lib.unmatched
                    ));
                }
                SummaryMode::OfflineDryRun => {
                    lines.push(format!(
                        "  {}: {} matched, {} already recorded, {} unmatched",
                        lib.zone, lib.matched_extra, lib.done, lib.unmatched
                    ));
                }
                SummaryMode::Apply => {
                    lines.push(format!(
                        "  {}: {} recorded, {} unmatched",
                        lib.zone, lib.done, lib.unmatched
                    ));
                }
            }
        }
    }
    if !summary.unmatched_samples.is_empty() {
        lines.push(String::new());
        let truncated = summary.unmatched > summary.unmatched_samples.len();
        if truncated {
            lines.push(format!(
                "Sample unmatched planned paths (showing {} of {}):",
                summary.unmatched_samples.len(),
                summary.unmatched
            ));
        } else {
            lines.push(format!(
                "Unmatched planned paths ({}):",
                summary.unmatched_samples.len()
            ));
        }
        for sample in &summary.unmatched_samples {
            lines.push(format!(
                "  {} ({}, {})",
                sample.path,
                sample.kind.singular(),
                crate::sync_stats::approximate_size(sample.size)
            ));
        }
        if truncated && mode == SummaryMode::Apply {
            lines.push("  Run `kei manifest` to list every copy.".to_owned());
        }
    }
    lines
}

fn print_import_diagnostics(summary: &crate::sync_core::state::ImportSummary, mode: SummaryMode) {
    for line in format_import_diagnostics(summary, mode) {
        if line.is_empty() {
            println!();
        } else {
            println!("{line}");
        }
    }
}

fn build_import_core_config(
    directory: std::path::PathBuf,
    paths: PathDerivationConfig,
    selection: &crate::selection::Selection,
    dry_run: bool,
) -> crate::sync_core::CoreConfig {
    crate::sync_core::CoreConfig {
        directory,
        paths,
        albums: selection.albums.clone(),
        smart_folders: selection.smart_folders.clone(),
        unfiled: selection.unfiled,
        temp_suffix: ".kei-part".to_owned(),
        concurrency: 4,
        retry: retry::RetryConfig::default(),
        transfer: if dry_run {
            crate::sync_core::Transfer::None
        } else {
            crate::sync_core::Transfer::AdoptOnly
        },
        bandwidth: None,
        metadata: None,
        refresh_metadata: false,
        min_free_bytes: crate::disk_space::MIN_FREE_BYTES,
        personality: crate::personality::Mode::Off,
    }
}

async fn cleanup_after_failure(state: crate::sync_core::State, scratch: Option<&std::path::Path>) {
    if let Err(error) = state.close().await {
        tracing::warn!(error = %format!("{error:#}"), "Could not close the state database after import-existing failed; its error follows");
    }
    if let Some(scratch) = scratch
        && let Err(error) = remove_scratch(scratch).await
    {
        tracing::warn!(error = %format!("{error:#}"), "Could not delete the temporary state database copy made for --dry-run; the next dry run removes it");
    }
}

fn print_match_listings(
    directory: &std::path::Path,
    report: &crate::sync_core::content_match::MatchReport,
) {
    for item in report.matched.iter().take(LISTING_CAP) {
        println!(
            "MATCH: {} (expected {})",
            directory.join(&item.candidate).display(),
            item.planned
        );
    }
    print_truncation_tail(report.matched.len(), report.matched.len().min(LISTING_CAP));
    for item in report.ambiguous.iter().take(LISTING_CAP) {
        let paths: Vec<String> = item
            .candidates
            .iter()
            .map(|candidate| directory.join(candidate).display().to_string())
            .collect();
        println!(
            "AMBIGUOUS: {} matches multiple local files: {}",
            item.planned,
            paths.join(", ")
        );
    }
    print_truncation_tail(
        report.ambiguous.len(),
        report.ambiguous.len().min(LISTING_CAP),
    );
}

fn print_match_summary_lines(
    scope: MatchScope,
    report: &crate::sync_core::content_match::MatchReport,
    dry_run: bool,
) {
    if dry_run {
        match scope {
            MatchScope::AdjacentDays => println!(
                "  Verified matches in adjacent or planned folders: {} ({})",
                report.matched.len(),
                crate::sync_stats::approximate_size(report.matched_bytes),
            ),
            MatchScope::FullContent => println!(
                "  Verified matches in the download folder:         {} ({})",
                report.matched.len(),
                crate::sync_stats::approximate_size(report.matched_bytes),
            ),
        }
    }
    if report.extra_copies > 0 {
        println!(
            "  Extra copies of matched files (left pending):    {}",
            report.extra_copies
        );
    }
    if !report.ambiguous.is_empty() {
        println!(
            "  Ambiguous (multiple matching local files):       {} (left pending)",
            report.ambiguous.len()
        );
    }
    if report.mismatched > 0 {
        println!(
            "  Same size, different contents:                   {} (left pending)",
            report.mismatched
        );
    }
    if report.unverifiable > 0 {
        println!(
            "  Could not verify checksum format:                {} (left pending)",
            report.unverifiable
        );
    }
    if report.already_tracked > 0 {
        println!(
            "  Same-size files already recorded elsewhere:      {}",
            report.already_tracked
        );
    }
    if report.unreadable > 0 {
        println!(
            "  Could not check local file or folder:            {}",
            report.unreadable
        );
    }
    if report.interrupted {
        if dry_run {
            println!("  Stopped early; the state database was not changed.");
        } else {
            println!(
                "  Stopped early; completed matches stay saved. Run the command again to finish."
            );
        }
    }
}

/// One import-existing cycle over `libraries`: adopt files at their planned
/// paths, refuse a stopped cycle, an incomplete listing or an empty library,
/// then, unless
/// `core` transfers nothing (a preview), hand kei the selected files an
/// earlier sync found in place on its own (#1048). Files adopted now are
/// kei's already.
pub(crate) async fn import_cycle(
    state: &crate::sync_core::State,
    libraries: &[crate::icloud::photos::PhotoLibrary],
    core: &crate::sync_core::CoreConfig,
    client: &reqwest::Client,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<(
    crate::sync_core::CycleReport,
    crate::sync_core::state::Granted,
)> {
    let report = crate::sync_core::run_cycle(state, libraries, core, client, cancel).await?;
    if let Some(problem) = &report.stopped {
        anyhow::bail!("{problem}");
    }
    if let Some(zone) = report.zones.iter().find(|zone| !zone.listed_to_end()) {
        anyhow::bail!(
            "Could not list the {} library completely{}; nothing was adopted from the part not listed. Run `kei import-existing` again.",
            zone.zone,
            zone.error
                .as_deref()
                .map(|error| format!(": {error}"))
                .unwrap_or_default()
        );
    }
    let listed = state.asset_count().await?;
    anyhow::ensure!(
        listed > 0,
        "iCloud returned no photos for the selected libraries. This is often temporary, so try again later. If the libraries really are empty, there is nothing to import; use `kei sync` instead."
    );
    let granted = if core.transfer == crate::sync_core::Transfer::AdoptOnly {
        let zones = report.zones.iter().map(|zone| zone.zone.clone()).collect();
        state.grant_replacement(zones).await?
    } else {
        crate::sync_core::state::Granted::default()
    };
    Ok((report, granted))
}

/// Remove a preview's scratch state file and its SQLite companions.
async fn remove_scratch(path: &std::path::Path) -> anyhow::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match tokio::fs::remove_file(std::path::PathBuf::from(name)).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

/// A selected Shared Library whose full-name folder is present in the download
/// folder while kei's shortened `{library}` folder is missing.
#[derive(Debug, PartialEq, Eq)]
struct UnshortenedLibraryFolder {
    found: String,
    expected: String,
}

fn template_uses_library(template: &str) -> bool {
    crate::download::paths::strip_python_wrapper(template)
        .contains(crate::download::paths::TOKEN_LIBRARY)
}

fn active_templates_use_library(core: &crate::sync_core::CoreConfig) -> bool {
    (core.unfiled && template_uses_library(&core.paths.folder_structure))
        || (!matches!(core.albums, crate::selection::AlbumSelector::None)
            && template_uses_library(&core.paths.folder_structure_albums))
        || (!matches!(
            core.smart_folders,
            crate::selection::SmartFolderSelector::None
        ) && template_uses_library(&core.paths.folder_structure_smart_folders))
}

/// Find selected Shared Libraries that have a full-UUID folder directly under
/// `core.directory` (as `icloudpd` writes) without kei's shortened `{library}`
/// folder. Returns nothing when no active template expands `{library}`.
async fn find_unshortened_library_folders(
    core: &crate::sync_core::CoreConfig,
    library_names: &[&str],
) -> Vec<UnshortenedLibraryFolder> {
    if !active_templates_use_library(core) {
        return Vec::new();
    }
    let mut mismatches = Vec::new();
    for &full_name in library_names {
        let short_name = crate::download::paths::truncate_library_zone(full_name);
        if short_name == full_name {
            continue;
        }
        let expected = crate::download::paths::sanitize_path_component(short_name);
        let found = crate::download::paths::sanitize_path_component(full_name);
        if expected == found {
            continue;
        }
        let expected_exists = tokio::fs::metadata(core.directory.join(&expected))
            .await
            .is_ok_and(|meta| meta.is_dir());
        if expected_exists {
            continue;
        }
        let found_exists = tokio::fs::metadata(core.directory.join(&found))
            .await
            .is_ok_and(|meta| meta.is_dir());
        if found_exists {
            mismatches.push(UnshortenedLibraryFolder { found, expected });
        }
    }
    mismatches
}

fn format_unshortened_library_note(mismatch: &UnshortenedLibraryFolder) -> String {
    format!(
        "Note: found `{}` in the download folder, but kei looks for `{}` when expanding `{{library}}`. Rename that folder or mount it at `{}` in Docker (do not use a symlink inside the download folder), then run `kei import-existing` again.",
        mismatch.found, mismatch.expected, mismatch.expected
    )
}

fn warn_unshortened_library_folders(
    directory: &std::path::Path,
    mismatches: &[UnshortenedLibraryFolder],
) {
    for mismatch in mismatches {
        tracing::warn!(
            directory = %directory.display(),
            found = %mismatch.found,
            expected = %mismatch.expected,
            "Found folder `{}` in the download folder, but kei looks for `{}` when expanding `{{library}}`. \
             Photos in that Shared Library will not match under the longer name. \
             kei continues this import anyway; press Ctrl-C to stop, then rename the folder to `{}` or mount it there in Docker (do not use a symlink inside the download folder).",
            mismatch.found,
            mismatch.expected,
            mismatch.expected
        );
    }
}

/// Resolve import-existing path/filter settings from TOML.
///
/// Persistent path/media/photo settings are shared with sync through the TOML
/// config. Pipeline-only download settings stay out of this type entirely.
fn build_import_path_config(
    toml: Option<&config::TomlConfig>,
) -> anyhow::Result<PathDerivationConfig> {
    let toml_dl = toml.and_then(|t| t.download.as_ref());

    let directory_str = toml_dl
        .and_then(|d| d.directory.clone())
        .unwrap_or_default();
    if directory_str.is_empty() {
        anyhow::bail!(crate::upgrade_hints::with_stale_env_hint(String::from(
            "Set [download].directory in the config file before running import-existing.",
        )));
    }
    let directory_path = config::expand_tilde(&directory_str);
    config::validate_download_dir(&directory_path)?;
    let directory: std::sync::Arc<std::path::Path> = std::sync::Arc::from(directory_path.as_path());

    let path_fields = config::resolve_path_derivation_fields(toml)?;
    let media = config::resolve_media_selection(toml.and_then(|t| t.filters.as_ref()))?;

    let config = PathDerivationConfig::from_path_fields(directory, path_fields, media);
    Ok(config)
}

#[cfg(test)]
mod build_config_tests {
    //! Unit tests for [`build_import_path_config`] -- the
    //! TOML > default resolution chain for import-existing's path-derivation
    //! settings. Each new TOML field consumed by import-existing needs a row
    //! in this test mod or the resolver is unverified.
    //!
    //! Construction of `ImportArgs` happens through `Cli::try_parse_from`
    //! (rather than struct literals) so a regression that reorders
    //! `or_else` arms or flips a default reaches us through the same
    //! parse path that production uses.
    use super::build_import_path_config;
    use crate::config::{Config, GlobalArgs, TomlConfig};
    use crate::types::{FileMatchPolicy, LivePhotoMode, LivePhotoMovFilenamePolicy};

    fn toml_with_download(body: &str) -> TomlConfig {
        toml::from_str(&format!(
            r#"
            [download]
            directory = "/photos"

            {body}
            "#
        ))
        .expect("parse TOML")
    }

    /// TOML is the only durable import path/photo source in v0.20. This pins
    /// every field that import-existing needs to stay aligned with sync.
    #[test]
    fn build_import_path_config_uses_toml_path_photo_and_media_settings() {
        let toml = toml_with_download(
            r#"
            folder_structure = "%Y/%m"

            [photos]
            file_match_policy = "name-id7"
            live_photo_mov_filename_policy = "original"
            keep_unicode_in_filenames = true

            [filters]
            exclude = ["videos", "live-photo-stills"]
            "#,
        );

        let cfg = build_import_path_config(Some(&toml)).unwrap();

        assert_eq!(cfg.folder_structure, "%Y/%m");
        assert_eq!(cfg.file_match_policy, FileMatchPolicy::NameId7);
        assert_eq!(cfg.live_photo_mode, LivePhotoMode::VideoOnly);
        assert_eq!(
            cfg.live_photo_mov_filename_policy,
            LivePhotoMovFilenamePolicy::Original
        );
        assert!(cfg.keep_unicode_in_filenames);
        assert!(cfg.media.photos);
        assert!(!cfg.media.videos);
        assert!(cfg.media.live_photos);
    }

    /// Import refuses a folder template that sync refuses, so it never looks
    /// for files where sync would not put them.
    #[test]
    fn build_import_path_config_rejects_templates_sync_rejects() {
        let toml = toml_with_download(r#"folder_structure = "{album}/%Y""#);
        let err = build_import_path_config(Some(&toml)).expect_err("album token in base template");
        assert!(format!("{err:#}").contains("folder_structure"), "{err:#}");
    }

    #[test]
    fn sync_and_import_reject_system_directory_with_same_message() {
        use crate::cli::SyncArgs;

        let toml: TomlConfig = toml::from_str(
            r#"
            [download]
            directory = "/etc"
            "#,
        )
        .unwrap();
        let import_err =
            build_import_path_config(Some(&toml)).expect_err("import: system dir must reject");

        let sync = SyncArgs::default();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: Some("u@example.com".to_string()),
            domain: None,
            data_dir: None,
        };
        let sync_err = Config::build(
            &globals,
            &crate::cli::PasswordArgs::default(),
            sync,
            Some(&toml),
        )
        .expect_err("sync: system dir must reject");

        let import_msg = format!("{import_err:#}");
        let sync_msg = format!("{sync_err:#}");
        for (label, msg) in [("import", &import_msg), ("sync", &sync_msg)] {
            assert!(
                msg.contains("kei will not save photos into the system folder")
                    && msg.contains("/etc"),
                "{label} must name the rejection and the path; got: {msg}"
            );
        }
    }
}

#[cfg(test)]
mod library_folder_tests {
    use super::{
        UnshortenedLibraryFolder, build_import_path_config, find_unshortened_library_folders,
        format_unshortened_library_note, warn_unshortened_library_folders,
    };
    use crate::config::TomlConfig;
    use crate::selection::{AlbumSelector, SmartFolderSelector};
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    const FULL_SHARED: &str = "SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890";
    const SHORT_SHARED: &str = "SharedSync-A1B2C3D4";

    fn core_for(
        dir: &Path,
        body: &str,
        albums: AlbumSelector,
        smart_folders: SmartFolderSelector,
        unfiled: bool,
    ) -> crate::sync_core::CoreConfig {
        let toml: TomlConfig = toml::from_str(&format!(
            "[download]\ndirectory = {:?}\n{body}\n",
            dir.to_string_lossy()
        ))
        .expect("parse TOML");
        let paths = build_import_path_config(Some(&toml)).expect("build import path config");
        crate::sync_core::CoreConfig {
            directory: dir.to_path_buf(),
            paths,
            albums,
            smart_folders,
            unfiled,
            temp_suffix: ".kei-part".to_owned(),
            concurrency: 4,
            retry: crate::retry::RetryConfig::default(),
            transfer: crate::sync_core::Transfer::None,
            bandwidth: None,
            metadata: None,
            refresh_metadata: false,
            min_free_bytes: crate::disk_space::MIN_FREE_BYTES,
            personality: crate::personality::Mode::Off,
        }
    }

    #[tokio::test]
    async fn detects_full_uuid_shared_folder_when_shortened_folder_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("PrimarySync")).unwrap();
        std::fs::create_dir(dir.path().join(FULL_SHARED)).unwrap();

        let core = core_for(
            dir.path(),
            r#"folder_structure = "{library}/%Y/%m/%d""#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );

        let found = find_unshortened_library_folders(&core, &["PrimarySync", FULL_SHARED]).await;
        assert_eq!(
            found,
            vec![UnshortenedLibraryFolder {
                found: FULL_SHARED.to_owned(),
                expected: SHORT_SHARED.to_owned(),
            }]
        );
    }

    #[tokio::test]
    async fn silent_when_shortened_folder_exists_or_full_folder_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FULL_SHARED)).unwrap();
        std::fs::create_dir(dir.path().join(SHORT_SHARED)).unwrap();

        let core = core_for(
            dir.path(),
            r#"folder_structure = "{library}/%Y/%m/%d""#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );
        assert!(
            find_unshortened_library_folders(&core, &["PrimarySync", FULL_SHARED])
                .await
                .is_empty()
        );

        let file_dir = tempfile::tempdir().unwrap();
        std::fs::write(file_dir.path().join(FULL_SHARED), b"not a folder").unwrap();
        let file_core = core_for(
            file_dir.path(),
            r#"folder_structure = "{library}/%Y/%m/%d""#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );
        assert!(
            find_unshortened_library_folders(&file_core, &[FULL_SHARED])
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn checks_only_active_templates_that_use_library_token() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FULL_SHARED)).unwrap();

        // `{library}` only appears in `folder_structure_albums`, but albums are disabled.
        let inactive = core_for(
            dir.path(),
            r#"
            folder_structure = "%Y/%m/%d"
            folder_structure_albums = "{library}/{album}"
            "#,
            AlbumSelector::None,
            SmartFolderSelector::None,
            true,
        );
        assert!(
            find_unshortened_library_folders(&inactive, &[FULL_SHARED])
                .await
                .is_empty()
        );

        // Enabling albums activates `folder_structure_albums`.
        let albums_active = core_for(
            dir.path(),
            r#"
            folder_structure = "%Y/%m/%d"
            folder_structure_albums = "{library}/{album}"
            "#,
            AlbumSelector::default(),
            SmartFolderSelector::None,
            false,
        );
        assert_eq!(
            find_unshortened_library_folders(&albums_active, &[FULL_SHARED])
                .await
                .len(),
            1
        );

        // Smart folders template with `{library}` activates when smart folders are selected.
        let smart_active = core_for(
            dir.path(),
            r#"
            folder_structure = "%Y/%m/%d"
            folder_structure_smart_folders = "{library}/{smart-folder}"
            "#,
            AlbumSelector::None,
            SmartFolderSelector::All {
                include_sensitive: false,
                excluded: Default::default(),
            },
            false,
        );
        assert_eq!(
            find_unshortened_library_folders(&smart_active, &[FULL_SHARED])
                .await
                .len(),
            1
        );
    }

    #[test]
    fn warning_and_summary_note_name_both_folders_and_stay_in_plain_language() {
        #[derive(Clone)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        struct GuardWriter(Arc<Mutex<Vec<u8>>>);

        impl std::io::Write for GuardWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
            type Writer = GuardWriter;
            fn make_writer(&'a self) -> Self::Writer {
                GuardWriter(Arc::clone(&self.0))
            }
        }

        let mismatch = UnshortenedLibraryFolder {
            found: FULL_SHARED.to_owned(),
            expected: SHORT_SHARED.to_owned(),
        };

        let buf = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Capture(Arc::clone(&buf)))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            warn_unshortened_library_folders(Path::new("/photos"), std::slice::from_ref(&mismatch));
        });
        let logged = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        assert!(logged.contains(FULL_SHARED), "{logged}");
        assert!(logged.contains(SHORT_SHARED), "{logged}");
        assert!(logged.contains("{library}"), "{logged}");
        assert!(logged.contains("symlink"), "{logged}");
        assert!(!logged.contains("zone"), "{logged}");

        let note = format_unshortened_library_note(&mismatch);
        assert!(note.contains(FULL_SHARED), "{note}");
        assert!(note.contains(SHORT_SHARED), "{note}");
        assert!(note.contains("{library}"), "{note}");
        assert!(note.contains("kei import-existing"), "{note}");
    }
}

#[cfg(test)]
mod adjacent_offline_tests {
    use super::run_import_existing;
    use crate::cli::{Cli, Command};
    use crate::config::{GlobalArgs, TomlConfig};
    use crate::icloud::photos::feed::Observation;
    use crate::sync_core::state::WantedFile;
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn offline_requires_match_flag_and_match_flags_are_mutually_exclusive() {
        let err = Cli::try_parse_from(["kei", "import-existing", "--offline"])
            .expect_err("--offline without a match flag must fail");
        let msg = err.to_string();
        assert!(
            msg.contains("--match-adjacent-days") && msg.contains("--match-content"),
            "{msg}"
        );

        let conflict = Cli::try_parse_from([
            "kei",
            "import-existing",
            "--match-adjacent-days",
            "--match-content",
        ])
        .expect_err("--match-adjacent-days and --match-content must conflict");
        assert!(
            conflict.to_string().contains("--match-adjacent-days")
                || conflict.to_string().contains("--match-content"),
            "{conflict}"
        );

        let adj = Cli::try_parse_from([
            "kei",
            "import-existing",
            "--match-adjacent-days",
            "--offline",
            "--dry-run",
        ])
        .expect("parse --match-adjacent-days --offline --dry-run");
        match adj.command {
            Command::ImportExisting(args) => {
                assert!(args.match_adjacent_days);
                assert!(!args.match_content);
                assert!(args.offline);
                assert!(args.dry_run);
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let content = Cli::try_parse_from([
            "kei",
            "import-existing",
            "--match-content",
            "--offline",
            "--dry-run",
        ])
        .expect("parse --match-content --offline --dry-run");
        match content.command {
            Command::ImportExisting(args) => {
                assert!(!args.match_adjacent_days);
                assert!(args.match_content);
                assert!(args.offline);
                assert!(args.dry_run);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[tokio::test]
    async fn offline_adjacent_refuses_missing_state_and_adopts_from_existing_state() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let toml: TomlConfig = toml::from_str(&format!(
            r#"
            [auth]
            username = "user@example.com"

            [download]
            directory = {:?}
            folder_structure = "%Y/%m/%d"
            "#,
            photos.to_string_lossy()
        ))
        .unwrap();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: None,
            domain: None,
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
        };

        let parse_args = |extra: &[&str]| {
            let mut argv = vec![
                "kei",
                "import-existing",
                "--match-adjacent-days",
                "--offline",
            ];
            argv.extend_from_slice(extra);
            match Cli::try_parse_from(argv).unwrap().command {
                Command::ImportExisting(args) => args,
                other => panic!("unexpected command: {other:?}"),
            }
        };

        // Without any state database yet, --offline refuses cleanly.
        let missing_err = run_import_existing(
            parse_args(&["--dry-run"]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("offline without state must fail");
        assert!(
            format!("{missing_err:#}").contains("No state database"),
            "{missing_err:#}"
        );

        // Seed an account-bound state database with one pending copy whose
        // verified bytes sit at +1 day (2023/11/15/IMG_0001.JPG).
        let location =
            crate::sync_core::access::Location::resolve(&data_dir, "user@example.com", "com")
                .await
                .unwrap();
        let owner = crate::account::AccountOwner::configured("user@example.com", "com");
        let state = crate::sync_core::access::open_or_create(&location, &owner, &photos)
            .await
            .unwrap();
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
        bytes.extend_from_slice(b"offline-adjacent-photo");
        let checksum = crate::download::file::icloud_checksum_for_tests(&bytes);
        let master_body = json!({
            "recordName": "M1",
            "fields": {
                "filenameEnc": {"value": "IMG_0001.JPG"},
                "itemType": {"value": "public.jpeg"},
                "resOriginalFileType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {"size": bytes.len(), "fileChecksum": checksum}},
            }
        })
        .to_string();
        let asset_body = json!({
            "recordName": "A1",
            "fields": {
                "masterRef": {"value": {"recordName": "M1"}},
                "assetDate": {"value": 1_700_013_600_000.0_f64},
                "timeZoneOffset": {"value": -5 * 3600},
            }
        })
        .to_string();
        state
            .commit_page(
                "PrimarySync",
                vec![
                    Observation::Master {
                        name: "M1".into(),
                        body: master_body,
                    },
                    Observation::Asset {
                        name: "A1".into(),
                        master: Some("M1".into()),
                        body: asset_body,
                        deleted: false,
                        hidden: false,
                        sparse: None,
                    },
                ],
                "tok1".into(),
                true,
            )
            .await
            .unwrap();
        state
            .apply_plan(
                "PrimarySync",
                "A1",
                vec![WantedFile {
                    rendition: "original".into(),
                    album: String::new(),
                    slot: String::new(),
                    row: None,
                    path: "2023/11/14/IMG_0001.JPG".into(),
                    size: bytes.len() as u64,
                    checksum: checksum.clone(),
                    adopt: false,
                    missing: false,
                    imported: None,
                    kept: false,
                }],
            )
            .await
            .unwrap();
        state.close().await.unwrap();

        std::fs::create_dir_all(photos.join("2023/11/15")).unwrap();
        std::fs::write(photos.join("2023/11/15/IMG_0001.JPG"), &bytes).unwrap();

        // Dry run succeeds without signing in and leaves state unchanged.
        run_import_existing(
            parse_args(&["--dry-run"]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .unwrap();
        let reopened = crate::sync_core::State::open(&location.current)
            .await
            .unwrap();
        assert!(
            reopened
                .file_at("2023/11/14/IMG_0001.JPG")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            reopened
                .file_at("2023/11/15/IMG_0001.JPG")
                .await
                .unwrap()
                .is_none()
        );
        reopened.close().await.unwrap();

        // While another run holds the account lock, non-dry-run offline refuses.
        let lock =
            crate::auth::session::SessionStateGuard::acquire(&data_dir, "user@example.com", "com")
                .await
                .unwrap();
        run_import_existing(
            parse_args(&[]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("offline apply must refuse while another kei holds the account lock");
        drop(lock);

        // Once unlocked, offline apply adopts the verified adjacent-day file.
        run_import_existing(
            parse_args(&[]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .unwrap();
        let verified = crate::sync_core::State::open(&location.current)
            .await
            .unwrap();
        let row = verified
            .file_at("2023/11/15/IMG_0001.JPG")
            .await
            .unwrap()
            .expect("adopted at existing adjacent-day path");
        assert_eq!(row.state, crate::sync_core::state::FileState::Done);
        assert!(row.may_replace);
        verified.close().await.unwrap();
    }

    #[tokio::test]
    async fn offline_adjacent_rejects_unknown_named_library_and_changed_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        let other_photos = tmp.path().join("other-photos");
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::create_dir_all(&other_photos).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let globals = GlobalArgs {
            config_source: Default::default(),
            username: None,
            domain: None,
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
        };

        let location =
            crate::sync_core::access::Location::resolve(&data_dir, "user@example.com", "com")
                .await
                .unwrap();
        let owner = crate::account::AccountOwner::configured("user@example.com", "com");
        let state = crate::sync_core::access::open_or_create(&location, &owner, &photos)
            .await
            .unwrap();
        state
            .set_kv("download_directory", &photos.to_string_lossy())
            .await
            .unwrap();
        state
            .commit_page("PrimarySync", Vec::new(), "tok1".into(), true)
            .await
            .unwrap();
        state.close().await.unwrap();

        let make_toml = |dir: &std::path::Path| -> TomlConfig {
            toml::from_str(&format!(
                r#"
                [auth]
                username = "user@example.com"

                [download]
                directory = {:?}
                folder_structure = "%Y/%m/%d"
                "#,
                dir.to_string_lossy()
            ))
            .unwrap()
        };
        let parse_args = |extra: &[&str]| {
            let mut argv = vec![
                "kei",
                "import-existing",
                "--match-adjacent-days",
                "--offline",
                "--dry-run",
            ];
            argv.extend_from_slice(extra);
            match Cli::try_parse_from(argv).unwrap().command {
                Command::ImportExisting(args) => args,
                other => panic!("unexpected command: {other:?}"),
            }
        };

        // Named --library not in state must fail even when PrimarySync is also requested.
        let lib_err = run_import_existing(
            parse_args(&["--library", "primary", "--library", "SharedSync-TYPO"]),
            &globals,
            Some(&make_toml(&photos)),
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("unknown named library must fail offline");
        assert!(
            format!("{lib_err:#}").contains("SharedSync-TYPO"),
            "{lib_err:#}"
        );

        // Changed [download].directory must fail offline and name both folders.
        let dir_err = run_import_existing(
            parse_args(&[]),
            &globals,
            Some(&make_toml(&other_photos)),
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("changed download folder must fail offline");
        let dir_msg = format!("{dir_err:#}");
        assert!(
            dir_msg.contains(&photos.display().to_string())
                && dir_msg.contains(&other_photos.display().to_string()),
            "{dir_msg}"
        );
    }

    #[tokio::test]
    async fn offline_content_refuses_missing_state_and_adopts_renamed_file_from_existing_state() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("photos");
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&photos).unwrap();
        std::fs::create_dir_all(&data_dir).unwrap();

        let toml: TomlConfig = toml::from_str(&format!(
            r#"
            [auth]
            username = "user@example.com"

            [download]
            directory = {:?}
            folder_structure = "%Y/%m/%d"
            "#,
            photos.to_string_lossy()
        ))
        .unwrap();
        let globals = GlobalArgs {
            config_source: Default::default(),
            username: None,
            domain: None,
            data_dir: Some(data_dir.to_string_lossy().into_owned()),
        };

        let parse_args = |extra: &[&str]| {
            let mut argv = vec!["kei", "import-existing", "--match-content", "--offline"];
            argv.extend_from_slice(extra);
            match Cli::try_parse_from(argv).unwrap().command {
                Command::ImportExisting(args) => args,
                other => panic!("unexpected command: {other:?}"),
            }
        };

        // Without any state database yet, --match-content --offline refuses cleanly
        // and names `--match-content` in the guidance.
        let missing_err = run_import_existing(
            parse_args(&["--dry-run"]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("offline without state must fail");
        let missing_msg = format!("{missing_err:#}");
        assert!(
            missing_msg.contains("No state database") && missing_msg.contains("--match-content"),
            "{missing_msg}"
        );

        let location =
            crate::sync_core::access::Location::resolve(&data_dir, "user@example.com", "com")
                .await
                .unwrap();
        let owner = crate::account::AccountOwner::configured("user@example.com", "com");
        let state = crate::sync_core::access::open_or_create(&location, &owner, &photos)
            .await
            .unwrap();
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0];
        bytes.extend_from_slice(b"offline-content-photo");
        let checksum = crate::download::file::icloud_checksum_for_tests(&bytes);
        let master_body = json!({
            "recordName": "M1",
            "fields": {
                "filenameEnc": {"value": "IMG_0001.JPG"},
                "itemType": {"value": "public.jpeg"},
                "resOriginalFileType": {"value": "public.jpeg"},
                "resOriginalRes": {"value": {"size": bytes.len(), "fileChecksum": checksum}},
            }
        })
        .to_string();
        let asset_body = json!({
            "recordName": "A1",
            "fields": {
                "masterRef": {"value": {"recordName": "M1"}},
                "assetDate": {"value": 1_700_013_600_000.0_f64},
            }
        })
        .to_string();
        state
            .commit_page(
                "PrimarySync",
                vec![
                    Observation::Master {
                        name: "M1".into(),
                        body: master_body,
                    },
                    Observation::Asset {
                        name: "A1".into(),
                        master: Some("M1".into()),
                        body: asset_body,
                        deleted: false,
                        hidden: false,
                        sparse: None,
                    },
                ],
                "tok1".into(),
                true,
            )
            .await
            .unwrap();
        state
            .apply_plan(
                "PrimarySync",
                "A1",
                vec![WantedFile {
                    rendition: "original".into(),
                    album: String::new(),
                    slot: String::new(),
                    row: None,
                    path: "2023/11/14/IMG_0001.JPG".into(),
                    size: bytes.len() as u64,
                    checksum: checksum.clone(),
                    adopt: false,
                    missing: false,
                    imported: None,
                    kept: false,
                }],
            )
            .await
            .unwrap();
        state.close().await.unwrap();

        // Put the verified bytes in an arbitrary renamed folder.
        std::fs::create_dir_all(photos.join("reorganized/summer")).unwrap();
        std::fs::write(photos.join("reorganized/summer/renamed.jpg"), &bytes).unwrap();

        // Dry run succeeds without signing in and leaves state unchanged.
        run_import_existing(
            parse_args(&["--dry-run"]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .unwrap();
        let reopened = crate::sync_core::State::open(&location.current)
            .await
            .unwrap();
        assert!(
            reopened
                .file_at("2023/11/14/IMG_0001.JPG")
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            reopened
                .file_at("reorganized/summer/renamed.jpg")
                .await
                .unwrap()
                .is_none()
        );
        reopened.close().await.unwrap();

        // Non-dry-run offline apply refuses while another process holds the account lock.
        let lock =
            crate::auth::session::SessionStateGuard::acquire(&data_dir, "user@example.com", "com")
                .await
                .unwrap();
        run_import_existing(
            parse_args(&[]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .expect_err("offline content apply must refuse while account lock is held");
        drop(lock);

        // Once unlocked, offline apply adopts the renamed file in place.
        run_import_existing(
            parse_args(&[]),
            &globals,
            Some(&toml),
            crate::InputMode::NoInput,
        )
        .await
        .unwrap();
        let verified = crate::sync_core::State::open(&location.current)
            .await
            .unwrap();
        let row = verified
            .file_at("reorganized/summer/renamed.jpg")
            .await
            .unwrap()
            .expect("adopted at reorganized local path");
        assert_eq!(row.state, crate::sync_core::state::FileState::Done);
        assert!(row.may_replace);
        verified.close().await.unwrap();
    }
}

#[cfg(test)]
mod import_summary_tests {
    use super::{SummaryMode, format_import_diagnostics, format_unmatched_line};
    use crate::sync_core::state::{
        ImportSummary, LibraryImportSummary, State, UnmatchedSample, WantedFile,
    };
    use crate::sync_stats::{CopyKind, PlannedDownloads};
    use std::collections::HashSet;

    const SHARED: &str = "SharedSync-A1B2C3D4-E5F6-7890-ABCD-EF1234567890";
    const UNSELECTED_SHARED: &str = "SharedSync-FFFFFFFF-1111-2222-3333-444444444444";

    fn wanted_row(rendition: &str, path: &str, size: u64, adopt: bool) -> WantedFile {
        WantedFile {
            rendition: rendition.to_owned(),
            album: String::new(),
            slot: String::new(),
            row: None,
            path: path.to_owned(),
            size,
            checksum: format!("chk-{path}"),
            adopt,
            missing: false,
            imported: None,
            kept: false,
        }
    }

    #[tokio::test]
    async fn import_summary_streams_counts_per_library_breakdown_and_round_robin_samples() {
        let dir = tempfile::tempdir().unwrap();
        let state = State::open(&dir.path().join("state.db")).await.unwrap();

        // PrimarySync: 1 adopt, 1 done, 6 unmatched originals (inserted in reverse
        // path order to prove deterministic sampling without SQLite ORDER BY),
        // 2 unmatched edits, 1 unwanted.
        state
            .apply_plan(
                "PrimarySync",
                "A_ADOPT",
                vec![wanted_row(
                    "original",
                    "PrimarySync/2020/01/01/ADOPT.JPG",
                    1_000,
                    true,
                )],
            )
            .await
            .unwrap();
        state
            .apply_plan(
                "PrimarySync",
                "A_DONE",
                vec![wanted_row(
                    "original",
                    "PrimarySync/2020/01/01/DONE.JPG",
                    2_000,
                    true,
                )],
            )
            .await
            .unwrap();
        let done_row = state
            .file_at("PrimarySync/2020/01/01/DONE.JPG")
            .await
            .unwrap()
            .unwrap();
        state
            .mark_adopted(done_row.id, "sha-done", true, false)
            .await
            .unwrap();

        for i in (0..6).rev() {
            state
                .apply_plan(
                    "PrimarySync",
                    &format!("A_P_ORIG_{i}"),
                    vec![wanted_row(
                        "original",
                        &format!("PrimarySync/2020/01/02/IMG_{i:04}.JPG"),
                        1_000_000,
                        false,
                    )],
                )
                .await
                .unwrap();
        }
        for i in (0..2).rev() {
            state
                .apply_plan(
                    "PrimarySync",
                    &format!("A_P_EDIT_{i}"),
                    vec![wanted_row(
                        "adjusted",
                        &format!("PrimarySync/2020/01/03/IMG_{i:04}_edited.JPG"),
                        500_000,
                        false,
                    )],
                )
                .await
                .unwrap();
        }
        // An unselected asset (empty plan clears wanted on its previously planned row).
        state
            .apply_plan(
                "PrimarySync",
                "A_UNWANTED",
                vec![wanted_row(
                    "original",
                    "PrimarySync/2020/01/04/UNWANTED.JPG",
                    9_000_000,
                    false,
                )],
            )
            .await
            .unwrap();
        state
            .apply_plan("PrimarySync", "A_UNWANTED", Vec::new())
            .await
            .unwrap();

        // Shared Library: 10 unmatched originals (inserted in reverse order) + 2 Live Photo videos.
        for i in (0..10).rev() {
            state
                .apply_plan(
                    SHARED,
                    &format!("A_S_ORIG_{i}"),
                    vec![wanted_row(
                        "original",
                        &format!("SharedSync-A1B2C3D4/2021/05/01/IMG_{i:04}.HEIC"),
                        2_000_000,
                        false,
                    )],
                )
                .await
                .unwrap();
        }
        for i in 0..2 {
            state
                .apply_plan(
                    SHARED,
                    &format!("A_S_LIVE_{i}"),
                    vec![wanted_row(
                        "live_original",
                        &format!("SharedSync-A1B2C3D4/2021/05/02/IMG_{i:04}.MOV"),
                        3_000_000,
                        false,
                    )],
                )
                .await
                .unwrap();
        }

        // Another recorded library not in the requested selection must be ignored.
        state
            .apply_plan(
                UNSELECTED_SHARED,
                "A_OTHER",
                vec![wanted_row(
                    "original",
                    "SharedSync-FFFFFFFF/2022/01/01/OTHER.JPG",
                    7_000_000,
                    false,
                )],
            )
            .await
            .unwrap();

        let both_selected = vec!["PrimarySync".to_owned(), SHARED.to_owned()];

        // Summary across selected libraries with sample cap of 4:
        // round-robin must include the lexicographically smallest path from all 4
        // (library, kind) buckets, and exclude UNSELECTED_SHARED.
        let summary = state
            .import_summary(both_selected.clone(), HashSet::new(), 4)
            .await
            .unwrap();
        assert_eq!(summary.adopt, 1);
        assert_eq!(summary.done, 1);
        assert_eq!(summary.unmatched, 20);
        assert_eq!(summary.unmatched_breakdown.originals, 16);
        assert_eq!(summary.unmatched_breakdown.edits, 2);
        assert_eq!(summary.unmatched_breakdown.live_videos, 2);
        assert_eq!(summary.unmatched_breakdown.bytes, 33_000_000);
        assert_eq!(summary.libraries.len(), 2);
        assert_eq!(
            summary.libraries[0],
            LibraryImportSummary {
                zone: "PrimarySync".to_owned(),
                adopt: 1,
                matched_extra: 0,
                done: 1,
                unmatched: 8,
            }
        );
        assert_eq!(
            summary.libraries[1],
            LibraryImportSummary {
                zone: SHARED.to_owned(),
                adopt: 0,
                matched_extra: 0,
                done: 0,
                unmatched: 12,
            }
        );
        let sample_paths: Vec<&str> = summary
            .unmatched_samples
            .iter()
            .map(|s| s.path.as_str())
            .collect();
        assert_eq!(
            sample_paths,
            vec![
                "PrimarySync/2020/01/02/IMG_0000.JPG",
                "PrimarySync/2020/01/03/IMG_0000_edited.JPG",
                "SharedSync-A1B2C3D4/2021/05/01/IMG_0000.HEIC",
                "SharedSync-A1B2C3D4/2021/05/02/IMG_0000.MOV",
            ]
        );

        // Dry-run match pass paths are excluded from unmatched counts, breakdown and samples.
        let matched_in_dry_run = HashSet::from([
            "PrimarySync/2020/01/02/IMG_0000.JPG".to_owned(),
            "SharedSync-A1B2C3D4/2021/05/01/IMG_0000.HEIC".to_owned(),
        ]);
        let after_match = state
            .import_summary(both_selected, matched_in_dry_run, 4)
            .await
            .unwrap();
        assert_eq!(after_match.unmatched, 18);
        assert_eq!(after_match.unmatched_breakdown.originals, 14);
        assert_eq!(after_match.unmatched_breakdown.bytes, 30_000_000);
        assert_eq!(after_match.libraries[0].matched_extra, 1);
        assert_eq!(after_match.libraries[0].unmatched, 7);
        assert_eq!(after_match.libraries[1].matched_extra, 1);
        assert_eq!(after_match.libraries[1].unmatched, 11);
        assert!(
            after_match
                .unmatched_samples
                .iter()
                .all(|s| s.path != "PrimarySync/2020/01/02/IMG_0000.JPG"
                    && s.path != "SharedSync-A1B2C3D4/2021/05/01/IMG_0000.HEIC")
        );

        // Selecting a single library scopes summaries to only that library.
        let shared_only = state
            .import_summary(vec![SHARED.to_owned()], HashSet::new(), 20)
            .await
            .unwrap();
        assert_eq!(shared_only.adopt, 0);
        assert_eq!(shared_only.done, 0);
        assert_eq!(shared_only.unmatched, 12);
        assert_eq!(shared_only.libraries.len(), 1);
        assert_eq!(shared_only.libraries[0].zone, SHARED);
        assert_eq!(shared_only.unmatched_samples.len(), 12);

        state.close().await.unwrap();
    }

    #[test]
    fn formatting_hides_extra_sections_when_single_library_has_no_unmatched_copies() {
        let summary = ImportSummary {
            adopt: 12,
            done: 3,
            unmatched: 0,
            unmatched_breakdown: PlannedDownloads::default(),
            libraries: vec![LibraryImportSummary {
                zone: "PrimarySync".to_owned(),
                adopt: 12,
                matched_extra: 0,
                done: 3,
                unmatched: 0,
            }],
            unmatched_samples: Vec::new(),
        };
        assert_eq!(
            format_unmatched_line(&summary, true),
            "  Copies with no local file yet:  0"
        );
        assert_eq!(
            format_unmatched_line(&summary, false),
            "  Copies with no local file yet: 0 (run `kei sync` to download them)"
        );
        assert!(format_import_diagnostics(&summary, SummaryMode::OnlineDryRun).is_empty());
        assert!(format_import_diagnostics(&summary, SummaryMode::OfflineDryRun).is_empty());
        assert!(format_import_diagnostics(&summary, SummaryMode::Apply).is_empty());
    }

    #[test]
    fn formatting_renders_breakdown_libraries_and_samples_in_plain_language() {
        let summary = ImportSummary {
            adopt: 100,
            done: 5,
            unmatched: 25,
            unmatched_breakdown: PlannedDownloads::of([
                ("original", 3_000_000),
                ("adjusted", 1_500_000),
                ("live_adjusted", 500_000),
                ("live_original", 2_000_000),
            ]),
            libraries: vec![
                LibraryImportSummary {
                    zone: "PrimarySync".to_owned(),
                    adopt: 100,
                    matched_extra: 2,
                    done: 5,
                    unmatched: 5,
                },
                LibraryImportSummary {
                    zone: SHARED.to_owned(),
                    adopt: 0,
                    matched_extra: 0,
                    done: 0,
                    unmatched: 20,
                },
            ],
            unmatched_samples: vec![
                UnmatchedSample {
                    path: "PrimarySync/2020/08/15/IMG_0001_edited.JPG".to_owned(),
                    kind: CopyKind::Edit,
                    size: 1_500_000,
                },
                UnmatchedSample {
                    path: "SharedSync-A1B2C3D4/2021/03/10/IMG_0002.HEIC".to_owned(),
                    kind: CopyKind::Original,
                    size: 3_000_000,
                },
            ],
        };

        let dry_unmatched = format_unmatched_line(&summary, true);
        assert_eq!(
            dry_unmatched,
            "  Copies with no local file yet:  25 (7.0 MB: originals: 1, edits: 2, Live Photo videos: 1)"
        );
        let online_dry_lines =
            format_import_diagnostics(&summary, SummaryMode::OnlineDryRun).join("\n");
        assert!(
            online_dry_lines.contains("By library:"),
            "{online_dry_lines}"
        );
        assert!(
            online_dry_lines.contains("PrimarySync: 102 matched, 5 already recorded, 5 unmatched"),
            "{online_dry_lines}"
        );
        assert!(
            online_dry_lines.contains(&format!(
                "{SHARED}: 0 matched, 0 already recorded, 20 unmatched"
            )),
            "{online_dry_lines}"
        );
        assert!(
            online_dry_lines.contains("Sample unmatched planned paths (showing 2 of 25):"),
            "{online_dry_lines}"
        );
        assert!(
            online_dry_lines.contains("PrimarySync/2020/08/15/IMG_0001_edited.JPG (edit, 1.5 MB)"),
            "{online_dry_lines}"
        );
        assert!(
            online_dry_lines
                .contains("SharedSync-A1B2C3D4/2021/03/10/IMG_0002.HEIC (original, 3.0 MB)"),
            "{online_dry_lines}"
        );
        assert!(
            !online_dry_lines.contains("kei manifest"),
            "dry run must not tell user to run manifest on deleted preview state: {online_dry_lines}"
        );

        // Offline dry run must not fold leftover `adopt` rows into per-library `matched`.
        let offline_dry_lines =
            format_import_diagnostics(&summary, SummaryMode::OfflineDryRun).join("\n");
        assert!(
            offline_dry_lines.contains("PrimarySync: 2 matched, 5 already recorded, 5 unmatched"),
            "{offline_dry_lines}"
        );
        assert!(
            !offline_dry_lines.contains("102 matched"),
            "{offline_dry_lines}"
        );
        assert!(
            !offline_dry_lines.contains("kei manifest"),
            "{offline_dry_lines}"
        );

        let apply_unmatched = format_unmatched_line(&summary, false);
        assert_eq!(
            apply_unmatched,
            "  Copies with no local file yet: 25 (7.0 MB: originals: 1, edits: 2, Live Photo videos: 1; run `kei sync` to download them)"
        );
        let apply_lines = format_import_diagnostics(&summary, SummaryMode::Apply).join("\n");
        assert!(
            apply_lines.contains("PrimarySync: 5 recorded, 5 unmatched"),
            "{apply_lines}"
        );
        assert!(
            apply_lines.contains("Run `kei manifest` to list every copy."),
            "{apply_lines}"
        );

        // Plain-language check: no internal names leaked to user-facing output.
        for output in [
            &dry_unmatched,
            &online_dry_lines,
            &offline_dry_lines,
            &apply_unmatched,
            &apply_lines,
        ] {
            for internal in ["zone", "rendition", "pending", "adopt", "live_adjusted"] {
                assert!(
                    !output.contains(internal),
                    "unexpected internal term {internal:?} in:\n{output}"
                );
            }
        }
    }

    #[test]
    fn formatting_uses_complete_header_when_all_unmatched_paths_are_shown() {
        let summary = ImportSummary {
            adopt: 0,
            done: 0,
            unmatched: 1,
            unmatched_breakdown: PlannedDownloads::of([("alternative", 20_000_000)]),
            libraries: vec![LibraryImportSummary {
                zone: "PrimarySync".to_owned(),
                adopt: 0,
                matched_extra: 0,
                done: 0,
                unmatched: 1,
            }],
            unmatched_samples: vec![UnmatchedSample {
                path: "2022/04/01/IMG_0010_RAW.DNG".to_owned(),
                kind: CopyKind::Alternative,
                size: 20_000_000,
            }],
        };

        let lines = format_import_diagnostics(&summary, SummaryMode::Apply).join("\n");
        assert!(!lines.contains("By library:"), "{lines}");
        assert!(lines.contains("Unmatched planned paths (1):"), "{lines}");
        assert!(
            lines.contains("2022/04/01/IMG_0010_RAW.DNG (RAW/JPEG pair, 20.0 MB)"),
            "{lines}"
        );
        assert!(!lines.contains("kei manifest"), "{lines}");
    }
}
