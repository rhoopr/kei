//! What people script against, written out in one checked-in file.
//!
//! `tests/data/public-surface.txt` lists every command and flag, config key,
//! exit code, metric and notification variable, and shows a sync report, a
//! `health.json` and a manifest row with every field present. This test
//! renders the same text from the code and fails when the two differ, so a
//! change to any of them shows up as a diff of that file in review.
//!
//! kei is pre-1.0 and may change these on purpose. To do that, run
//! `KEI_UPDATE_PUBLIC_SURFACE=1 cargo test --lib public_surface`, commit the
//! file, and add a `CHANGELOG.md` entry: `scripts/ci/surface_changelog.py`
//! fails a pull request that changes the file without one.

use std::fmt::Write as _;

const FILE: &str = "tests/data/public-surface.txt";
const CHECKED_IN: &str = include_str!("../tests/data/public-surface.txt");

const HEADER: &str = "\
# What people script against. Generated from the code; do not edit by hand.
# The test in src/public_surface.rs fails when this file and the code differ.
# To change it on purpose:
#   KEI_UPDATE_PUBLIC_SURFACE=1 cargo test --lib public_surface
# then add a CHANGELOG.md entry. See docs/dev/ci.md, \"The public surface file\".
";

fn section(out: &mut String, title: &str, body: &str) {
    writeln!(out, "\n== {title} ==").unwrap();
    out.push_str(body.trim_end_matches('\n'));
    out.push('\n');
}

/// One line for an argument: its names, value, accepted values, environment
/// variable and default. Help text is left out; rewording it changes nothing
/// a script depends on.
fn argument(arg: &clap::Arg) -> String {
    let mut names = Vec::new();
    if let Some(long) = arg.get_long() {
        names.push(format!("--{long}"));
    }
    if let Some(short) = arg.get_short() {
        names.push(format!("-{short}"));
    }
    for alias in arg.get_all_aliases().unwrap_or_default() {
        names.push(format!("--{alias}"));
    }
    for alias in arg.get_all_short_aliases().unwrap_or_default() {
        names.push(format!("-{alias}"));
    }
    let takes_value = arg.get_action().takes_values();
    let value = arg
        .get_value_names()
        .map(|names| {
            names
                .iter()
                .map(|name| format!("<{name}>"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let mut line = if names.is_empty() {
        value
    } else if takes_value {
        format!("{} {value}", names.join(", "))
    } else {
        names.join(", ")
    };
    if takes_value {
        let values: Vec<String> = arg
            .get_possible_values()
            .iter()
            .map(|value| value.get_name().to_owned())
            .collect();
        if !values.is_empty() {
            write!(line, " [values: {}]", values.join(", ")).unwrap();
        }
        let defaults: Vec<String> = arg
            .get_default_values()
            .iter()
            .map(|value| value.to_string_lossy().into_owned())
            .collect();
        if !defaults.is_empty() {
            write!(line, " [default: {}]", defaults.join(", ")).unwrap();
        }
        if matches!(arg.get_action(), clap::ArgAction::Append) {
            line.push_str(" [repeatable]");
        }
    }
    if let Some(env) = arg.get_env() {
        write!(line, " [env: {}]", env.to_string_lossy()).unwrap();
    }
    for (set, word) in [
        (arg.is_required_set(), "required"),
        (arg.is_global_set(), "global"),
        (arg.is_hide_set(), "hidden"),
    ] {
        if set {
            write!(line, " [{word}]").unwrap();
        }
    }
    line
}

fn command(out: &mut String, path: &str, command: &clap::Command, root: bool) {
    out.push_str(path);
    for alias in command.get_all_aliases() {
        write!(out, " [alias: {alias}]").unwrap();
    }
    if command.is_hide_set() {
        out.push_str(" [hidden]");
    }
    out.push('\n');
    // Positional arguments keep their order, which callers depend on. Flags
    // are sorted, so moving a field in the code is not a change.
    let (positionals, mut flags): (Vec<&clap::Arg>, Vec<&clap::Arg>) = command
        .get_arguments()
        // A global flag is listed once, under `kei`. clap adds --help and
        // --version itself.
        .filter(|arg| root || !arg.is_global_set())
        .filter(|arg| !matches!(arg.get_id().as_str(), "help" | "version"))
        .partition(|arg| arg.is_positional());
    flags.sort_by_cached_key(|arg| argument(arg));
    for arg in positionals.into_iter().chain(flags) {
        writeln!(out, "  {}", argument(arg)).unwrap();
    }
    let mut subcommands: Vec<&clap::Command> = command
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
        .collect();
    subcommands.sort_by_key(|sub| sub.get_name());
    for sub in subcommands {
        self::command(out, &format!("{path} {}", sub.get_name()), sub, false);
    }
}

fn commands() -> String {
    let mut root = <crate::cli::Cli as clap::CommandFactory>::command();
    root.build();
    let mut out = String::new();
    command(&mut out, "kei", &root, true);
    out
}

fn config_keys() -> String {
    let mut out = format!("config_version = {}\n", crate::config::CONFIG_VERSION);
    for key in crate::config::annotated_keys() {
        if key != "config_version" {
            writeln!(out, "{key}").unwrap();
        }
    }
    out
}

fn exit_codes() -> String {
    use crate::ExitClassification as Exit;
    let stopped = |signal| Exit::Stopped(crate::shutdown::Stopped { signal }.exit_code());
    let mut codes = vec![(0, "the sync ran"), (2, "the command line was not valid")];
    for (exit, meaning) in [
        (Exit::Other, "kei could not run the sync"),
        (Exit::NeedsUser, "another kei run holds the account lock"),
        (Exit::Auth, "sign-in failed"),
        (Exit::TwoFactor, "sign-in needs a two-factor code"),
        (Exit::TerminalAuth, "Apple refused the account"),
        (Exit::Busy, "iCloud is busy; run kei again later"),
        (
            Exit::Partial,
            "some copies failed or a library could not be read",
        ),
        (stopped(1), "stopped by SIGHUP"),
        (stopped(2), "stopped by SIGINT"),
        (stopped(15), "stopped by SIGTERM"),
    ] {
        codes.push((exit.exit_code(), meaning));
    }
    codes.sort_by_key(|(code, _)| *code);
    let mut out = String::new();
    for (code, meaning) in codes {
        writeln!(out, "{code} {meaning}").unwrap();
    }
    out
}

async fn render() -> String {
    let mut out = String::from(HEADER);
    section(&mut out, "commands and flags", &commands());
    section(&mut out, "config keys", &config_keys());
    section(&mut out, "exit codes", &exit_codes());
    section(
        &mut out,
        "notification script",
        &crate::notifications::surface_sample(),
    );
    section(&mut out, "metrics", &crate::metrics::surface_sample().await);
    section(
        &mut out,
        "kei manifest: CSV, then JSON",
        &crate::commands::manifest_surface_sample(),
    );
    section(&mut out, "health.json", &crate::health::surface_sample());
    section(
        &mut out,
        "report.json",
        &crate::report::surface_sample().replace(
            &format!("\"kei_version\": \"{}\"", "test"),
            "\"kei_version\": \"<version>\"",
        ),
    );
    out
}

/// The first line where the two texts differ, for the failure message.
fn first_difference(checked_in: &str, rendered: &str) -> String {
    let mut old = checked_in.lines();
    let mut new = rendered.lines();
    let mut number = 1;
    loop {
        match (old.next(), new.next()) {
            (Some(a), Some(b)) if a == b => number += 1,
            (a, b) => {
                return format!(
                    "line {number}:\n  file: {}\n  code: {}",
                    a.unwrap_or("<end of file>"),
                    b.unwrap_or("<end of text>")
                );
            }
        }
    }
}

#[tokio::test]
async fn the_public_surface_changes_only_on_purpose() {
    let rendered = render().await;
    // A Windows checkout may hold the file with CRLF line ends.
    let checked_in = CHECKED_IN.replace("\r\n", "\n");
    if rendered == checked_in {
        return;
    }
    if std::env::var_os("KEI_UPDATE_PUBLIC_SURFACE").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FILE);
        std::fs::write(&path, &rendered).unwrap();
        eprintln!("updated {}", path.display());
        return;
    }
    panic!(
        "{FILE} no longer matches the code. First difference at {}\n\
         If the change is intended, run\n  \
         KEI_UPDATE_PUBLIC_SURFACE=1 cargo test --lib public_surface\n\
         commit the file, and add a CHANGELOG.md entry that says what changes for users.",
        first_difference(&checked_in, &rendered)
    );
}

#[test]
fn the_first_difference_names_the_line() {
    assert_eq!(
        first_difference("a\nb\n", "a\nc\n"),
        "line 2:\n  file: b\n  code: c"
    );
    assert_eq!(
        first_difference("a\n", "a\nb\n"),
        "line 2:\n  file: <end of file>\n  code: b"
    );
}
