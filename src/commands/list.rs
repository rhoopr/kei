#![allow(
    clippy::print_stdout,
    reason = "CLI subcommand whose primary purpose is to print album/library lists to stdout"
)]

use crate::auth;
use crate::cli;
use crate::config;
use crate::retry;
use std::collections::BTreeSet;

use crate::startup::{init_photos_service, retry_on_lock_contention};

/// Run the list command: list albums or libraries.
pub(crate) async fn run_list(
    what: cli::ListCommand,
    pw: &cli::PasswordArgs,
    cli_libraries: Vec<String>,
    globals: &config::GlobalArgs,
    toml: Option<&config::TomlConfig>,
    input_mode: crate::InputMode,
) -> anyhow::Result<()> {
    let sources = config::resolve_password_sources(globals, pw, toml)?;
    let (username, password, domain, cookie_directory) = config::resolve_auth(globals, pw, toml)?;

    crate::config::require_apple_id(&username)?;
    // Checked before signing in, so a mistyped value fails fast.
    let library_filter = (!cli_libraries.is_empty())
        .then(|| {
            crate::selection::parse_library_selector(
                &cli_libraries,
                crate::selection::SelectorSource::LibraryFlag,
            )
        })
        .transpose()?;

    let password_provider = super::super::make_provider_from_auth(
        password,
        &sources,
        &username,
        &cookie_directory,
        domain.as_str(),
        input_mode,
    );

    let auth_result = retry_on_lock_contention(|| {
        auth::authenticate_in_input_mode(
            &cookie_directory,
            &username,
            &password_provider,
            domain.as_str(),
            None,
            None,
            None,
            input_mode,
        )
    })
    .await?;

    let api_retry_config = retry::RetryConfig::default();
    // `kei list` has no friendly progress bar (it just prints names to stdout),
    // so recovery narration would have nothing to coexist with. Off-mode
    // preserves today's exact output for scripted consumers parsing the album
    // list.
    let (_shared_session, mut photos_service) =
        init_photos_service(auth_result, api_retry_config, crate::personality::Mode::Off).await?;

    match what {
        cli::ListCommand::Libraries => {
            let private: Vec<String> = {
                let private = photos_service.fetch_private_libraries().await?;
                private.keys().cloned().collect()
            };
            let shared: Vec<String> = {
                let shared = photos_service.fetch_shared_libraries().await?;
                shared.keys().cloned().collect()
            };
            print!("{}", format_libraries(private, shared));
        }
        cli::ListCommand::Albums => {
            // Album names come from the local catalog, which every sync keeps
            // current; listing them needs no extra iCloud queries. Signing
            // in took the account lock, so the state opens as a sync opens
            // it: taking the lock again would refuse this command itself.
            let location = crate::sync_core::access::Location::resolve(
                &cookie_directory,
                &username,
                domain.as_str(),
            )
            .await?;
            let owner = crate::account::AccountOwner::configured(&username, domain.as_str());
            let directory = super::download_directory(toml);
            let state =
                crate::sync_core::access::open(&location, &owner, directory.as_deref()).await?;
            let Some(state) = state else {
                println!("No albums are known yet. Run `kei sync` once, then list them again.");
                return Ok(());
            };
            let paths = crate::sync_core::plan::album_paths(state.albums().await?);
            print!("{}", format_albums(paths, library_filter.as_ref()));
        }
    }
    Ok(())
}

/// Album paths grouped under their library, keeping only the libraries
/// `filter` selects when one is given.
fn format_albums(
    paths: Vec<(String, String)>,
    filter: Option<&crate::selection::LibrarySelector>,
) -> String {
    let mut out = String::new();
    let mut current: Option<String> = None;
    for (zone, path) in paths {
        if filter.is_some_and(|filter| !filter.selects_zone(&zone)) {
            continue;
        }
        if current.as_deref() != Some(zone.as_str()) {
            out.push_str(&format!("Library: {zone}\n"));
            current = Some(zone);
        }
        out.push_str(&format!("  {path}\n"));
    }
    if out.is_empty() && filter.is_some() {
        out.push_str(
            "No albums found in the libraries given with --library. Run `kei list libraries` to see the library names.\n",
        );
    }
    out
}

fn classify_library(zone_name: &str) -> Option<&'static str> {
    if zone_name == "PrimarySync" {
        Some("primary")
    } else if zone_name.starts_with("SharedSync-") {
        Some("shared")
    } else {
        None
    }
}

fn format_libraries(
    private: impl IntoIterator<Item = String>,
    shared: impl IntoIterator<Item = String>,
) -> String {
    let mut all: BTreeSet<String> = BTreeSet::new();
    all.extend(private);
    all.extend(shared);

    let mut ordered: Vec<String> = Vec::with_capacity(all.len());
    if all.contains("PrimarySync") {
        ordered.push("PrimarySync".to_string());
    }
    ordered.extend(all.into_iter().filter(|name| name != "PrimarySync"));

    let mut out = String::from("Libraries:\n");
    for zone_name in ordered {
        match classify_library(&zone_name) {
            Some(kind) => {
                out.push_str(&format!("  {zone_name} ({kind})\n"));
            }
            None => {
                out.push_str(&format!("  {zone_name}\n"));
            }
        }
    }
    out.push_str("\nUse these names in [filters].libraries, or use: primary, shared, all, none.\n");
    out
}

#[cfg(test)]
mod tests {
    use super::{format_albums, format_libraries};

    #[test]
    fn format_albums_keeps_only_the_selected_libraries() {
        let paths = || {
            vec![
                ("PrimarySync".to_string(), "Trip".to_string()),
                ("PrimarySync".to_string(), "Pets".to_string()),
                (
                    "SharedSync-A1B2C3D4-0000-0000-0000-000000000000".to_string(),
                    "Family".to_string(),
                ),
            ]
        };
        let select = |raw: &[&str]| {
            let raw: Vec<String> = raw.iter().map(ToString::to_string).collect();
            crate::selection::parse_library_selector(
                &raw,
                crate::selection::SelectorSource::LibraryFlag,
            )
            .unwrap()
        };
        let every = format_albums(paths(), None);
        assert!(
            every.contains("Trip") && every.contains("Family"),
            "{every}"
        );
        let primary = format_albums(paths(), Some(&select(&["primary"])));
        assert_eq!(primary, "Library: PrimarySync\n  Trip\n  Pets\n");
        let shared = format_albums(paths(), Some(&select(&["SharedSync-A1B2C3D4"])));
        assert!(
            shared.contains("Family") && !shared.contains("Trip"),
            "{shared}"
        );
        let excluded = format_albums(paths(), Some(&select(&["all", "!primary"])));
        assert!(!excluded.contains("PrimarySync"), "{excluded}");
        let none = format_albums(paths(), Some(&select(&["SharedSync-FFFFFFFF"])));
        assert!(none.starts_with("No albums found"), "{none}");
    }

    #[test]
    fn format_libraries_primary_then_shared_with_labels() {
        let rendered = format_libraries(
            ["SharedSync-AAAA", "PrimarySync"].map(str::to_string),
            ["SharedSync-BBBB"].map(str::to_string),
        );
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines[0], "Libraries:");
        assert_eq!(lines[1], "  PrimarySync (primary)");
        assert_eq!(lines[2], "  SharedSync-AAAA (shared)");
        assert_eq!(lines[3], "  SharedSync-BBBB (shared)");
        assert_eq!(
            lines[5],
            "Use these names in [filters].libraries, or use: primary, shared, all, none."
        );
    }

    #[test]
    fn format_libraries_dedupes_names_from_private_and_shared_sources() {
        let rendered = format_libraries(
            ["PrimarySync", "SharedSync-AAAA"].map(str::to_string),
            ["SharedSync-AAAA"].map(str::to_string),
        );
        assert_eq!(rendered.matches("SharedSync-AAAA").count(), 1);
    }

    #[test]
    fn format_libraries_unknown_zone_stays_copy_pasteable() {
        let rendered = format_libraries(["CustomZone".to_string()], Vec::new());
        assert!(rendered.contains("  CustomZone"));
        assert!(!rendered.contains("CustomZone ("));
    }
}
