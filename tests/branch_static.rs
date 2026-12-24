//! Offline branch-coherence checks for packaging and migration docs.
//!
//! Static contracts and real tooling dispatch with controlled child executables.
//! These checks do not contact iCloud or run Docker. Live and platform suites
//! still own their runtime behavior.
//!
//! These checks read repository text and run shell tooling, so they run on
//! Linux only. The macOS and Windows suites would repeat them.

#![cfg(target_os = "linux")]
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "tooling fixtures and assertions fail the test on setup or dispatch errors"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::process::Output;

fn repo_file(path: &str) -> String {
    let mut full = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    full.push(path);
    std::fs::read_to_string(&full)
        .unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

#[test]
fn state_machine_quiet_greps_do_not_sigpipe() {
    // The text kei can print: production lines without comments, with string
    // literals that continue on the next line joined.
    let mut files = Vec::new();
    rust_files_under(&repo_path("src"), &mut files);
    let printed: String = files
        .iter()
        .filter(|path| !path.to_str().unwrap().contains("/tests"))
        .flat_map(|path| {
            let source = std::fs::read_to_string(path).unwrap();
            production_source(&source)
                .lines()
                .map(str::trim)
                .filter(|line| !line.starts_with("//"))
                .map(|line| {
                    line.strip_suffix('\\')
                        .map_or_else(|| format!("{line}\n"), str::to_owned)
                })
                .collect::<Vec<_>>()
        })
        .collect();

    let mut phrases = 0;
    for script in ["concurrency", "docker", "lib", "state-machine"] {
        let script = format!("tests/shell/{script}.sh");
        for line in repo_file(&script).lines() {
            let Some((before, search)) = line.split_once("grep -q") else {
                continue;
            };
            // Under pipefail, `grep -q` closing the pipe early fails the
            // command that feeds it.
            assert!(
                !before.trim_end().ends_with('|'),
                "{script} pipes into grep -q: {line}"
            );
            let Some(phrase) = search.split('"').nth(1) else {
                continue;
            };
            for alternative in phrase.split("\\|") {
                // kei fills in the counts and paths a phrase names.
                let fixed = alternative
                    .split('$')
                    .next()
                    .unwrap()
                    .trim_start_matches(|c: char| c.is_ascii_digit());
                assert!(!fixed.is_empty(), "{script}: {line}");
                assert!(
                    printed.contains(fixed),
                    "{script} waits for text kei never prints: {alternative}"
                );
                phrases += 1;
            }
        }
    }
    assert!(phrases > 0, "no quiet searches found");
}

fn repo_path(path: &str) -> PathBuf {
    let mut full = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    full.push(path);
    full
}

// Check navigation, not prose: labels and rule wording are free to change.
fn policy_link_resolves(source: &str, href: &str, target: &str) -> bool {
    source.contains(&format!("]({href})"))
        && href.split_once('#').is_none_or(|(_, anchor)| {
            target.lines().any(|line| {
                line.strip_prefix("## ").is_some_and(|heading| {
                    heading
                        .to_ascii_lowercase()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join("-")
                        == anchor
                })
            })
        })
}

fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    let mut permissions = std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}

/// `PATH` with `bin` first.
fn path_with(bin: &Path) -> String {
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

fn command_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn run_git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap_or_else(|e| panic!("run git {}: {e}", args.join(" ")));
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    command_text(&output).trim().to_owned()
}

fn rust_files_under(path: &Path, out: &mut Vec<PathBuf>) {
    for entry in
        std::fs::read_dir(path).unwrap_or_else(|e| panic!("read dir {}: {e}", path.display()))
    {
        let entry = entry.unwrap_or_else(|e| panic!("read dir entry {}: {e}", path.display()));
        let path = entry.path();
        if path.is_dir() {
            rust_files_under(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn production_source(source: &str) -> &str {
    // A leading inner attribute gates the entire external module in Rust.
    // Do not treat nested attributes or textual mentions as file-level gates.
    if source.starts_with("#![cfg(test)]\n") {
        return "";
    }
    let source = source
        .split_once("\n#[cfg(test)]\nmod tests")
        .map_or(source, |(prod, _)| prod);
    source
        .split_once("\n#[cfg(test)]\nmod wiremock_tests")
        .map_or(source, |(prod, _)| prod)
}

fn function_name(line: &str) -> Option<String> {
    let line = line.trim_start();
    let (_, rest) = line.split_once("fn ")?;
    let name: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect();
    (!name.is_empty()).then_some(name)
}

fn fenced_blocks<'a>(text: &'a str, language: &str) -> Vec<&'a str> {
    let fence = format!("```{language}\n");
    text.split(&fence)
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .collect()
}

#[test]
fn background_sync_guide_examples_run_kei_service_run() {
    let guide = repo_file("docs/background-sync.md");
    let units = fenced_blocks(&guide, "ini");
    assert_eq!(units.len(), 2, "user and system systemd units");
    for unit in units {
        let exec = unit
            .lines()
            .find_map(|line| line.strip_prefix("ExecStart="))
            .unwrap();
        assert!(exec.contains(" service run --config "), "{exec}");
        assert!(!exec.contains("Cellar"), "{exec}");
        for line in [
            "Type=notify",
            "Environment=MALLOC_ARENA_MAX=2",
            "Restart=on-failure",
            "RestartSec=10s",
            "WatchdogSec=120",
            "NotifyAccess=main",
            "After=network-online.target",
            "Wants=network-online.target",
        ] {
            assert!(unit.lines().any(|l| l == line), "missing {line}:\n{unit}");
        }
    }

    let plists = fenced_blocks(&guide, "xml");
    assert_eq!(plists.len(), 1);
    let plist: plist::Dictionary = plist::from_bytes(plists[0].as_bytes()).unwrap();
    assert_eq!(
        plist.get("Label").and_then(plist::Value::as_string),
        Some("com.rhoopr.kei")
    );
    let args: Vec<&str> = plist
        .get("ProgramArguments")
        .and_then(plist::Value::as_array)
        .unwrap()
        .iter()
        .map(|value| value.as_string().unwrap())
        .collect();
    assert_eq!(args.len(), 5, "{args:?}");
    assert!(
        args[0].starts_with('/') && !args[0].contains("Cellar"),
        "{args:?}"
    );
    assert_eq!(&args[1..4], ["service", "run", "--config"]);
    assert!(args[4].starts_with('/'), "{args:?}");
    assert_eq!(
        plist.get("RunAtLoad").and_then(plist::Value::as_boolean),
        Some(true)
    );
    assert!(plist.get("KeepAlive").is_some());

    // Removal steps for every backend `kei install` used to register.
    for step in [
        "systemctl --user disable --now kei",
        "rm ~/.config/systemd/user/kei.service",
        "sudo rm /etc/systemd/system/kei.service",
        "X-Kei-Previous-Linger=disabled",
        "launchctl bootout \"gui/$(id -u)/com.rhoopr.kei\"",
        "rm ~/Library/LaunchAgents/com.rhoopr.kei.plist",
        "sc.exe delete com.rhoopr.kei",
        "kei password clear",
        "Register-ScheduledTask",
        "-ExecutionTimeLimit ([TimeSpan]::Zero)",
        "-RepetitionInterval (New-TimeSpan -Minutes 5)",
        "-MultipleInstances IgnoreNew",
    ] {
        assert!(
            guide.contains(step),
            "background-sync guide must keep {step}"
        );
    }
    // Task Scheduler's restart settings are reported not to fire when the
    // program exits with an error, so the guide must not rely on them.
    assert!(!guide.contains("-RestartCount"));
    assert!(!guide.contains("-RestartInterval"));

    let upgrade = repo_file("docs/upgrade.md");
    assert!(upgrade.contains("sc.exe delete com.rhoopr.kei"));
    assert!(upgrade.contains("1053"));
    assert!(upgrade.contains("background-sync.md"));
}

#[test]
fn docker_packaging_defaults_to_service_run() {
    let dockerfile = repo_file("Dockerfile");
    assert!(
        dockerfile.contains("ENV KEI_DATA_DIR=/config"),
        "Docker image must keep session state and config under /config"
    );
    assert!(
        dockerfile.contains(r#"CMD ["service", "run", "--config", "/config/config.toml"]"#),
        "Docker default command must run service mode so the container stays alive"
    );
}

#[test]
fn docker_runtime_is_version_pinned_and_maintained() {
    let dockerfile = repo_file("Dockerfile");
    let snapshot = dockerfile
        .lines()
        .find_map(|line| line.strip_prefix("FROM debian:bookworm-"))
        .and_then(|suffix| suffix.strip_suffix("-slim"))
        .expect("Docker runtime must use a dated Debian Bookworm slim image");
    assert!(
        snapshot.len() == 8 && snapshot.bytes().all(|byte| byte.is_ascii_digit()),
        "Docker runtime snapshot must use a YYYYMMDD date"
    );

    let dependabot = repo_file(".github/dependabot.yml");
    for expected in [
        "package-ecosystem: docker",
        "interval: weekly",
        "dependency-name: debian",
    ] {
        assert!(
            dependabot.contains(expected),
            "Dependabot must keep the pinned Debian runtime current: missing {expected}"
        );
    }
}

/// Check a command line against kei's own parser. `--help` stops kei before it
/// runs anything, but only after every argument before it was accepted. Flags
/// kei accepts only to say they were removed are not in the help it prints.
fn assert_kei_parses<S: AsRef<str>>(args: &[S]) {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    let command = format!("kei {}", args.join(" "));
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_kei"))
        .args(&args)
        .arg("--help")
        .env_clear()
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{command}: {output:?}");
    let help = String::from_utf8(output.stdout).unwrap();
    for flag in args.iter().filter(|arg| arg.starts_with("--")) {
        let name = flag.split('=').next().unwrap();
        assert!(
            help.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .any(|word| word == name),
            "{command}: {name} is not a flag kei offers"
        );
    }
}

#[test]
fn migration_guide_uses_toml_for_durable_sync_settings() {
    let guide = repo_file("docs/migration-from-icloudpd.md");
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    let settings = fenced_blocks(&guide, "toml");
    assert!(!settings.is_empty());
    for block in settings {
        // A fragment shows only the keys to add to a config.
        let version = if block.contains("config_version") {
            ""
        } else {
            "config_version = 2\n"
        };
        std::fs::write(&config, format!("{version}{block}")).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_kei"))
            .args(["config", "show", "--config"])
            .arg(&config)
            .env_clear()
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "kei refuses the guide's config:\n{block}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let steps: Vec<&str> = fenced_blocks(&guide, "sh")
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| {
            line.strip_prefix("docker compose run --rm -it ")
                .unwrap_or(line)
                .strip_prefix("kei ")
        })
        .collect();
    for step in ["import-existing ", "sync "] {
        assert!(steps.iter().any(|line| line.starts_with(step)), "{step}");
    }
    let mentions = guide
        .split('`')
        .skip(1)
        .step_by(2)
        .filter_map(|code| code.strip_prefix("kei "));
    for command in steps.iter().copied().chain(mentions) {
        assert_kei_parses(&command.split_whitespace().collect::<Vec<_>>());
    }
}

#[test]
fn notification_script_docs_list_every_variable() {
    // The `KEI_*` names in a text; the shorthand `KEI_*` itself is not one.
    fn variables(text: &str) -> BTreeSet<&str> {
        text.split(|c: char| !c.is_ascii_uppercase() && c != '_')
            .filter(|word| word.len() > 4 && word.starts_with("KEI_"))
            .collect()
    }
    fn set_by(code: &str) -> BTreeSet<&str> {
        code.split(".env(\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .collect()
    }
    let source = repo_file("src/notifications.rs");
    let command = source
        .split_once("fn script_command(")
        .and_then(|(_, rest)| rest.split_once("\n}\n"))
        .unwrap()
        .0;
    let every = set_by(command);
    let per_cycle = set_by(
        command
            .split_once("if let Some(d) = data {")
            .and_then(|(_, rest)| rest.split_once("\n    }\n"))
            .unwrap()
            .0,
    );
    assert!(per_cycle.len() > 1 && per_cycle.len() < every.len());

    let monitoring = repo_file("docs/monitoring.md");
    let section = monitoring
        .split_once("\n## Notification scripts\n")
        .map(|(_, rest)| rest.split("\n## ").next().unwrap())
        .unwrap();
    assert_eq!(variables(section), every, "docs/monitoring.md");
    // These two name the per-cycle statistics only as `KEI_*` stats.
    let outside_cycles: BTreeSet<&str> = every.difference(&per_cycle).copied().collect();
    for (path, marker, expected) in [
        (
            "docs/backup-maintenance.md",
            "The notification script receives ",
            &every,
        ),
        (
            "docs/migration-from-icloudpd.md",
            "| `--notification-script` |",
            &outside_cycles,
        ),
        (
            "example.config.toml",
            "Runs after sync events;",
            &outside_cycles,
        ),
    ] {
        let text = repo_file(path);
        let line = text.lines().find(|line| line.contains(marker)).unwrap();
        assert_eq!(&variables(line), expected, "{path}");
        assert_eq!(
            line.contains("per-cycle"),
            expected.len() < every.len(),
            "{path}"
        );
    }
}

#[test]
fn local_runner_release_artifacts_follow_cargo_target_dir() {
    let repo = repo_path("");
    let helper = repo_path("scripts/full-test/cargo_target_dir.sh");

    let default = Command::new(&helper)
        .current_dir("/")
        .env_remove("CARGO_TARGET_DIR")
        .output()
        .expect("run cargo target directory helper without override");
    assert!(default.status.success());
    assert_eq!(
        command_text(&default).trim(),
        repo.join("target").display().to_string()
    );

    let relative = Command::new(&helper)
        .current_dir("/")
        .env("CARGO_TARGET_DIR", "target/full-test")
        .output()
        .expect("run cargo target directory helper with relative override");
    assert!(relative.status.success());
    assert_eq!(
        command_text(&relative).trim(),
        repo.join("target/full-test").display().to_string()
    );

    let absolute_dir = repo.join("target/full-test-absolute");
    let absolute = Command::new(&helper)
        .current_dir("/")
        .env("CARGO_TARGET_DIR", &absolute_dir)
        .output()
        .expect("run cargo target directory helper with absolute override");
    assert!(absolute.status.success());
    assert_eq!(
        command_text(&absolute).trim(),
        absolute_dir.display().to_string()
    );

    for consumer in [
        "scripts/full-test/run_release_archive_smoke.sh",
        "scripts/full-test/run_live_smokes.sh",
        "tests/shell/lib.sh",
    ] {
        assert!(
            repo_file(consumer).contains("cargo_target_dir.sh"),
            "{consumer} must resolve release artifacts through cargo_target_dir.sh"
        );
    }
}

#[test]
fn local_runner_source_package_uses_fresh_archive_and_preserves_shared_cache() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let bin = root.join("bin");
    let target = root.join("target dir");
    let source = root.join("package-source");
    for dir in [
        bin.clone(),
        target.join("package"),
        source.join("kei-0.0.0"),
        root.join("scripts/fixtures"),
        root.join("scripts/full-test"),
        root.join("fuzz/seeds/heif_rewrite"),
        root.join("tests/data/heif-rewrite"),
        root.join("fuzz/seeds/jpeg_rewrite"),
        root.join("tests/data/jpeg-rewrite"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for script in [
        "scripts/fixtures/check-package.sh",
        "scripts/full-test/cargo_target_dir.sh",
        "scripts/require-tests.sh",
    ] {
        write_executable(&root.join(script), &repo_file(script));
    }
    for seed in [
        "replacement-fits",
        "replacement-grows",
        "multi-xmp",
        "conflicting-tmap-xmp",
    ] {
        for dir in ["fuzz/seeds/heif_rewrite", "tests/data/heif-rewrite"] {
            std::fs::write(root.join(dir).join(seed), "fixture").unwrap();
        }
    }
    for dir in ["fuzz/seeds/jpeg_rewrite", "tests/data/jpeg-rewrite"] {
        std::fs::write(
            root.join(dir).join("regression-unreadable-xmp.jpg"),
            "fixture",
        )
        .unwrap();
    }
    std::fs::write(root.join("Cargo.toml"), "version = \"0.0.0\"\n").unwrap();
    std::fs::write(root.join("Cargo.lock"), "# workspace lockfile\n").unwrap();
    std::fs::write(source.join("kei-0.0.0/fresh-package"), "fresh bytes").unwrap();
    let archive = target.join("package/kei-0.0.0.crate");
    let sibling = target.join("package/kei-other.crate");
    let cache = target.join("cached-dependency");
    std::fs::write(&archive, "stale archive with trailing bytes").unwrap();
    std::fs::write(&sibling, "retain sibling").unwrap();
    std::fs::write(&cache, "retain cache").unwrap();
    run_git(&root, &["init", "-b", "fixture"]);
    write_executable(
        &bin.join("cargo"),
        r#"#!/bin/bash
set -euo pipefail
if [[ "$1" == package ]]; then
    [[ "$2" == --target-dir ]]
    [[ "$3" == "$TMPDIR"/kei-fixture-package-*/package-target ]]
    [[ ! -e "$3" ]]
    printf 'package --target-dir <fresh> %s\n' "${*:4}" >> "$CALL_LOG"
    mkdir -p "$3/package"
    tar -czf "$3/package/kei-0.0.0.crate" -C "$PACKAGE_SOURCE" kei-0.0.0
else
    printf '%s\n' "$*" >> "$CALL_LOG"
    [[ "$(cat fresh-package)" == 'fresh bytes' ]]
    [[ "$(cat Cargo.lock)" == '# workspace lockfile' ]]
    [[ "$CARGO_TARGET_DIR" == "$EXPECTED_TARGET/fixture-package" ]]
    if [[ "$1" == test ]]; then
        if [[ "$*" == "$RUNS_NOTHING" ]]; then exec echo "test result: ok. 0 passed; 0 failed;"; fi
        echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
    fi
fi
"#,
    );
    let log = root.join("calls");
    let check = |runs_nothing: &str| {
        std::fs::write(&log, "").unwrap();
        Command::new("bash")
            .arg(root.join("scripts/fixtures/check-package.sh"))
            .current_dir(&root)
            .env("PATH", path_with(&bin))
            .env("CARGO_TARGET_DIR", &target)
            .env("EXPECTED_TARGET", &target)
            .env("PACKAGE_SOURCE", &source)
            .env("CALL_LOG", &log)
            .env("RUNS_NOTHING", runs_nothing)
            .env("TMPDIR", temp.path())
            .output()
            .unwrap()
    };
    for _ in 0..2 {
        let output = check("");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "package --target-dir <fresh> --allow-dirty --no-verify --offline --exclude-lockfile",
                "clean --offline --release --package kei",
                "test --offline --release --all-features --test media_fixtures",
                "test --offline --release --all-features --lib -- download::heif download::metadata --test-threads=1",
                "test --offline --release --no-default-features --test media_fixtures",
                "test --offline --release --no-default-features --lib -- download::heif download::metadata --test-threads=1",
            ]
        );
        assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "retain sibling");
        assert_eq!(std::fs::read_to_string(&cache).unwrap(), "retain cache");
        assert_eq!(
            std::fs::read_to_string(&archive).unwrap(),
            "stale archive with trailing bytes"
        );
    }
    for filter in [
        "--all-features --test media_fixtures",
        "--no-default-features --lib -- download::heif download::metadata --test-threads=1",
    ] {
        let output = check(&format!("test --offline --release {filter}"));
        assert_eq!(output.status.code(), Some(2), "{filter}: {output:?}");
    }
}

#[test]
fn local_runner_begin_run_refuses_a_second_run_and_clears_a_crashed_one() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let runs = temp.path().join("runs");
    std::fs::create_dir(&repo).unwrap();
    std::fs::create_dir(&runs).unwrap();
    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Kei Test"]);
    run_git(&repo, &["config", "user.email", "kei-test@example.invalid"]);
    run_git(&repo, &["commit", "--allow-empty", "-m", "base"]);
    let head = run_git(&repo, &["rev-parse", "HEAD"]);
    let begin = || {
        Command::new("bash")
            .arg(repo_path("scripts/full-test/begin_run.sh"))
            .current_dir(&repo)
            .env("KEI_FULL_TEST_RUNS_DIR", &runs)
            .output()
            .unwrap()
    };
    let read = |name: &str| std::fs::read_to_string(runs.join(name)).unwrap();
    let marker = runs.join(".run-marker");
    let staging = runs.join(".current.jsonl");
    std::fs::write(&staging, "{\"phase\":\"running\"}\n").unwrap();
    std::fs::write(runs.join(".rate-limited"), "503").unwrap();
    std::fs::write(&marker, "first run").unwrap();

    let refused = begin();
    assert_eq!(refused.status.code(), Some(65), "{refused:?}");
    assert_eq!(read(".current.jsonl"), "{\"phase\":\"running\"}\n");
    assert_eq!(read(".run-marker"), "first run");
    assert!(runs.join(".rate-limited").exists());
    assert!(!runs.join(".run-start-head").exists());
    // A run that has not recorded a phase yet counts too.
    std::fs::write(&staging, "").unwrap();
    assert_eq!(begin().status.code(), Some(65));

    std::fs::write(&staging, "{\"phase\":\"crashed\"}\n").unwrap();
    let stale = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&marker)
        .unwrap()
        .set_modified(stale)
        .unwrap();
    let started = begin();
    assert!(started.status.success(), "{started:?}");
    assert_eq!(read(".current.jsonl"), "");
    assert!(!runs.join(".rate-limited").exists());
    assert_eq!(read(".run-start-head").trim(), head);
    assert_eq!(read(".run-start-worktree-clean").trim(), "true");
    assert_eq!(
        begin().status.code(),
        Some(65),
        "the new run holds the marker"
    );

    std::fs::remove_file(&marker).unwrap();
    std::fs::write(repo.join("untracked"), "").unwrap();
    assert!(begin().status.success());
    assert_eq!(read(".run-start-worktree-clean").trim(), "false");
}

#[test]
fn focused_scenario_catalog_lists_every_runner_slice() {
    let readme = repo_file("tests/README.md");
    let section = readme
        .split_once("## Focused scenario slices")
        .map(|(_, tail)| tail)
        .and_then(|tail| tail.split_once("\n## ").map(|(section, _)| section))
        .expect("tests README must contain a bounded focused scenario section");
    let documented: BTreeSet<String> = section
        .lines()
        .filter_map(|line| {
            line.strip_prefix("| `")
                .and_then(|tail| tail.split_once("` |"))
                .map(|(name, _)| name.to_owned())
        })
        .collect();

    let scenario_dir = repo_path("scripts/test-scenarios");
    let scripts: BTreeSet<String> = std::fs::read_dir(&scenario_dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", scenario_dir.display()))
        .map(|entry| {
            entry.unwrap_or_else(|e| panic!("read entry in {}: {e}", scenario_dir.display()))
        })
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("sh") {
                return None;
            }
            let name = path.file_stem()?.to_str()?;
            (!matches!(name, "lib" | "list" | "check")).then(|| name.to_owned())
        })
        .collect();

    assert_eq!(
        documented, scripts,
        "tests README focused scenario catalog must match runnable scenario scripts"
    );
}

#[test]
fn state_transition_policy_links_resolve() {
    for (source, href) in [
        ("CONTRIBUTING.md", "tests/README.md#state-transition-proof"),
        ("tests/README.md", "../CONTRIBUTING.md#tests"),
        (
            ".github/pull_request_template.md",
            "https://github.com/rhoopr/kei/blob/HEAD/tests/README.md#state-transition-proof",
        ),
        (
            ".github/pull_request_template.md",
            "https://github.com/rhoopr/kei/blob/HEAD/CONTRIBUTING.md#pull-requests-and-review",
        ),
    ] {
        let path = repo_path(source);
        // Template links also work after GitHub copies them into a PR body.
        let file = href.split('#').next().unwrap();
        let target_path = match file.strip_prefix("https://github.com/rhoopr/kei/blob/HEAD/") {
            Some(file) => repo_path(file),
            None => path.parent().unwrap().join(file),
        };
        let target = std::fs::read_to_string(&target_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", target_path.display()));
        let contents = repo_file(source);
        assert!(
            policy_link_resolves(&contents, href, &target),
            "{source}: {href}"
        );
        assert!(
            policy_link_resolves(
                &contents.replace(
                    "state-transition proof requirements",
                    "durable-state test guidance"
                ),
                href,
                &target.replace("Initial durable state", "Seeded durable state"),
            ),
            "equivalent wording must not require a Rust assertion edit"
        );
        assert!(!policy_link_resolves(
            &contents.replace(href, "missing.md"),
            href,
            &target
        ));
        assert!(!policy_link_resolves(
            &contents,
            href,
            "# Missing section\n"
        ));
    }
}

#[test]
fn scripted_test_filters_go_through_the_zero_match_guard() {
    // check-package.sh and the scenario scripts have their own runs below.
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(temp.path().join("scripts")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(temp.path().join("justfile"), repo_file("justfile")).unwrap();
    write_executable(
        &temp.path().join("scripts/require-tests.sh"),
        &repo_file("scripts/require-tests.sh"),
    );
    write_executable(
        &bin.join("cargo"),
        "#!/bin/bash\n[[ \"$*\" == \"test some_pattern\" ]] || exit 24\necho \"test result: ok. $RAN passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.01s\"\n",
    );
    for (ran, status) in [("0", 2), ("1", 0)] {
        let output = Command::new("just")
            .args(["test", "some_pattern"])
            .current_dir(temp.path())
            .env("PATH", path_with(&bin))
            .env("RAN", ran)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(status), "{output:?}");
    }
}

#[test]
fn scenario_runner_rejects_filters_that_match_no_tests() {
    let temp = tempfile::tempdir().expect("scenario runner tempdir");
    let cargo_stub = temp.path().join("cargo-stub");
    write_executable(
        &cargo_stub,
        r#"#!/usr/bin/env bash
set -euo pipefail
if [[ " $* " == *" run_failure "* ]]; then exit 23; fi
if [[ " $* " == *" known_filter "* ]]; then
  echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out; finished in 0.01s"
elif [[ " $* " == *" ignored_only "* ]]; then
  echo "test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 4 filtered out; finished in 0.01s"
else
  echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.01s"
fi
"#,
    );

    let runner = repo_path("scripts/test-scenarios/lib.sh");
    let run_filter = |filter: &str| {
        Command::new("bash")
            .args([
                "-c",
                r#"source "$1"; run_scenario_test lib "$2""#,
                "scenario-runner-test",
            ])
            .arg(&runner)
            .arg(filter)
            .env("CARGO", &cargo_stub)
            .output()
            .expect("run scenario helper")
    };

    let known = run_filter("known_filter");
    assert!(
        known.status.success(),
        "known scenario filter should execute: {}",
        String::from_utf8_lossy(&known.stderr)
    );

    assert_eq!(run_filter("").status.code(), Some(2));
    assert_eq!(run_filter("run_failure").status.code(), Some(23));
    assert_eq!(
        run_filter("ignored_only").status.code(),
        Some(2),
        "a filter that selects only ignored tests runs nothing"
    );

    let missing = run_filter("missing_filter");
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        stderr.contains("require-tests: no tests ran for:") && stderr.contains("missing_filter"),
        "zero-match failure should identify the command and filter: {stderr}"
    );

    let list = Command::new("bash")
        .arg(repo_path("scripts/test-scenarios/list.sh"))
        .output()
        .expect("list scenarios");
    assert!(list.status.success());
    let listed = command_text(&list);
    assert!(listed.lines().any(|line| line == "pending-recovery"));
    assert!(!listed.lines().any(|line| line == "lib"));
}

#[test]
fn local_runner_rejects_unreferenced_helpers() {
    let full_test_dir = repo_path("scripts/full-test");
    let mut corpus = String::new();
    for path in [
        "justfile",
        "tests/README.md",
        "scripts/full-test/run_local_release.sh",
    ] {
        corpus.push_str(&repo_file(path));
        corpus.push('\n');
    }
    for entry in std::fs::read_dir(&full_test_dir)
        .unwrap_or_else(|e| panic!("read dir {}: {e}", full_test_dir.display()))
    {
        let entry =
            entry.unwrap_or_else(|e| panic!("read dir entry {}: {e}", full_test_dir.display()));
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("script file name must be utf8");
        if matches!(name, "run_local_release.sh") {
            continue;
        }
        let mut references = corpus.clone();
        for other in std::fs::read_dir(&full_test_dir)
            .unwrap_or_else(|e| panic!("read dir {}: {e}", full_test_dir.display()))
        {
            let other =
                other.unwrap_or_else(|e| panic!("read dir entry {}: {e}", full_test_dir.display()));
            let other_path = other.path();
            if other_path == path || !other_path.is_file() {
                continue;
            }
            references.push_str(
                &std::fs::read_to_string(&other_path)
                    .unwrap_or_else(|e| panic!("read {}: {e}", other_path.display())),
            );
            references.push('\n');
        }
        assert!(
            references.contains(name),
            "scripts/full-test/{name} is not referenced by the live harness, just recipes, tests, or docs"
        );
    }
}

#[test]
fn local_runner_prereqs_report_script_tooling_gaps() {
    let tools = ["shellcheck", "shfmt", "ruff", "actionlint", "cargo-bloat"];
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let bin = temp.path().join("bin");
    let runs = temp.path().join("runs");
    std::fs::create_dir_all(repo.join(".test-cookies")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(repo.join(".env"), "").unwrap();
    run_git(&repo, &["init"]);
    // Only what the script itself calls, so no optional tool is found.
    let path = std::env::var_os("PATH").unwrap();
    for name in [
        "awk", "bash", "df", "find", "git", "id", "mkdir", "sed", "stat",
    ] {
        let program = std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| panic!("{name} is not on PATH"));
        std::os::unix::fs::symlink(program, bin.join(name)).unwrap();
    }
    let removed = temp.path().join("removed");
    write_executable(
        &bin.join("rm"),
        "#!/bin/bash\nprintf '%s\\n' \"$@\" >\"$REMOVED\"\n",
    );
    let check = || {
        let output = Command::new(bin.join("bash"))
            .arg(repo_path("scripts/full-test/check_prereqs.sh"))
            .current_dir(&repo)
            .env_clear()
            .env("PATH", &bin)
            .env("HOME", temp.path())
            .env("TMPDIR", temp.path().join("tmp"))
            .env("KEI_FULL_TEST_RUNS_DIR", &runs)
            .env("KEI_FULL_TEST_MIN_FREE_MIB", "0")
            .env("REMOVED", &removed)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let lines: Vec<String> = command_text(&output).lines().map(str::to_owned).collect();
        let skipped = std::fs::read_to_string(runs.join(".live-skipped")).ok();
        (lines, skipped)
    };

    let (lines, skipped) = check();
    for tool in tools {
        let line = format!("{tool}: optional-missing {tool} not found");
        assert!(lines.contains(&line), "{line}: {lines:?}");
    }
    assert_eq!(skipped, None, "a missing optional tool skips no live phase");
    assert_eq!(
        std::fs::read_to_string(&removed).unwrap(),
        format!("-f\n{}\n", runs.join(".live-skipped").display()),
        "an earlier run's skip must not outlive it"
    );

    std::fs::remove_file(repo.join(".env")).unwrap();
    for tool in tools {
        write_executable(&bin.join(tool), "#!/bin/sh\n");
    }
    let (lines, skipped) = check();
    for tool in tools {
        assert!(
            lines.contains(&format!("{tool}: pass")),
            "{tool}: {lines:?}"
        );
    }
    let skipped = skipped.expect("a missing .env skips the live phases");
    assert!(skipped.starts_with("env: "), "{skipped}");
    assert_eq!(skipped.lines().count(), 1, "{skipped}");
}

#[test]
fn local_runner_docker_smokes_quote_configured_image() {
    const SPLIT: &str = "split fixture:dev";
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("bin");
    for dir in [
        "bin",
        "scripts/full-test",
        "tests/shell",
        "tests/data",
        "tmp",
    ] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in [
        "justfile",
        "scripts/full-test/run_shell_suites.sh",
        "tests/shell/docker.sh",
        "tests/data/live-selection.toml",
    ] {
        std::fs::copy(repo_path(file), root.join(file)).unwrap();
    }
    std::fs::write(
        root.join("tests/shell/lib.sh"),
        format!(
            "{}\nkei_require_release_binary() {{ :; }}\nkei_preflight_selection() {{ :; }}\nkei_seed_listed_state() {{ :; }}\n",
            repo_file("tests/shell/lib.sh")
        ),
    )
    .unwrap();
    write_executable(
        &root.join("scripts/full-test/time_phase.sh"),
        "#!/bin/bash\nshift 3\nexec \"$@\"\n",
    );
    for smoke in ["run_docker_puid_smoke.sh", "run_docker_packaging_smoke.sh"] {
        write_executable(&root.join("scripts/full-test").join(smoke), "#!/bin/sh\n");
    }
    // Records its arguments; a call ends with a \x01 argument. It reports
    // rootless Docker, where the PUID smoke starts one more container.
    write_executable(
        &bin.join("docker"),
        "#!/bin/bash\nprintf '%s\\0' \"$@\" $'\\1' >>\"$DOCKER_CALLS\"\n[[ \"$1\" != info ]] || echo name=rootless\n[[ \"$*\" != *dummy@example.com* ]] || exit \"$DEFAULT_COMMAND_STATUS\"\n",
    );
    write_executable(
        &bin.join("sleep"),
        "#!/bin/bash\ncase \"$1\" in 0.*) exec /bin/sleep \"$1\" ;; esac\n",
    );
    write_executable(&bin.join("sqlite3"), "#!/bin/sh\n");
    // The packaging smoke starts a server and stops it by its process ID.
    write_executable(
        &bin.join("server-python3"),
        "#!/bin/bash\necho 9 >\"$2/port\"\nexec /bin/sleep 30\n",
    );
    let calls = root.join("docker-calls");
    let run = |program: &[&str], dir: &Path, image: Option<&str>, default_command_status: &str| {
        std::fs::write(&calls, "").unwrap();
        let mut command = Command::new(program[0]);
        command
            .args(&program[1..])
            .current_dir(dir)
            .env_clear()
            .env("PATH", path_with(&bin))
            .env("HOME", root)
            .env("TMPDIR", root.join("tmp"))
            .env("DOCKER_CALLS", &calls)
            .env("DEFAULT_COMMAND_STATUS", default_command_status)
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("ICLOUD_PASSWORD", "fixture-password")
            .env("KEI_LIVE_SKIP_CREATED_BEFORE", "2025-01-02");
        if let Some(image) = image {
            command.env("KEI_DOCKER_IMAGE", image);
        }
        let output = command.output().unwrap();
        let mut recorded: Vec<Vec<String>> = vec![Vec::new()];
        for arg in std::fs::read_to_string(&calls)
            .unwrap()
            .split_terminator('\0')
        {
            if arg == "\u{1}" {
                recorded.push(Vec::new());
            } else {
                recorded.last_mut().unwrap().push(arg.to_owned());
            }
        }
        recorded.pop();
        (output, recorded)
    };
    // Every container a script starts runs the configured image, passed whole.
    let assert_image = |script: &str, recorded: &[Vec<String>], image: &str, last: &str| {
        for call in recorded {
            for part in SPLIT.split(' ') {
                assert!(!call.iter().any(|arg| arg == part), "{script}: {call:?}");
            }
            if call[0] == "run" {
                let named = call.iter().filter(|arg| *arg == image).count();
                assert_eq!(named, 1, "{script}: {call:?}");
            }
        }
        assert!(
            recorded
                .iter()
                .any(|call| call[0] == "run" && call.iter().any(|arg| arg.contains(last))),
            "{script} did not reach {last}: {recorded:?}"
        );
    };

    for (image, expected) in [(Some(SPLIT), SPLIT), (None, "kei:dev")] {
        let (output, recorded) = run(&["just", "test", "docker-full"], root, image, "0");
        assert!(output.status.success(), "{output:?}");
        assert_image(
            "just test docker-full",
            &recorded,
            expected,
            "dummy@example.com",
        );

        let suites = "scripts/full-test/run_shell_suites.sh";
        let (_, recorded) = run(&["bash", suites], root, image, "0");
        assert_image(suites, &recorded, expected, "--downloaded");

        // These stop at the first answer the stub gets wrong, so run them with
        // `set -e` and `exit` off to reach every container they start.
        let every_line = "set() { :; }; exit() { :; }; source \"$0\"";
        let puid = "scripts/full-test/run_docker_puid_smoke.sh";
        let repo = repo_path("");
        let (_, recorded) = run(&["bash", "-c", every_line, puid], &repo, image, "0");
        assert_image(puid, &recorded, expected, "--downloaded");
        let packaging = "scripts/full-test/run_docker_packaging_smoke.sh";
        let every_line = format!("python3() {{ exec server-python3 \"$@\"; }}; {every_line}");
        let (_, recorded) = run(&["bash", "-c", &every_line, packaging], &repo, image, "0");
        assert_image(packaging, &recorded, expected, "KEI_HEALTHCHECK_PORT=9");
        let inspected = recorded.iter().find(|call| call[0] == "inspect").unwrap();
        assert_eq!(inspected.last().unwrap(), expected);
    }
    let (_, recorded) = run(&["bash", "tests/shell/docker.sh"], root, None, "0");
    assert_image(
        "standalone docker.sh",
        &recorded,
        "kei:latest",
        "--downloaded",
    );

    // The image's default command may stop without an account, but exit
    // status 2 means kei refused the command line itself.
    for (status, success) in [("1", true), ("2", false)] {
        let (output, _) = run(&["just", "test", "docker-full"], root, Some(SPLIT), status);
        assert_eq!(output.status.success(), success, "{output:?}");
    }
}

fn shell_block(contents: &str, marker: &str, indentation: &str) -> String {
    contents
        .split_once(marker)
        .unwrap_or_else(|| panic!("missing shell block: {marker}"))
        .1
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with(indentation))
        .filter_map(|line| line.strip_prefix(indentation))
        .collect::<Vec<_>>()
        .join("\n")
}

// Execute the checked-in shell bodies without requiring just on every CI host.
// Stubs record argv; they do not claim to run lint or Rust behavior coverage.
fn run_tooling_shell(body: &str, fail_call: &str) -> (Output, Vec<String>) {
    let temp = tempfile::tempdir().unwrap_or_else(|e| panic!("tooling shell fixture: {e}"));
    let pycache = tempfile::tempdir().unwrap_or_else(|e| panic!("tooling pycache: {e}"));
    for directory in [
        "bin",
        "scripts/ci",
        "tests/shell",
        "docker",
        ".github/scripts",
        ".github/workflows",
    ] {
        std::fs::create_dir_all(temp.path().join(directory)).unwrap();
    }
    let recorder = r#"#!/bin/bash
set -euo pipefail
call=$(printf '%s' "${0##*/}"; printf '\t%s' "$@")
printf '%s\n' "$call" >> "$CALL_LOG"
if [[ "$call" == "${FAIL_CALL:-}" ]]; then exit 23; fi
if [[ "${0##*/}" == python3 && "${1:-}" == -m ]]; then
    [[ "${PYTHONPYCACHEPREFIX:-}" == /* && "$PYTHONPYCACHEPREFIX" != "$PWD/"* ]] || exit 24
fi
if [[ "${0##*/}" == cargo && "${1:-}" == doc ]]; then
    [[ "${RUSTDOCFLAGS:-}" == -Dwarnings ]] || exit 24
fi
"#;
    for name in [
        "cargo",
        "just",
        "bash",
        "python3",
        "shellcheck",
        "shfmt",
        "ruff",
        "actionlint",
        "typos",
    ] {
        write_executable(&temp.path().join("bin").join(name), recorder);
    }
    write_executable(&temp.path().join("scripts/check-contracts"), recorder);
    for file in [
        "scripts/space name.sh",
        "scripts/check-roundtrip-gate.sh",
        "scripts/helper.py",
        "tests/shell/example.sh",
        "docker/entrypoint.sh",
        ".github/scripts/check_workflow_hardening.py",
        ".github/workflows/check.yml",
    ] {
        std::fs::write(temp.path().join(file), "").unwrap();
    }
    let log = temp.path().join("calls");
    std::fs::write(&log, "").unwrap();
    // Keep BASH_SOURCE in its real location for CI scripts that resolve the repository root.
    let script = temp.path().join("scripts/ci/tool-under-test");
    std::fs::write(&script, body).unwrap();
    let output = Command::new("/bin/bash")
        .args(["-euo", "pipefail"])
        .arg(script)
        .current_dir(temp.path())
        .env(
            "PATH",
            format!(
                "{}:{}",
                temp.path().join("bin").display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .env("PYTHONPYCACHEPREFIX", pycache.path())
        .env_remove("RUSTDOCFLAGS")
        .env("CALL_LOG", &log)
        .env("FAIL_CALL", fail_call)
        .output()
        .unwrap_or_else(|e| panic!("execute tooling shell body: {e}"));
    let calls = std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    (output, calls)
}

#[test]
fn local_gate_includes_script_and_workflow_lint_recipes() {
    let justfile = repo_file("justfile");
    let gate = shell_block(&justfile, "\ngate:\n", "    ");
    let static_checks = shell_block(&justfile, "\nstatic-checks:\n", "    ");
    let scripts = shell_block(&justfile, "\nlint-scripts:\n", "    ");
    let workflows = shell_block(&justfile, "\nlint-workflows:\n", "    ");
    let ci_shell = repo_file("scripts/ci/lint.sh");
    let shell_files = "docker/entrypoint.sh\tscripts/check-roundtrip-gate.sh\tscripts/space name.sh\ttests/shell/example.sh";
    let python_files =
        ".github/scripts/check_workflow_hardening.py\tscripts/helper.py\tscripts/check-contracts";
    let script_calls = vec![
        "bash\t-n\tdocker/entrypoint.sh".to_owned(),
        "bash\t-n\tscripts/check-roundtrip-gate.sh".to_owned(),
        "bash\t-n\tscripts/space name.sh".to_owned(),
        "bash\t-n\ttests/shell/example.sh".to_owned(),
        format!("python3\t-m\tpy_compile\t{python_files}"),
        format!("shellcheck\t-x\t-P\ttests/shell:scripts:scripts/full-test\t{shell_files}"),
        format!("shfmt\t-d\t{shell_files}"),
        format!("ruff\tcheck\t{python_files}"),
    ];
    let gate_calls = ["just\tstatic-checks", "just\ttest\toffline"].map(str::to_owned);
    let static_calls = [
        "cargo\tfmt\t--all\t--check",
        "cargo\tclippy\t--all-targets\t--all-features\t--\t-D\twarnings",
        "cargo\tclippy\t--all-targets\t--no-default-features\t--\t-D\twarnings",
        "cargo\tdoc\t--no-deps\t--all-features",
        "cargo\tfetch\t--locked",
        "cargo\tdeny\tcheck",
        "just\tlint-workflows",
        "just\tlint-scripts",
        "check-contracts\t",
        "typos\t",
        "bash\tscripts/check-roundtrip-gate.sh",
        "python3\tscripts/fixtures/check_live_selection.py",
    ]
    .map(str::to_owned);
    let workflow_calls = [
        "python3\t.github/scripts/check_workflow_hardening.py",
        "python3\t-m\tpy_compile\t.github/scripts/check_workflow_hardening.py",
        "actionlint\t.github/workflows/check.yml",
    ]
    .map(str::to_owned);
    let mut ci_calls = script_calls.clone();
    ci_calls.push("actionlint\t.github/workflows/check.yml".to_owned());
    for (body, required) in [
        (&gate, gate_calls.as_slice()),
        (&static_checks, static_calls.as_slice()),
        (&scripts, script_calls.as_slice()),
        (&workflows, workflow_calls.as_slice()),
        (&ci_shell, ci_calls.as_slice()),
    ] {
        let (output, calls) = run_tooling_shell(body, "");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(calls, required, "required tool dispatch changed");
        for call in required {
            let (output, calls) = run_tooling_shell(body, call);
            assert_eq!(output.status.code(), Some(23), "must propagate {call}");
            assert_eq!(calls.last(), Some(call), "must stop after {call}");
        }
        // A semicolon/newline change in a Bash loop must preserve its argv contract.
        let formatted = body.replace("; do\n", "\ndo\n");
        let (output, calls) = run_tooling_shell(&formatted, "");
        assert!(output.status.success());
        assert_eq!(calls, required);
    }
    let omitted_dispatch = static_checks.replace("just lint-scripts", "true");
    assert_ne!(omitted_dispatch, static_checks);
    let (output, calls) = run_tooling_shell(&omitted_dispatch, "");
    assert!(output.status.success());
    assert!(!calls.iter().any(|call| call == "just\tlint-scripts"));
    assert_ne!(
        calls, static_calls,
        "omitted dispatch must fail the same argv check"
    );
}

#[test]
fn copies_stress_runner_rejects_missing_ignored_tests_and_zero_execution() {
    let temp = tempfile::tempdir().unwrap();
    let cargo = temp.path().join("cargo");
    write_executable(
        &cargo,
        r#"#!/bin/bash
set -euo pipefail
printf '%s\n' "$*" >> "$CALL_LOG"
if [[ " $* " == *" --no-run "* ]]; then
    printf '{"reason":"compiler-artifact","profile":{"test":true},"target":{"kind":["lib"]},"executable":"%s"}\n' "$0"
    exit 0
fi
if [[ " $* " == *" --list "* ]]; then
    if [[ "$MODE" != missing ]]; then printf '%s: test\n' "$1"; fi
    exit 0
fi
case "$MODE" in
    fail) exit 23 ;;
    zero) echo 'test result: ok. 0 passed; 0 failed; 0 ignored;' ;;
    *) echo 'test result: ok. 1 passed; 0 failed; 0 ignored;' ;;
esac
"#,
    );
    let runner = repo_path("scripts/test-copies-stress.sh");
    for (mode, check_only, success, calls) in [
        ("missing", true, false, 2),
        ("missing", false, false, 2),
        ("ok", true, true, 2),
        ("ok", false, true, 3),
        ("zero", false, false, 3),
        ("fail", false, false, 3),
    ] {
        let log = temp.path().join("calls");
        std::fs::write(&log, "").unwrap();
        let mut command = Command::new("bash");
        command
            .arg(&runner)
            .env("CARGO", &cargo)
            .env("MODE", mode)
            .env("CALL_LOG", &log);
        if check_only {
            command.arg("--check");
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.success(), success, "{mode}: {output:?}");
        let actual = std::fs::read_to_string(&log).unwrap();
        assert_eq!(actual.lines().count(), calls, "{mode}: {actual}");
        let mut invocations = actual.lines();
        assert_eq!(
            invocations.next(),
            Some("test --locked --all-features --lib --no-run --message-format=json")
        );
        for call in invocations {
            assert!(call.starts_with("sync_core::tests::stress::copies_stress_"));
            assert!(call.contains(" --ignored --exact "));
        }
    }
}

#[test]
fn contributor_docs_match_current_gate() {
    let contributing = repo_file("CONTRIBUTING.md");
    assert!(contributing.contains("just gate"));
    assert!(policy_link_resolves(
        &contributing,
        "justfile",
        &repo_file("justfile")
    ));
    assert!(policy_link_resolves(
        &contributing,
        "tests/README.md#running",
        &repo_file("tests/README.md"),
    ));
    assert!(policy_link_resolves(
        &repo_file(".github/pull_request_template.md"),
        "https://github.com/rhoopr/kei/blob/HEAD/CONTRIBUTING.md#workflow",
        &contributing,
    ));
}

#[test]
fn review_scope_reports_exact_diff_and_workspace() {
    let temp = tempfile::tempdir().expect("review scope tempdir");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).expect("create fixture repo");

    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Kei Test"]);
    run_git(&repo, &["config", "user.email", "kei-test@example.invalid"]);
    std::fs::write(repo.join("tracked.txt"), "base\n").expect("write base file");
    run_git(&repo, &["add", "tracked.txt"]);
    run_git(&repo, &["commit", "-m", "base"]);
    let base = run_git(&repo, &["rev-parse", "HEAD"]);

    run_git(&repo, &["checkout", "-b", "feature"]);
    std::fs::write(repo.join("tracked.txt"), "feature\n").expect("write feature file");
    std::fs::write(repo.join("added.txt"), "added\n").expect("write added file");
    run_git(&repo, &["add", "tracked.txt", "added.txt"]);
    run_git(&repo, &["commit", "-m", "feature"]);
    let head = run_git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("tracked.txt"), "workspace\n").expect("write workspace file");
    std::fs::write(repo.join("untracked.txt"), "untracked\n").expect("write untracked file");

    let run_scope = || {
        Command::new(repo_path("scripts/just/review-scope.sh"))
            .arg("BASE=main")
            .current_dir(&repo)
            .output()
            .expect("run review scope helper")
    };

    let current = run_scope();
    assert!(
        current.status.success(),
        "review scope failed: {}",
        String::from_utf8_lossy(&current.stderr)
    );
    let current = command_text(&current);
    for expected in [
        "base_ref: main",
        &format!("base: {base}"),
        &format!("merge_base: {base}"),
        &format!("head: {head}"),
        "commits: 1",
        "A\tadded.txt",
        "M\ttracked.txt",
        " M tracked.txt",
        "?? untracked.txt",
    ] {
        assert!(
            current.contains(expected),
            "review scope output missing {expected}:\n{current}"
        );
    }
    assert!(!current.contains("validation"), "{current}");
}

#[test]
fn roundtrip_gate_wants_a_round_trip_test_for_a_serializer_change() {
    const SERIALIZER: &str = "pub fn to_toml(&self) -> String { String::new() }\n";
    const ROUND_TRIP: &str = "#[test]\nfn thing_round_trip() {}\n";
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    for dir in ["src", "tests"] {
        std::fs::create_dir(repo.join(dir)).unwrap();
    }
    run_git(repo, &["init", "-b", "main"]);
    run_git(repo, &["config", "user.name", "Kei Test"]);
    run_git(repo, &["config", "user.email", "kei-test@example.invalid"]);
    std::fs::write(repo.join("src/lib.rs"), "// base\n").unwrap();
    std::fs::write(repo.join("tests/base.rs"), "").unwrap();
    run_git(repo, &["add", "."]);
    run_git(repo, &["commit", "-m", "base"]);
    let gate = |source: &str, test: &str, env: &[(&str, &str)]| {
        run_git(repo, &["checkout", "-B", "feature", "main"]);
        std::fs::write(repo.join("src/lib.rs"), source).unwrap();
        std::fs::write(repo.join("tests/thing.rs"), test).unwrap();
        run_git(repo, &["add", "."]);
        run_git(repo, &["commit", "-m", "feature"]);
        let output = Command::new("bash")
            .arg(repo_path("scripts/check-roundtrip-gate.sh"))
            .current_dir(repo)
            .env_remove("CI")
            .env_remove("GITHUB_ACTIONS")
            .env_remove("KEI_SKIP_ROUNDTRIP_GATE")
            .env("KEI_ROUNDTRIP_BASE", "main")
            .envs(env.iter().copied())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (output.status.code(), stderr)
    };

    let (status, stderr) = gate(SERIALIZER, "#[test]\nfn unrelated() {}\n", &[]);
    assert_eq!(status, Some(1), "{stderr}");
    assert!(stderr.contains(SERIALIZER.trim()), "{stderr}");
    for (source, test, env) in [
        (SERIALIZER, ROUND_TRIP, &[][..]),
        ("pub fn other() {}\n", "", &[]),
        (SERIALIZER, "", &[("KEI_SKIP_ROUNDTRIP_GATE", "1")]),
    ] {
        let (status, stderr) = gate(source, test, env);
        assert_eq!(status, Some(0), "{source}{test}{env:?}: {stderr}");
    }
    // Only a local checkout may lack the base branch.
    for (env, expected) in [
        (&[("KEI_ROUNDTRIP_BASE", "gone")][..], 0),
        (&[("KEI_ROUNDTRIP_BASE", "gone"), ("CI", "true")], 1),
    ] {
        let (status, stderr) = gate(SERIALIZER, "", env);
        assert_eq!(status, Some(expected), "{env:?}: {stderr}");
        assert!(stderr.contains("'gone' not found"), "{stderr}");
    }
}

#[test]
fn bug_report_template_accepts_local_reports_and_keeps_redaction_guidance() {
    let bug = repo_file(".github/ISSUE_TEMPLATE/bug_report.yml");

    for expected in [
        "ADP disabled and web access enabled",
        "ADP enabled or web access disabled",
        "Local-only issue / not applicable",
        "- Unsure",
        "Redact Apple IDs, passwords, session cookies, bearer tokens, webhook URLs",
    ] {
        assert!(
            bug.contains(expected),
            "bug report template must keep triage and redaction guidance: {expected}"
        );
    }
}

#[test]
fn production_source_only_excludes_leading_file_level_test_gate() {
    let production = "fn owner() { payload.downcast_ref::<String>(); }\n";
    assert_eq!(
        production_source(&format!("#![cfg(test)]\n{production}")),
        ""
    );
    for source in [
        production.to_string(),
        format!("mod nested {{\n#![cfg(test)]\n}}\n{production}"),
        format!("fn first() {{}}\n#![cfg(test)]\n{production}"),
        format!("const TEXT: &str = \"#![cfg(test)]\";\n{production}"),
        format!("// #![cfg(test)]\n{production}"),
    ] {
        assert_eq!(production_source(&source), source);
    }
}

#[test]
fn typed_error_downcasts_stay_in_named_classifier_boundaries() {
    let allowed = [
        "classify_cli_parse_exit",
        "classify_conditional_publish_error",
        "classify_exit_error",
        "classify_heif_layout_refusal",
        "classify_heif_metadata_limit",
        "classify_state_full_error",
        "classify_support_error",
        "is_busy_error",
        "is_lasting_refusal",
        "is_network_failure",
        "is_session_error",
    ]
    .into_iter()
    .map(String::from)
    .collect::<BTreeSet<_>>();
    let mut files = Vec::new();
    rust_files_under(&repo_path("src"), &mut files);

    let mut observed = BTreeSet::new();
    let mut violations = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let prod = production_source(&source);
        let mut current_fn: Option<String> = None;

        for (index, line) in prod.lines().enumerate() {
            if let Some(name) = function_name(line) {
                current_fn = Some(name);
            }
            if line.contains("downcast_ref::<") || line.contains(".downcast::<") {
                let Some(name) = current_fn.as_deref() else {
                    violations.push(format!(
                        "{}:{} downcast outside a function: {}",
                        path.strip_prefix(env!("CARGO_MANIFEST_DIR"))
                            .unwrap_or(path.as_path())
                            .display(),
                        index + 1,
                        line.trim()
                    ));
                    continue;
                };
                if allowed.contains(name) {
                    observed.insert(name.to_string());
                } else {
                    violations.push(format!(
                        "{}:{} downcast in {name}: {}",
                        path.strip_prefix(env!("CARGO_MANIFEST_DIR"))
                            .unwrap_or(path.as_path())
                            .display(),
                        index + 1,
                        line.trim()
                    ));
                }
            }
        }
    }

    assert!(
        violations.is_empty(),
        "production typed-error downcasts must stay in named classifiers or documented owner boundaries:\n{}",
        violations.join("\n")
    );
    assert_eq!(
        observed, allowed,
        "classifier inventory changed; update the #587 boundary list deliberately"
    );
}

/// The release binary the live scripts run, on a library with one photo. It
/// records every call and saves copies in a state file with kei's own tables.
const LIVE_KEI: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, shutil, sqlite3, sys, tomllib

args, env = sys.argv[1:], os.environ
config = {}
if "--config" in args:
    config = tomllib.loads(pathlib.Path(args[args.index("--config") + 1]).read_text())
data = pathlib.Path(env.get("KEI_DATA_DIR") or config["data_dir"])
state = data / f"{env['SLUG']}.sync.db"
with open(env["CALLS"], "a") as calls:
    print(json.dumps([args, str(data), state.exists(), config]), file=calls)
if args[0] == env.get("FAIL"):
    sys.exit(f"{args[0]} broke") if "FAIL_STATUS" not in env else sys.exit(int(env["FAIL_STATUS"]))
if "--only-print-filenames" in args:
    print("controlled.JPG")
if args[0] not in ("sync", "import-existing") or "--only-print-filenames" in args:
    sys.exit()
dry = "--dry-run" in args
if not state.exists():
    shutil.copyfile(env["TABLES"], state)
if config["filters"]["skip_created_before"] == "2999-01-01":
    sys.exit()  # The listing selects nothing.
photo = pathlib.Path(config["download"]["directory"]) / "IMG_0001.JPG"
db = sqlite3.connect(state)
saved = db.execute("SELECT COUNT(*) FROM files").fetchone()[0]
found = photo.exists()
if not saved and not dry:
    if args[0] == "sync":
        photo.write_bytes(b"photo")
    zone = env.get("ZONE", "PrimarySync")
    title = env.get("TITLE", config["filters"]["albums"][0])
    db.execute("INSERT INTO albums (zone, name, title, is_folder, deleted) VALUES (?, 'ALBUM', ?, 0, 0)", (zone, title))
    db.execute("INSERT INTO files (zone, asset, rendition, album, path, size, checksum, sha256, state)"
               " VALUES (?, 'ASSET', 'original', 'ALBUM', 'IMG_0001.JPG', 5, 'sum', 'sha', 'done')", (zone,))
    db.commit()
new = int(not saved and found)
if args[0] == "sync":
    print(f"INFO Library synced zone=PrimarySync downloaded={int(not saved and not found)} adopted={new}", file=sys.stderr)
else:
    print(f"Local files that match a photo: {new}" if dry else f"Adopted {new} existing local files.")
    print(f"Already recorded: {saved}\nCopies with no local file yet: 3")
"#;

/// A checkout that holds only the live scripts, with [`LIVE_KEI`] as its
/// release build. Nothing it runs can reach iCloud or real kei data.
struct LiveScripts {
    temp: tempfile::TempDir,
}

struct LiveCall {
    args: Vec<String>,
    data: PathBuf,
    /// The data folder already held a state file.
    state: bool,
    config: serde_json::Value,
}

impl LiveScripts {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for dir in [
            "bin",
            "scripts/full-test",
            "target/release",
            "tests/shell",
            "tests/data",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "scripts/full-test/cargo_target_dir.sh",
            "scripts/full-test/run_cross_zone_album_hydration.sh",
            "scripts/full-test/run_live_import_rehearsal.sh",
            "scripts/full-test/run_live_smokes.sh",
            "tests/shell/lib.sh",
            "tests/data/live-selection.toml",
        ] {
            std::fs::copy(repo_path(file), root.join(file)).unwrap();
        }
        run_git(root, &["init"]);
        write_executable(
            &root.join("scripts/full-test/time_phase.sh"),
            "#!/bin/bash\n[[ $1 == --live && $3 == -- ]] || exit 90\nshift 3\nexec \"$@\"\n",
        );
        write_executable(&root.join("target/release/kei"), LIVE_KEI);
        write_executable(
            &root.join("bin/sqlite3"),
            "#!/usr/bin/env python3\nimport sqlite3, sys\n_, readonly, path, sql = sys.argv\nassert readonly == '-readonly'\nfor row in sqlite3.connect(f'file:{path}?mode=ro', uri=True).execute(sql):\n    print(*row, sep='|')\n",
        );
        let tables = rusqlite::Connection::open(root.join("tables.db")).unwrap();
        for sql in repo_file("src/sync_core/state.rs")
            .split(": &str = \"\n")
            .skip(1)
            .filter_map(|rest| rest.split("\n\";").next())
            .filter(|sql| sql.contains("CREATE TABLE"))
        {
            tables.execute_batch(sql).unwrap();
        }
        Self { temp }
    }

    fn tmp(&self) -> PathBuf {
        self.temp.path().join("tmp")
    }

    fn run(&self, script: &str, env: &[(&str, &str)]) -> (Output, Vec<LiveCall>) {
        let root = self.temp.path();
        let calls = root.join("calls");
        std::fs::write(&calls, "").unwrap();
        let mut command = Command::new("bash");
        command
            .current_dir(root)
            .env_clear()
            .env("PATH", path_with(&root.join("bin")))
            .env("HOME", root)
            .env("TMPDIR", self.tmp())
            .env("PROJECT_DIR", root)
            .env("CALLS", &calls)
            .env("TABLES", root.join("tables.db"))
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("ICLOUD_PASSWORD", "fixture-password")
            .env("KEI_LIVE_SKIP_CREATED_BEFORE", "2025-01-02")
            .envs(env.iter().copied())
            .args([
                "-c",
                "source tests/shell/lib.sh; SLUG=$(kei_user_slug) exec bash \"$0\"",
            ])
            .arg(format!("scripts/full-test/{script}"));
        let output = command.output().unwrap();
        let calls = std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .map(|line| {
                let (args, data, state, config) = serde_json::from_str(line).unwrap();
                LiveCall {
                    args,
                    data,
                    state,
                    config,
                }
            })
            .collect();
        (output, calls)
    }
}

/// The bounded selection every live check shares, as kei reads it.
fn shared_live_filters() -> serde_json::Value {
    let shared = repo_file("tests/data/live-selection.toml");
    let mut selection: toml::Table = shared.parse().unwrap();
    let filters = selection.get_mut("filters").unwrap();
    let bound = toml::toml! { skip_created_before = "2025-01-02" };
    filters.as_table_mut().unwrap().extend(bound);
    serde_json::to_value(filters).unwrap()
}

#[test]
fn live_import_smoke_uses_toml_directory() {
    let live = LiveScripts::new();
    let (output, calls) = live.run("run_live_smokes.sh", &[]);
    assert!(output.status.success(), "{output:?}");
    for call in &calls {
        assert_kei_parses(&call.args);
        assert!(
            call.data.starts_with(live.temp.path()) && !call.data.ends_with(".test-cookies"),
            "{:?}",
            call.data
        );
    }
    let import = calls
        .iter()
        .find(|call| call.args[0] == "import-existing")
        .unwrap();
    assert_eq!(import.args[1..3], ["--dry-run", "--config"]);
    assert!(import.state, "the import smoke needs the listed catalog");
    assert_eq!(
        import.config["download"]["directory"].as_str(),
        live.tmp().join("photos-test").to_str()
    );
    assert_eq!(import.config["filters"], shared_live_filters());

    // Nothing is missing from the folder this run just seeded, so any
    // failure of verify fails the smoke.
    for status in ["1", "2", "101"] {
        let env = [("FAIL", "verify"), ("FAIL_STATUS", status)];
        let (output, _) = live.run("run_live_smokes.sh", &env);
        assert!(!output.status.success(), "verify exit {status}: {output:?}");
    }
}

#[test]
fn live_import_rehearsal_uses_shared_bounded_selection() {
    let live = LiveScripts::new();
    let (output, calls) = live.run("run_live_import_rehearsal.sh", &[]);
    assert!(output.status.success(), "{output:?}");
    let listing = calls
        .iter()
        .position(|call| call.args.contains(&"--only-print-filenames".to_owned()))
        .unwrap();
    let steps = &calls[listing + 1..];
    let commands: Vec<(String, &str)> = steps
        .iter()
        .map(|call| {
            let folder = call.data.file_name().unwrap().to_str().unwrap();
            (call.args[..call.args.len() - 1].join(" "), folder)
        })
        .collect();
    let dry_run = "import-existing --dry-run --no-progress-bar --config";
    assert_eq!(
        commands,
        [
            ("sync --no-progress-bar --config", "sync-data"),
            (dry_run, "import-data"),
            ("import-existing --no-progress-bar --config", "import-data"),
            (dry_run, "import-data"),
            ("sync --no-progress-bar --config", "import-data"),
        ]
        .map(|(command, folder)| (command.to_owned(), folder))
    );
    for call in steps {
        assert_kei_parses(&call.args);
        assert!(call.state, "every step starts from the listed catalog");
        assert_eq!(call.config["filters"], shared_live_filters());
        assert_eq!(call.config["download"], steps[0].config["download"]);
    }

    let (output, calls) = live.run(
        "run_live_import_rehearsal.sh",
        &[("FAIL", "import-existing")],
    );
    assert_eq!(output.status.code(), Some(1));
    let imports = calls
        .iter()
        .filter(|call| call.args[0] == "import-existing")
        .count();
    assert_eq!(imports, 1, "the rehearsal stops at the first failure");
    assert!(
        command_text(&output).contains("import-existing broke"),
        "the failed command's output must be shown: {output:?}"
    );
}

#[test]
fn live_import_rehearsal_validates_known_receipts_and_repeat_counts() {
    let script = repo_file("scripts/full-test/run_live_import_rehearsal.sh");
    let validator = script
        .split_once("<<'PY'\n")
        .unwrap()
        .1
        .split_once("\nPY")
        .unwrap()
        .0;
    for (case, error) in [
        ("healthy", ""),
        ("empty_seed", "seed sync recorded no saved copies"),
        ("dry_miss", "dry run must find every seed file"),
        ("refused", "no seed path may hold another file"),
        ("real_short", "import must adopt every seed file"),
        ("repeat_new", "repeat must find them recorded"),
        ("planned_changed", "the planned copies changed"),
        ("dry_write", "dry run changed the import state"),
        ("repeat_rows", "repeat dry run changed the import state"),
        ("identity", "import receipts must equal the seed's"),
        ("checksum", "import receipts must equal the seed's"),
        ("path", "import receipts must equal the seed's"),
        (
            "sync_download",
            "sync after import must neither download nor adopt",
        ),
        (
            "sync_adopt",
            "sync after import must neither download nor adopt",
        ),
        ("no_sync_line", "logged no downloaded count"),
        ("no_summary", "printed no matched count"),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (seed, import, work) = (
            root.path().join("seed"),
            root.path().join("import"),
            root.path().join("work"),
        );
        let seed_count = if case == "empty_seed" { 0 } else { 2 };
        for directory in [&seed, &import] {
            std::fs::create_dir(directory).unwrap();
            let connection = rusqlite::Connection::open(directory.join("account.sync.db")).unwrap();
            connection
                .execute_batch(
                    "CREATE TABLE files(zone TEXT, asset TEXT, rendition TEXT, album TEXT,
                         path TEXT, sha256 TEXT, state TEXT, wanted INTEGER)",
                )
                .unwrap();
            for index in 0..seed_count {
                let mut row = [
                    "PrimarySync".to_owned(),
                    format!("asset-{index}"),
                    "original".to_owned(),
                    String::new(),
                    format!("2025/01/02/{index}.JPG"),
                    format!("{index:064}"),
                ];
                if directory == &import {
                    match case {
                        "identity" if index == 0 => row[1] = "foreign".to_owned(),
                        "checksum" if index == 0 => row[5] = "f".repeat(64),
                        "path" if index == 0 => row[4] = "2025/01/02/other.JPG".to_owned(),
                        _ => {}
                    }
                }
                connection
                    .execute(
                        "INSERT INTO files VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'done', 1)",
                        rusqlite::params_from_iter(&row),
                    )
                    .unwrap();
            }
        }
        std::fs::create_dir(&work).unwrap();
        let summary = |dry: bool, matched: u64, already: u64, missing: u64, refused: u64| {
            let mut text = if dry {
                format!(
                    "Dry run: the state database was not changed.\n  Local files that match a photo: {matched}\n  Already recorded:               {already}\n  Copies with no local file yet:  {missing}\n"
                )
            } else {
                format!(
                    "Adopted {matched} existing local files.\n  Already recorded:              {already}\n  Copies with no local file yet: {missing} (run `kei sync` to download them)\n"
                )
            };
            if refused > 0 {
                text.push_str(&format!(
                    "  Could not adopt:               {refused} (a different file is at the planned path)\n"
                ));
            }
            text
        };
        let n = seed_count;
        let outputs = [
            (
                "import-dry-run.out",
                summary(true, if case == "dry_miss" { n - 1 } else { n }, 0, 5, 0),
            ),
            (
                "import-real.out",
                if case == "no_summary" {
                    "Import finished.\n".to_owned()
                } else {
                    summary(
                        false,
                        if case == "real_short" { n - 1 } else { n },
                        0,
                        5,
                        u64::from(case == "refused"),
                    )
                },
            ),
            (
                "import-repeat-dry-run.out",
                summary(
                    true,
                    u64::from(case == "repeat_new"),
                    n,
                    if case == "planned_changed" { 6 } else { 5 },
                    0,
                ),
            ),
        ];
        for (name, text) in outputs {
            std::fs::write(work.join(name), text).unwrap();
        }
        let sync = match case {
            "no_sync_line" => "INFO kei::sync_core::runner: Backup status saved=2\n".to_owned(),
            _ => format!(
                "INFO kei::sync_core::runner: Library synced zone=PrimarySync pages=1 \x1b[3mdownloaded\x1b[0m\x1b[2m=\x1b[0m{} adopted={}\n",
                u64::from(case == "sync_download"),
                u64::from(case == "sync_adopt")
            ),
        };
        std::fs::write(work.join("import-sync.err"), sync).unwrap();
        for (name, rows) in [
            ("before-import.json", "[]"),
            (
                "after-dry-run.json",
                if case == "dry_write" { "[[1]]" } else { "[]" },
            ),
            ("after-real.json", "[[\"real\"]]"),
            (
                "after-repeat.json",
                if case == "repeat_rows" {
                    "[[\"other\"]]"
                } else {
                    "[[\"real\"]]"
                },
            ),
        ] {
            std::fs::write(work.join(name), rows).unwrap();
        }
        let output = Command::new("python3")
            .args(["-c", validator])
            .arg(&seed)
            .arg(&import)
            .arg(&work)
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            error.is_empty(),
            "{case}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        if !error.is_empty() {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(error),
                "{case}: wrong refusal: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn local_runner_cross_zone_album_phase_is_opt_in_and_checks_source_zone() {
    let runner = repo_file("scripts/full-test/run_local_release.sh");
    let readme = repo_file("tests/README.md");

    assert!(
        runner.contains(r#"if [[ -n "${KEI_FULL_TEST_CROSS_ZONE_ALBUM:-}" ]]; then"#),
        "cross-zone live phase must stay opt-in"
    );
    assert!(
        runner.contains(
            "phase --live live_cross_zone_album -- scripts/full-test/run_cross_zone_album_hydration.sh"
        ),
        "cross-zone album phase must use live phase wrapping for prereq and rate-limit handling"
    );
    assert!(
        readme.contains("KEI_FULL_TEST_CROSS_ZONE_ALBUM"),
        "tests README must document the opt-in cross-zone fixture"
    );

    let live = LiveScripts::new();
    for (zone, title, success) in [
        ("PrimarySync", "Trip's end", false),
        ("SharedSync-1", "Trip's end", true),
        ("SharedSync-1", "Another album", false),
    ] {
        let (output, calls) = live.run(
            "run_cross_zone_album_hydration.sh",
            &[
                ("KEI_FULL_TEST_CROSS_ZONE_ALBUM", "Trip's end"),
                ("ZONE", zone),
                ("TITLE", title),
            ],
        );
        assert_eq!(output.status.success(), success, "{zone}: {output:?}");
        assert_eq!(calls.len(), 1, "{zone}");
        assert_eq!(calls[0].config["filters"]["libraries"][0], "all");
        let saved = if success { 1 } else { 0 };
        assert!(
            command_text(&output).contains(&format!("cross_zone_downloaded={saved}\n")),
            "{zone}: {output:?}"
        );
    }
}

#[test]
fn local_runner_cross_zone_album_requires_fixed_date_before_auth_and_preserves_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let bin = root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir_all(root.join("tests/shell")).unwrap();
    let library = format!(
        "{}\n{}",
        repo_file("tests/shell/lib.sh"),
        r#"
kei_require_env() { printf 'auth\n' >> "$CALLS"; }
kei_require_release_binary() { printf 'build\n' >> "$CALLS"; }
kei_release_bin() { printf '%s/kei' "$FIXTURE_BIN"; }
kei_copy_session_without_state() { printf 'session\n' >> "$CALLS"; }
"#
    );
    std::fs::write(root.join("tests/shell/lib.sh"), library).unwrap();
    write_executable(
        &bin.join("git"),
        "#!/bin/sh\nprintf '%s' \"$FIXTURE_ROOT\"\n",
    );
    write_executable(&bin.join("sqlite3"), "#!/bin/sh\nexit 99\n");
    // Stop at the would-be binary boundary. No real binary, credentials,
    // provider calls or host services are used by this harness proof.
    write_executable(
        &bin.join("kei"),
        "#!/bin/bash\n[[ $1 == sync && $2 == --no-progress-bar && $3 == --config ]] || exit 98\ncp \"$4\" \"$CAPTURED_CONFIG\"\nexit 77\n",
    );
    let calls = root.join("calls");
    let captured = root.join("captured.toml");
    for (value, upper) in [
        (None, None),
        (Some(""), None),
        (Some("30d"), None),
        (Some("2025-02-30"), None),
        (Some("2025-01-02"), Some("")),
        (Some("2025-01-02"), Some("3d")),
        (Some("2025-01-02"), Some("2025-02-30")),
        (Some("2025-01-02"), Some("2025-01-01")),
        (Some("2025-01-02"), None),
        (Some("2025-01-02"), Some("2025-01-03")),
    ] {
        std::fs::write(&calls, "").unwrap();
        if captured.exists() {
            std::fs::remove_file(&captured).unwrap();
        }
        let mut command = Command::new("bash");
        command
            .arg(repo_path(
                "scripts/full-test/run_cross_zone_album_hydration.sh",
            ))
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("FIXTURE_ROOT", root)
            .env("FIXTURE_BIN", &bin)
            .env("CALLS", &calls)
            .env("CAPTURED_CONFIG", &captured)
            .env("TMPDIR", root)
            .env("ICLOUD_USERNAME", "synthetic@example.invalid")
            .env("KEI_FULL_TEST_CROSS_ZONE_ALBUM", "Cross-zone fixture")
            .env_remove("KEI_LIVE_SKIP_CREATED_BEFORE")
            .env_remove("KEI_LIVE_SKIP_CREATED_AFTER");
        if let Some(value) = value {
            command.env("KEI_LIVE_SKIP_CREATED_BEFORE", value);
        }
        if let Some(upper) = upper {
            command.env("KEI_LIVE_SKIP_CREATED_AFTER", upper);
        }
        let output = command.output().unwrap();
        if value == Some("2025-01-02") && [None, Some("2025-01-03")].contains(&upper) {
            assert_eq!(output.status.code(), Some(77), "{output:?}");
            assert_eq!(
                std::fs::read_to_string(&calls).unwrap(),
                "auth\nbuild\nsession\n"
            );
            let config: toml::Table = std::fs::read_to_string(&captured).unwrap().parse().unwrap();
            assert_eq!(
                config["filters"]["skip_created_before"].as_str(),
                Some("2025-01-02")
            );
            assert_eq!(
                config["filters"]["albums"].as_array().unwrap(),
                &[toml::Value::String("Cross-zone fixture".into())]
            );
            assert_eq!(
                config["filters"]["libraries"].as_array().unwrap(),
                &[toml::Value::String("all".into())]
            );
            assert_eq!(config["filters"]["unfiled"].as_bool(), Some(false));
            assert_eq!(
                config["filters"]
                    .get("skip_created_after")
                    .and_then(toml::Value::as_str),
                upper
            );
        } else {
            assert_eq!(output.status.code(), Some(64), "{value:?}: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(
                stderr.contains("explicit fixed YYYY-MM-DD")
                    || stderr.contains("lower date must not be after")
            );
            assert!(
                std::fs::read_to_string(&calls).unwrap().is_empty(),
                "invalid bound reached auth/build/session"
            );
            assert!(!captured.exists());
        }
    }
}

#[test]
fn live_state_machine_download_oracle_reads_each_library_summary() {
    let script = repo_file("tests/shell/state-machine.sh");
    let helper = script
        .split_once("downloaded_is() {")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let line = |downloaded: &str| {
        format!(
            "INFO kei::sync_core::runner: Library synced zone=PrimarySync pages=1 \x1b[3mdownloaded\x1b[0m\x1b[2m=\x1b[0m{downloaded} adopted=0"
        )
    };
    let two_libraries = format!("{}\n{}", line("1"), line("0"));
    for (output, expected, success) in [
        (line("0"), "0", true),
        (line("1"), "0", false),
        (line("1"), "1", true),
        (two_libraries.clone(), "1", true),
        (two_libraries, "0", false),
        // Another line's count, or no summary at all, proves nothing.
        (
            "INFO kei::sync_core::drain: Saved copies downloaded=0".to_owned(),
            "0",
            false,
        ),
        (String::new(), "0", false),
    ] {
        let command = format!(
            "source \"$PROJECT_DIR/tests/shell/lib.sh\"\ndownloaded_is() {{{helper}\n}}\ndownloaded_is \"$EXPECTED\""
        );
        let result = Command::new("bash")
            .args(["-c", &command])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("OUTPUT", &output)
            .env("EXPECTED", expected)
            .output()
            .unwrap();
        assert_eq!(
            result.status.success(),
            success,
            "{output:?} expecting {expected}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn local_runner_offline_dispatch_preserves_features_and_checks_scenario_filters() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let scripts = root.join("scripts/test-scenarios");
    let bin = root.join("bin");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(root.join("justfile"), repo_file("justfile")).unwrap();
    write_executable(
        &root.join("scripts/require-tests.sh"),
        &repo_file("scripts/require-tests.sh"),
    );
    let mut catalog = String::new();
    for entry in std::fs::read_dir(repo_path("scripts/test-scenarios")).unwrap() {
        let entry = entry.unwrap();
        let contents = std::fs::read_to_string(entry.path()).unwrap();
        write_executable(&scripts.join(entry.file_name()), &contents);
        for line in contents.lines() {
            if let Some(call) = line.strip_prefix("run_scenario_test ") {
                let (_, filter) = call.split_once(' ').unwrap();
                catalog.push_str(&format!("fixture::{filter}: test\n"));
            }
        }
    }
    std::fs::write(root.join("catalog"), catalog).unwrap();
    write_executable(
        &bin.join("cargo"),
        r#"#!/bin/bash
set -euo pipefail
call=$(printf '%s' "$1"; shift; printf '\t%s' "$@")
printf '%s\n' "$call" >> "$CALL_LOG"
[[ "$call" != "${FAIL_CALL:-}" ]] || exit 23
if [[ "${EXPECT_OFFLINE_ENV_ISOLATION:-0}" == 1 ]]; then
    for key in ICLOUD_USERNAME ICLOUD_PASSWORD KEI_DATA_DIR KEI_CONFIG KEI_PASSWORD_FILE KEI_PASSWORD_COMMAND; do
        [[ ! -v "$key" ]] || exit 24
    done
fi
if [[ "$call" == *--list ]]; then
    [[ "${EMPTY_CATALOG:-0}" != 1 ]] || exit 0
    cat "$CATALOG"
elif [[ "$call" == *removed_test* ]]; then
    echo "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.01s"
else
    echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
fi
"#,
    );
    let log = root.join("calls");
    let run = |args: &[&str], fail: &str, empty: bool| {
        std::fs::write(&log, "").unwrap();
        let output = Command::new("just")
            .args(args)
            .current_dir(root)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("CARGO", bin.join("cargo"))
            .env("CALL_LOG", &log)
            .env("CATALOG", root.join("catalog"))
            .env("FAIL_CALL", fail)
            .env("EMPTY_CATALOG", if empty { "1" } else { "0" })
            .env("ICLOUD_USERNAME", "fixture-bootstrap@example.invalid")
            .env("ICLOUD_PASSWORD", "fixture-password")
            .env("KEI_DATA_DIR", root.join("unselected-data"))
            .env("KEI_CONFIG", "unselected-config.toml")
            .env("KEI_PASSWORD_FILE", "unselected-password-file")
            .env("KEI_PASSWORD_COMMAND", "DO_NOT_EXECUTE")
            .env(
                "EXPECT_OFFLINE_ENV_ISOLATION",
                if args == ["test", "offline"] {
                    "1"
                } else {
                    "0"
                },
            )
            .output()
            .unwrap();
        let calls: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        (output, calls)
    };
    let expected = [
        "test\t--all-features",
        "test\t--no-default-features",
        "test\t--lib\t--\t--list",
        "test\t--test\tbranch_static\t--\t--list",
        // scripts/test-scenarios/state-upgrade.sh selects a behavioral test.
        "test\t--test\tbehavioral\t--\t--list",
    ];
    let (output, calls) = run(&["test", "offline"], "", false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(calls, expected);
    for call in expected {
        let (output, calls) = run(&["test", "offline"], call, false);
        assert!(!output.status.success(), "must propagate {call}");
        assert_eq!(calls.last().unwrap(), call);
    }
    let (output, _) = run(&["test", "offline"], "", true);
    assert!(!output.status.success(), "empty catalogs must fail closed");
    assert!(String::from_utf8_lossy(&output.stderr).contains("no tests matched"));
    for args in [
        vec!["test", "scenario"],
        vec!["test", "scenario", "missing"],
    ] {
        let (output, calls) = run(&args, "", false);
        assert!(!output.status.success());
        assert!(calls.is_empty());
    }
    let (output, calls) = run(&["test", "scenarios"], "", false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!calls.is_empty());
    for call in &calls {
        // Each scenario filter is one guarded run; require-tests.sh rejects
        // a filter that runs nothing, so no separate listing call is needed.
        assert!(!call.ends_with("--list"), "unexpected listing: {call}");
        assert!(!call.contains("--features"));
    }
    let first_run = &calls[0];
    let (output, failed_calls) = run(&["test", "scenarios"], first_run, false);
    assert!(!output.status.success());
    assert_eq!(failed_calls.last(), Some(first_run));
    // A stale filter in a real scenario script must fail through the full route.
    let scenario = scripts.join("auth-session.sh");
    let original = std::fs::read_to_string(&scenario).unwrap();
    std::fs::write(
        &scenario,
        format!("{original}\nrun_scenario_test lib removed_test\n"),
    )
    .unwrap();
    let (output, _) = run(&["test", "offline"], "", false);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("filter=removed_test"));
    let (output, _) = run(&["test", "scenarios"], "", false);
    assert!(
        !output.status.success(),
        "a run that selects nothing must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("require-tests: no tests ran for:") && stderr.contains("removed_test"),
        "{stderr}"
    );
    std::fs::write(&scenario, original).unwrap();
    for body in ["#!/bin/bash\nexit 23\n", "#!/bin/bash\nexit 0\n"] {
        write_executable(&scripts.join("list.sh"), body);
        for route in ["offline", "scenarios"] {
            let (output, _) = run(&["test", route], "", false);
            assert!(
                !output.status.success(),
                "failed or empty discovery must reject {route}"
            );
        }
    }
}

#[test]
fn local_runner_live_dispatch_runs_every_live_suite_and_propagates_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let scripts = root.join("scripts/just");
    let bin = root.join("bin");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir_all(root.join("tests/shell")).unwrap();
    std::fs::write(
        root.join("tests/shell/lib.sh"),
        repo_file("tests/shell/lib.sh"),
    )
    .unwrap();
    std::fs::write(root.join("justfile"), repo_file("justfile")).unwrap();
    std::fs::write(
        scripts.join("live-env.sh"),
        repo_file("scripts/just/live-env.sh"),
    )
    .unwrap();
    write_executable(
        &bin.join("cargo"),
        r#"#!/bin/bash
set -euo pipefail
call=$(printf '%s' "$1"; shift; printf '\t%s' "$@")
printf '%s\n' "$call" >> "$CALL_LOG"
[[ "$call" != "${FAIL_CALL:-}" ]] || exit 23
"#,
    );
    let log = root.join("calls");
    let expected = [
        "test\t--all-features\t--test\tsync\t--\t--ignored\t--test-threads=1",
        "test\t--all-features\t--test\tstate_auth\t--\t--ignored\t--test-threads=1",
        "test\t--all-features\t--test\timport_existing_live\t--\t--ignored\t--test-threads=1",
    ];
    for fail in std::iter::once("").chain(expected) {
        std::fs::write(&log, "").unwrap();
        let output = Command::new("just")
            .args(["test", "live"])
            .current_dir(root)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("PROJECT_DIR", root)
            .env("KEI_LIVE_SKIP_CREATED_BEFORE", "2025-01-02")
            .env("KEI_LIVE_SKIP_CREATED_AFTER", "2025-01-03")
            .env_remove("ICLOUD_PASSWORD")
            .env("CALL_LOG", &log)
            .env("FAIL_CALL", fail)
            .output()
            .unwrap();
        let calls: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        if fail.is_empty() {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(calls, expected);
        } else {
            assert!(!output.status.success(), "must propagate {fail}");
            assert_eq!(
                calls, expected,
                "one failure must not hide the other suites"
            );
        }
    }
    for upper in ["", "3d", "2025-02-30", "2025-01-01"] {
        std::fs::write(&log, "").unwrap();
        let output = Command::new("just")
            .args(["test", "live"])
            .current_dir(root)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("PROJECT_DIR", root)
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("KEI_LIVE_SKIP_CREATED_BEFORE", "2025-01-02")
            .env("KEI_LIVE_SKIP_CREATED_AFTER", upper)
            .env("CALL_LOG", &log)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(
            std::fs::read_to_string(&log).unwrap().is_empty(),
            "invalid upper bound reached Cargo"
        );
    }
}

#[test]
fn live_selection_guard_rejects_retired_album_consumers() {
    let guard = repo_path("scripts/fixtures/check_live_selection.py");
    let output = Command::new("python3")
        .arg(&guard)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("tests")).unwrap();
    std::fs::create_dir(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("justfile"), "").unwrap();
    let key = ["KEI_TEST_", "ALBUM"].concat();
    for (path, body) in [
        (
            "tests/consumer.rs",
            format!("fn consumer() {{ std::env::var(\"{key}\"); }}"),
        ),
        ("scripts/consumer.sh", format!("export {key}=retired")),
        (
            "justfile",
            format!("test:\n    env {key}=retired cargo test"),
        ),
    ] {
        let path = dir.path().join(path);
        std::fs::write(&path, body).unwrap();
        let output = Command::new("python3")
            .arg(&guard)
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "guard accepted {}",
            path.display()
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("retired named-album consumer"));
        std::fs::write(path, "").unwrap();
    }
}

#[test]
fn live_shell_preflight_rejects_empty_selection() {
    for (output, success) in [("", false), ("controlled.JPG", true)] {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("kei");
        let listing = dir.path().join("listing.toml");
        let captured = dir.path().join("config.toml");
        // The listing sync creates state; the preview prints the selection.
        write_executable(
            &binary,
            &format!(
                "#!/bin/sh\nif [ \"$4\" = --only-print-filenames ]; then\n  cp \"$3\" \"$CAPTURED_CONFIG\"\n  printf '%s\\n' '{output}'\nelse\n  cp \"$3\" \"$LISTING_CONFIG\"\n  python3 -c 'import sqlite3, sys; sqlite3.connect(sys.argv[1]).execute(\"CREATE TABLE kv (key TEXT, value TEXT)\")' \"$KEI_DATA_DIR/$SLUG.sync.db\"\nfi\n"
            ),
        );
        let slug = Command::new("bash")
            .args([
                "-c",
                r#"source "$PROJECT_DIR/tests/shell/lib.sh"; kei_user_slug"#,
            ])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .output()
            .unwrap()
            .stdout;
        let result = Command::new("bash")
            .args(["-c", r#"source "$PROJECT_DIR/tests/shell/lib.sh"; kei_release_bin() { printf '%s' "$BINARY"; }; kei_copy_session_without_state() { mkdir -p "$1"; }; kei_preflight_selection"#])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("BINARY", &binary)
            .env("KEI_LIVE_SKIP_CREATED_BEFORE", "2025-01-02")
            .env("KEI_LIVE_SKIP_CREATED_AFTER", "2025-01-03")
            .env("KEI_TEST_SCRATCH_DIR", dir.path())
            .env("SLUG", String::from_utf8(slug).unwrap())
            .env("LISTING_CONFIG", &listing)
            .env("CAPTURED_CONFIG", &captured)
            .output().unwrap();
        assert_eq!(
            result.status.success(),
            success,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let listing: toml::Table = std::fs::read_to_string(&listing).unwrap().parse().unwrap();
        assert_eq!(listing["filters"]["libraries"][0].as_str(), Some("primary"));
        assert_eq!(listing["filters"]["albums"][0].as_str(), Some("none"));
        for key in ["skip_created_before", "skip_created_after"] {
            assert_eq!(
                listing["filters"][key].as_str(),
                Some("2999-01-01"),
                "the listing selects nothing"
            );
        }
        let config: toml::Table = std::fs::read_to_string(&captured).unwrap().parse().unwrap();
        assert_eq!(
            config["filters"]["skip_created_before"].as_str(),
            Some("2025-01-02")
        );
        assert_eq!(
            config["filters"]["skip_created_after"].as_str(),
            Some("2025-01-03")
        );
        if !success {
            assert!(
                String::from_utf8_lossy(&result.stderr).contains("empty bounded live selection")
            );
        }
    }
}

/// The kept listing is caught up instead of listed again, holds only the state
/// database, and falls back to a listing from the start whenever it cannot be
/// used: another schema, an unreadable file, or a catch-up that fails. A 503
/// stops the listing instead, and no failure loses the kept listing.
#[test]
fn live_listing_is_kept_between_runs_and_caught_up() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("kei");
    let calls = dir.path().join("calls");
    let listing = dir.path().join("listing.toml");
    let cache_dir = dir.path().join("cache");
    let schema: i64 = repo_file("src/sync_core/state.rs")
        .lines()
        .find_map(|line| line.strip_prefix("pub(crate) const SCHEMA_VERSION: i64 = "))
        .and_then(|value| value.strip_suffix(';'))
        .expect("lib.sh reads SCHEMA_VERSION from this exact line")
        .parse()
        .unwrap();
    // The listing sync records whether it found state, then adds a row so a
    // kept copy shows which runs built it. FAIL makes the catch-up fail, with
    // or without iCloud's 503, or both listings fail. The preview prints one
    // name.
    write_executable(
        &binary,
        "#!/bin/sh\nif [ \"$4\" = --only-print-filenames ]; then\n  echo controlled.JPG\n  exit 0\nfi\n\
         db=\"$KEI_DATA_DIR/$SLUG.sync.db\"\n\
         if [ -f \"$db\" ]; then\n  echo catchup >>\"$CALLS\"\n  case \"$FAIL\" in catchup | both) exit 1 ;; rate-limited) echo '503 Service Unavailable' >&2; exit 1 ;; esac\nelse\n  echo fresh >>\"$CALLS\"\n  [ \"$FAIL\" != both ] || exit 1\nfi\n\
         cp \"$3\" \"$LISTING_CONFIG\"\n\
         python3 -c 'import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.execute(\"CREATE TABLE IF NOT EXISTS kv (key TEXT, value TEXT)\"); c.execute(\"INSERT INTO kv VALUES (?, ?)\", (\"run\", sys.argv[2])); c.execute(\"PRAGMA user_version = \" + sys.argv[3]); c.commit()' \"$db\" \"$RUN\" \"$SCHEMA\"\n",
    );
    let slug = String::from_utf8(
        Command::new("bash")
            .args([
                "-c",
                r#"source "$PROJECT_DIR/tests/shell/lib.sh"; kei_user_slug"#,
            ])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let cache = cache_dir.join(format!("{slug}.sync.db"));
    let runs_in = |db: &Path| -> Vec<String> {
        let conn = rusqlite::Connection::open(db).unwrap();
        let mut statement = conn
            .prepare("SELECT value FROM kv WHERE key = 'run'")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    let run = |name: &str, cache_setting: &str, fail: &str| {
        std::fs::write(&calls, "").unwrap();
        let listed = dir.path().join(format!("listed-{name}"));
        let output = Command::new("bash")
            .args(["-c", r#"source "$PROJECT_DIR/tests/shell/lib.sh"; kei_release_bin() { printf '%s' "$BINARY"; }; kei_copy_session_without_state() { mkdir -p "$1"; echo cookie > "$1/session-cookie"; }; kei_preflight_selection"#])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("ICLOUD_USERNAME", "fixture@example.invalid")
            .env("BINARY", &binary)
            .env("KEI_LIVE_SKIP_CREATED_BEFORE", "2025-01-02")
            .env("KEI_TEST_SCRATCH_DIR", dir.path())
            .env("KEI_LIVE_LISTED_STATE_DIR", &listed)
            .env("KEI_LIVE_LISTING_CACHE_DIR", cache_setting)
            .env("SLUG", &slug)
            .env("SCHEMA", schema.to_string())
            .env("RUN", name)
            .env("FAIL", fail)
            .env("CALLS", &calls)
            .env("LISTING_CONFIG", &listing)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let calls: Vec<String> = std::fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        if !output.status.success() {
            assert!(!listed.exists(), "{name}: a failed listing left {listed:?}");
            return (false, calls, stderr, String::new());
        }
        assert!(
            listed.join(format!("{slug}.sync.db")).is_file(),
            "{name}: no listing"
        );
        let config: toml::Table = std::fs::read_to_string(&listing).unwrap().parse().unwrap();
        let directory = config["download"]["directory"].as_str().unwrap().to_owned();
        (true, calls, stderr, directory)
    };
    let cache_setting = cache_dir.to_str().unwrap();

    // No kept listing: list from the start, then keep only the database.
    let (ok, calls, stderr, directory) = run("first", cache_setting, "");
    assert!(ok, "{stderr}");
    assert_eq!(calls, ["fresh"], "{stderr}");
    assert!(
        stderr.contains("listed the library from the start"),
        "{stderr}"
    );
    assert_eq!(runs_in(&cache), ["first"]);
    assert_eq!(
        std::fs::metadata(&cache).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&cache_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let mut kept: Vec<String> = std::fs::read_dir(&cache_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    kept.sort();
    assert_eq!(
        kept,
        [".lock".to_owned(), format!("{slug}.sync.db")],
        "no session files are kept"
    );
    // Every kept listing plans for the same download folder, so catching up
    // does not plan the whole library again.
    assert_eq!(directory, cache_dir.join("media").to_str().unwrap());

    // A kept listing is caught up and replaced by the caught-up copy.
    // A copy an interrupted run left half written is removed.
    let stale = cache_dir.join(format!("{slug}.sync.db.partial-1"));
    std::fs::write(&stale, b"half written").unwrap();
    let (ok, calls, stderr, directory) = run("second", cache_setting, "");
    assert!(ok, "{stderr}");
    assert!(!stale.exists(), "a stale partial copy was left behind");
    assert_eq!(calls, ["catchup"], "{stderr}");
    assert!(stderr.contains("caught up the listing kept"), "{stderr}");
    assert_eq!(runs_in(&cache), ["first", "second"]);
    assert_eq!(directory, cache_dir.join("media").to_str().unwrap());

    // Another schema version lists from the start.
    rusqlite::Connection::open(&cache)
        .unwrap()
        .pragma_update(None, "user_version", schema - 1)
        .unwrap();
    let (ok, calls, stderr, _) = run("schema", cache_setting, "");
    assert!(ok, "{stderr}");
    assert_eq!(calls, ["fresh"], "{stderr}");
    assert!(
        stderr.contains(&format!("schema {}", schema - 1)),
        "{stderr}"
    );
    assert_eq!(runs_in(&cache), ["schema"]);

    // An unreadable kept listing lists from the start.
    std::fs::write(&cache, b"not a database").unwrap();
    let (ok, calls, stderr, _) = run("unreadable", cache_setting, "");
    assert!(ok, "{stderr}");
    assert_eq!(calls, ["fresh"], "{stderr}");
    assert_eq!(runs_in(&cache), ["unreadable"]);

    // A 503 while catching up stops the listing instead of listing from the
    // start against a rate-limited iCloud, and the kept listing stays.
    let (ok, calls, stderr, _) = run("rate-limited", cache_setting, "rate-limited");
    assert!(!ok, "{stderr}");
    assert_eq!(calls, ["catchup"], "{stderr}");
    assert!(stderr.contains("503"), "{stderr}");
    assert_eq!(runs_in(&cache), ["unreadable"]);

    // When the listing from the start fails too, the kept listing stays.
    let (ok, calls, stderr, _) = run("both", cache_setting, "both");
    assert!(!ok, "{stderr}");
    assert_eq!(calls, ["catchup", "fresh"], "{stderr}");
    assert_eq!(runs_in(&cache), ["unreadable"]);

    // A catch-up that fails lists from the start in the same run, and that
    // listing replaces the kept one.
    let (ok, calls, stderr, _) = run("failed", cache_setting, "catchup");
    assert!(ok, "{stderr}");
    assert_eq!(calls, ["catchup", "fresh"], "{stderr}");
    assert!(stderr.contains("could not be caught up"), "{stderr}");
    assert_eq!(runs_in(&cache), ["failed"]);

    // Without a cache directory nothing is read or kept.
    let (ok, calls, stderr, directory) = run("disabled", "", "");
    assert!(ok, "{stderr}");
    assert_eq!(calls, ["fresh"], "{stderr}");
    assert_eq!(runs_in(&cache), ["failed"]);
    assert!(!directory.starts_with(cache_setting), "{directory}");

    // A directory that already exists keeps its mode; the kept file is private.
    let shared = dir.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, _, stderr, _) = run("shared", shared.to_str().unwrap(), "");
    assert!(ok, "{stderr}");
    assert_eq!(
        std::fs::metadata(&shared).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        std::fs::metadata(shared.join(format!("{slug}.sync.db")))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[test]
fn live_shell_preflight_requires_fixed_date_before_provider_or_session_work() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("unexpected-provider-work");
    for value in ["", "30d", "2025-02-30"] {
        for preflight in ["kei_preflight_selection", "kei_preflight_session"] {
            let result = Command::new("bash")
                .args(["-c",r#"source "$PROJECT_DIR/tests/shell/lib.sh"; kei_copy_session_without_state() { touch "$MARKER"; }; kei_release_bin() { touch "$MARKER"; }; "$PREFLIGHT""#])
                .env("PROJECT_DIR",env!("CARGO_MANIFEST_DIR"))
                .env("ICLOUD_USERNAME", "fixture@example.invalid")
                .env("KEI_LIVE_SKIP_CREATED_BEFORE",value).env("MARKER",&marker)
                .env("PREFLIGHT",preflight).output().unwrap();
            assert!(!result.status.success());
            assert!(String::from_utf8_lossy(&result.stderr).contains("explicit fixed YYYY-MM-DD"));
            assert!(!marker.exists());
        }
    }
}

#[test]
fn live_shell_sql_quotes_arbitrary_media_paths() {
    for path in [
        "/photos/Photo.JPG",
        "/photos/Café's image.MOV",
        "/photos/a\nb.JPG",
    ] {
        let output = Command::new("bash")
            .args([
                "-c",
                r#"source "$PROJECT_DIR/tests/shell/lib.sh"; kei_sql_string "$MEDIA_PATH""#,
            ])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("MEDIA_PATH", path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let sql = format!("SELECT {}", String::from_utf8(output.stdout).unwrap());
        assert_eq!(
            db.query_row(&sql, [], |row| row.get::<_, String>(0))
                .unwrap(),
            path
        );
    }
}

#[test]
fn docker_album_listing_drains_output_under_pipefail() {
    let script = repo_file("tests/shell/docker.sh");
    let section = script
        .split_once("echo \"--- 9. List albums in container ---\"")
        .unwrap()
        .1;
    let pipeline = section.split_once("kei_check").unwrap().0;
    assert!(pipeline.contains("grep -F \"Library:\" >/dev/null"));
    let early_close = pipeline.replace("grep -F \"Library:\" >/dev/null", "grep -qF \"Library:\"");
    // Far more output than the pipe and grep's own buffer hold, so closing
    // early always cuts it off.
    for (pipeline, success) in [(pipeline, true), (early_close.as_str(), false)] {
        let command = format!(
            "set -o pipefail\ndocker() {{ printf 'Library: controlled\\n'; printf 'album %s\\n' {{1..100000}}; }}\n{pipeline}"
        );
        let output = Command::new("bash")
            .args(["-c", &command])
            .output()
            .unwrap();
        assert_eq!(
            output.status.success(),
            success,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn shell_state_helpers_target_exact_account_namespace_and_never_create_missing_state() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let run = |username: &str, script: &str| {
        Command::new("bash")
            .args(["-c", script])
            .env("PROJECT_DIR", env!("CARGO_MANIFEST_DIR"))
            .env("ICLOUD_USERNAME", username)
            .env("ICLOUD_TEST_COOKIE_DIR", root.path())
            .output()
            .unwrap()
    };
    for username in [
        "first.last@example.invalid",
        "firstlast@example.invalid",
        "é@example.invalid",
    ] {
        let output = run(
            username,
            r#"source "$PROJECT_DIR/tests/shell/lib.sh"
kei_db_path"#,
        );
        assert!(output.status.success());
        let mut hash = Sha256::new();
        hash.update(b"configured-account-v1");
        for value in ["com", username] {
            hash.update(value.len().to_string().as_bytes());
            hash.update(b":");
            hash.update(value.as_bytes());
        }
        let expected = root
            .path()
            .join(format!("account-v1-{:x}.sync.db", hash.finalize()));
        assert_eq!(
            Path::new(std::str::from_utf8(&output.stdout).unwrap()),
            expected
        );
        let absent = run(
            username,
            r#"source "$PROJECT_DIR/tests/shell/lib.sh"
sqlite3() { echo unexpected-database-creation; }
kei_db_query 'SELECT value FROM metadata'
query_status=$?
kei_db_exec 'DELETE FROM metadata'
exec_status=$?
[ "$query_status" -ne 0 ] && [ "$exec_status" -ne 0 ]"#,
        );
        assert!(absent.status.success());
        assert!(absent.stdout.is_empty());
        assert!(!expected.exists());
        let db = rusqlite::Connection::open(&expected).unwrap();
        db.execute_batch(
            "CREATE TABLE metadata(value TEXT); INSERT INTO metadata VALUES ('retained');",
        )
        .unwrap();
        drop(db);
        let query = run(
            username,
            r#"source "$PROJECT_DIR/tests/shell/lib.sh"
sqlite3() { printf '%s\n' "$@"; }
kei_db_query 'SELECT value FROM metadata'"#,
        );
        assert!(query.status.success());
        let text = String::from_utf8(query.stdout).unwrap();
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "-readonly",
                expected.to_str().unwrap(),
                "SELECT value FROM metadata"
            ]
        );
        let execute = run(
            username,
            r#"source "$PROJECT_DIR/tests/shell/lib.sh"
sqlite3() { printf '%s\n' "$@"; }
kei_db_exec 'DELETE FROM metadata'"#,
        );
        assert!(execute.status.success());
        let text = String::from_utf8(execute.stdout).unwrap();
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [expected.to_str().unwrap(), "DELETE FROM metadata"]
        );
    }
    assert!(!root.path().join("firstlastexampleinvalid.db").exists());
}

#[test]
fn dockerfile_copies_real_build_inputs() {
    // check_workflow_hardening.py keeps docker.yml's path filter in step.
    let dockerfile = repo_file("Dockerfile");
    let sources: Vec<&str> = dockerfile
        .lines()
        .filter_map(|line| line.strip_prefix("COPY "))
        .filter(|line| !line.starts_with("--from="))
        .flat_map(|line| {
            let mut paths: Vec<&str> = line.split_whitespace().collect();
            paths.pop();
            paths
        })
        .collect();
    for input in ["Cargo.toml", "Cargo.lock", "build.rs", "src/"] {
        assert!(sources.contains(&input), "the image builds without {input}");
    }
    let ignore = repo_file(".dockerignore");
    let mut rules = ignore
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    assert_eq!(rules.next(), Some("*"), "only listed paths enter the build");
    let allowed: Vec<&str> = rules.filter_map(|line| line.strip_prefix('!')).collect();
    for source in sources {
        assert!(repo_path(source).exists(), "{source} does not exist");
        assert!(
            allowed
                .iter()
                .any(|path| *path == source || (path.ends_with('/') && source.starts_with(path))),
            ".dockerignore keeps {source} out of the build"
        );
    }
}

#[test]
fn docker_entrypoint_routes_visible_commands_before_conflicting_executables() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path();
    write_executable(&bin.join("kei"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
    // Debian ships /usr/bin/install; kei must still answer for the commands
    // it removed.
    let removed = ["install", "uninstall"].map(str::to_owned);
    for name in docker_visible_commands().into_iter().chain(removed) {
        write_executable(
            &bin.join(&name),
            "#!/bin/sh\necho wrong-executable\nexit 99\n",
        );
        let output = Command::new("sh")
            .arg(repo_path("docker/entrypoint.sh"))
            .args([name.as_str(), "--help"])
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env_remove("PUID")
            .env_remove("PGID")
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}: {output:?}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{name}\n--help\n")
        );
    }
}

#[test]
fn docker_support_export_skips_repairs_and_keeps_numeric_privilege_drop() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.join("config");
    let photos = root.join("photos");
    std::fs::create_dir(&config).unwrap();
    std::fs::create_dir(&photos).unwrap();
    std::fs::write(photos.join("private-photo.jpg"), b"private-photo").unwrap();
    let repairs = root.join("repairs");
    let uid = root.join("uid");
    let actual_exec = root.join("actual-exec");
    let entrypoint = root.join("entrypoint.sh");
    // Replace only container mount locations; all routing and repair logic is
    // the shipped wrapper, with real CLI classification and execution.
    std::fs::write(
        &entrypoint,
        repo_file("docker/entrypoint.sh")
            .replace("/config", &config.display().to_string())
            .replace("/photos", &photos.display().to_string()),
    )
    .unwrap();
    let binary = assert_cmd::cargo::cargo_bin_cmd!("kei")
        .get_program()
        .to_owned();
    std::os::unix::fs::symlink(binary, root.join("kei")).unwrap();
    write_executable(
        &root.join("find"),
        "#!/bin/sh\nprintf 'find\\n' >> \"$REPAIR_MARKER\"\n",
    );
    write_executable(
        &root.join("chown"),
        "#!/bin/sh\nprintf 'chown\\n' >> \"$REPAIR_MARKER\"\n",
    );
    write_executable(
        &root.join("gosu"),
        "#!/bin/sh\ntest -z \"${KEI_DOCKER_ENTRYPOINT_QUERY:-}\" || exit 98\nprintf '%s' \"$1\" > \"$UID_MARKER\"\nshift\nexec \"$@\"\n",
    );
    let cfg = config.join("config.toml");
    std::fs::write(
        &cfg,
        "[auth]\nusername = \"private-user@example.invalid\"\n",
    )
    .unwrap();
    let run = |arguments: &[&str]| {
        Command::new("sh")
            .env_clear()
            .current_dir(root)
            .arg(&entrypoint)
            .args(arguments)
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .env("PUID", "4321")
            .env("PGID", "4322")
            .env("KEI_DATA_DIR", &config)
            .env("KEI_CONFIG", &cfg)
            .env("REPAIR_MARKER", &repairs)
            .env("UID_MARKER", &uid)
            .env("ACTUAL_EXEC_MARKER", &actual_exec)
            .output()
            .unwrap()
    };
    let output = root.join("bundle.json");
    let result = run(&[
        "--config",
        cfg.to_str().unwrap(),
        "support-export",
        "--output",
        output.to_str().unwrap(),
    ]);
    assert!(result.status.success(), "{result:?}");
    assert!(
        output.exists(),
        "the query flag must not suppress real collection"
    );
    assert!(
        !repairs.exists(),
        "support collection traversed or repaired a volume"
    );
    let text = std::fs::read_to_string(&output).unwrap();
    let bundle: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(bundle["schema_version"], 2);
    assert_eq!(bundle["configuration"]["status"], "available");
    assert!(!text.contains("private-"));
    assert_eq!(std::fs::read_to_string(&uid).unwrap(), "4321:4322");
    assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);
    assert_eq!(
        std::fs::read_to_string(&cfg).unwrap(),
        "[auth]\nusername = \"private-user@example.invalid\"\n"
    );
    assert_eq!(
        std::fs::read(photos.join("private-photo.jpg")).unwrap(),
        b"private-photo"
    );
    for (args, success) in [
        (&["support-export"][..], true),
        (&["support-export", "--output"][..], false),
        (&["support-export", "--help"][..], true),
        (&["help", "support-export"][..], true),
        (&["doctor", "--missing-reference-inventory"][..], false),
        (
            &["doctor", "--help", "--missing-reference-inventory"][..],
            true,
        ),
        (
            &[
                "doctor",
                "--live",
                "--json",
                "--missing-reference-inventory",
            ][..],
            false,
        ),
    ] {
        let result = run(args);
        assert_eq!(result.status.success(), success, "{args:?}: {result:?}");
        assert!(
            !repairs.exists(),
            "export/help arguments ran repair: {args:?}"
        );
    }
    assert!(
        root.join("kei-support.json").exists(),
        "default output stays in the disposable working directory"
    );
    assert_eq!(std::fs::read_dir(&config).unwrap().count(), 1);
    let result = run(&["--config", "support-export", "status"]);
    assert!(!result.status.success());
    assert_eq!(
        std::fs::read_to_string(&repairs).unwrap(),
        "find\nfind\n",
        "a config value must not bypass normal volume initialization"
    );
    std::fs::remove_file(&repairs).unwrap();
    std::fs::remove_file(root.join("kei")).unwrap();
    for query_status in [2, 101, 137] {
        write_executable(
            &root.join("kei"),
            &format!(
                "#!/bin/sh\nif [ \"${{KEI_DOCKER_ENTRYPOINT_QUERY:-}}\" = 1 ]; then exit {query_status}; fi\n: > \"$ACTUAL_EXEC_MARKER\"\n"
            ),
        );
        let result = run(&["support-export"]);
        assert_eq!(result.status.code(), Some(query_status), "{result:?}");
        assert!(!repairs.exists(), "failed classifier authorized traversal");
        assert!(
            !actual_exec.exists(),
            "failed classifier ran actual command"
        );
        assert!(String::from_utf8_lossy(&result.stderr).contains("refusing volume initialization"));
    }
}

fn docker_visible_commands() -> Vec<String> {
    let output = assert_cmd::cargo::cargo_bin_cmd!("kei")
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    let commands: Vec<String> = help
        .split_once("Commands:\n")
        .unwrap()
        .1
        .split_once("\nOptions:")
        .unwrap()
        .0
        .lines()
        .filter_map(|line| line.split_whitespace().next().map(str::to_owned))
        .collect();
    assert!(commands.iter().any(|name| name == "sync"));
    assert!(commands.iter().any(|name| name == "migrate-state"));
    commands
}

/// docs/dev/sync-core.md "State" lists every table the sync core keeps. A new
/// table is a design decision, so it fails here until that table documents
/// it, and a removed one until its row goes.
#[test]
fn sync_core_tables_match_the_documented_state() {
    let doc = repo_file("docs/dev/sync-core.md");
    let state = doc
        .split_once("\n## State\n")
        .and_then(|(_, rest)| rest.split_once("\n## "))
        .map(|(state, _)| state)
        .unwrap_or_else(|| panic!("docs/dev/sync-core.md has no State section"));
    let documented: BTreeSet<String> = state
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|rest| rest.split_once('`'))
        .map(|(name, _)| name.to_owned())
        .collect();

    // The schema constants are in state.rs. Its unit tests, which create
    // older schemas of their own, are in state/tests.rs.
    let code = repo_file("src/sync_core/state.rs");
    assert!(
        code.contains("\n#[cfg(test)]\nmod tests;"),
        "src/sync_core/state.rs keeps its unit tests in src/sync_core/state/tests.rs"
    );
    let created: BTreeSet<String> = code
        .split("CREATE TABLE ")
        .skip(1)
        .map(|rest| rest.strip_prefix("IF NOT EXISTS ").unwrap_or(rest))
        .filter_map(|rest| rest.split_whitespace().next())
        .map(|name| name.trim_end_matches('(').to_owned())
        .collect();

    assert!(
        !created.is_empty(),
        "no tables found in src/sync_core/state.rs"
    );
    assert_eq!(
        created, documented,
        "the sync core's tables differ from the State table in docs/dev/sync-core.md. \
         Document a new table there and say why the design needs it, or remove the row \
         of a table that is gone."
    );
}

#[test]
fn offline_tests_drop_local_runner_live_listing_paths() {
    // The local release run exports its live listing paths, and a shell that
    // ran it may still have them. Offline fixtures that drive the live shell
    // helpers would otherwise build into a shared listing and the real
    // listing cache.
    let runner = repo_file("scripts/full-test/run_local_release.sh");
    let exported: Vec<&str> = runner
        .lines()
        .filter_map(|line| line.trim().strip_prefix("export KEI_LIVE_"))
        .filter_map(|rest| rest.split('=').next())
        .collect();
    assert!(
        exported.contains(&"LISTED_STATE_DIR") && exported.contains(&"LISTING_CACHE_DIR"),
        "run_local_release.sh live listing exports changed: {exported:?}"
    );

    let justfile = repo_file("justfile");
    let offline = justfile
        .split_once("        offline)\n")
        .and_then(|(_, rest)| rest.split_once("            ;;\n"))
        .map(|(body, _)| body)
        .expect("just test offline branch");
    let (before_cargo, _) = offline
        .split_once("cargo test")
        .expect("offline branch runs cargo test");
    let unset: Vec<&str> = before_cargo
        .lines()
        .filter_map(|line| line.trim().strip_prefix("unset "))
        .flat_map(str::split_whitespace)
        .collect();
    for name in exported {
        let var = format!("KEI_LIVE_{name}");
        assert!(
            unset.contains(&var.as_str()),
            "just test offline must unset {var} before running cargo test"
        );
    }
}

#[test]
fn docker_support_export_smoke_tracks_bundle_schema() {
    // The Docker smoke checks a real bundle, so a schema bump must update it.
    let collect = repo_file("src/support/collect.rs");
    let version = collect
        .lines()
        .find_map(|line| line.trim().strip_prefix("const SCHEMA_VERSION: u32 = "))
        .and_then(|rest| rest.strip_suffix(';'))
        .expect("support bundle SCHEMA_VERSION");
    let smoke = repo_file("scripts/full-test/run_docker_puid_smoke.sh");
    let expected = format!("assert bundle[\"schema_version\"] == {version}\n");
    assert!(
        smoke.contains(&expected),
        "run_docker_puid_smoke.sh must assert support bundle schema_version {version}"
    );
}

// `just dev` writes its own config. Run the recipe body with a `cargo` stub
// that hands the config to the real kei binary, so the recipe fails here when
// kei's accepted config version moves on without it.
#[test]
fn just_dev_config_is_accepted_by_kei() {
    let justfile = repo_file("justfile");
    let body = shell_block(&justfile, "\ndev CMD *ARGS:\n", "    ")
        .replace("{{CMD}}", "config show")
        .replace("{{ARGS}}", "");
    assert!(
        body.contains("cargo run -- config show --config \"$cfg\""),
        "dev recipe must pass its config to kei:\n{body}"
    );

    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let work = temp.path().join("work");
    let data = temp.path().join("data");
    let photos = temp.path().join("photos");
    for directory in [&bin, &work, &data, &photos] {
        std::fs::create_dir_all(directory).unwrap();
    }
    write_executable(
        &bin.join("cargo"),
        "#!/bin/bash\nset -euo pipefail\n[[ \"$1\" == run && \"$2\" == -- ]] || exit 24\nshift 2\nexec \"$KEI_BIN\" \"$@\"\n",
    );
    let script = temp.path().join("dev-recipe");
    std::fs::write(&script, body).unwrap();

    let output = Command::new("/bin/bash")
        .arg(&script)
        .current_dir(&work)
        .env_clear()
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("HOME", temp.path())
        .env("KEI_BIN", env!("CARGO_BIN_EXE_kei"))
        .env("KEI_DEV_DATA_DIR", &data)
        .env("KEI_DEV_PHOTOS_DIR", &photos)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "kei refused the just dev config\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains(&photos.display().to_string()),
        "config show must report the dev download folder\nstdout:\n{stdout}"
    );
}
