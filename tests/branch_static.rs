//! Offline branch-coherence checks for packaging and migration docs.
//!
//! Static contracts and real tooling dispatch with controlled child executables.
//! These checks do not contact iCloud or run Docker. Live and platform suites
//! still own their runtime behavior.

#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "tooling fixtures and assertions fail the test on setup or dispatch errors"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::process::Output;

fn repo_file(path: &str) -> String {
    let mut full = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    full.push(path);
    std::fs::read_to_string(&full)
        .unwrap_or_else(|e| panic!("read {}: {e}", full.display()))
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

#[cfg(unix)]
#[test]
fn state_machine_quiet_greps_do_not_sigpipe() {
    use std::io::Write as _;

    let source = repo_file("tests/shell/state-machine.sh");
    let predicates: Vec<String> = source
        .lines()
        .map(str::trim)
        .filter(|line| {
            line.contains("grep -q") && (line.contains("$OUTPUT") || line.contains("$out"))
        })
        .map(|line| {
            let line = line
                .strip_prefix("if ")
                .or_else(|| line.strip_prefix("elif "))
                .unwrap_or(line);
            line.strip_suffix("; then").unwrap_or(line).to_owned()
        })
        .collect();
    assert_eq!(predicates.len(), 10, "quiet search lines: {predicates:#?}");

    let matching = concat!(
        "Listing the whole library iCloud rejected the saved sync position MISSING: / ",
        "1 missing files will be downloaded again Dry run: no files or state were changed ",
        "Existing session token is valid accountLogin succeeded ",
        "Session validated recently, skipping /validate call Authenticating SRP",
    );
    let mut large_matching = String::from(matching);
    large_matching.push('\n');
    large_matching.push_str(&"x".repeat(1024 * 1024 + 1));
    large_matching.push('\n');
    let missing = "ordinary sync output without a matching marker\n";

    let run = |predicate: &str, input: &str| {
        let mut file = tempfile::NamedTempFile::new().expect("create quiet-grep input");
        file.write_all(input.as_bytes())
            .expect("write quiet-grep input");
        file.flush().expect("flush quiet-grep input");
        let script = format!("set -o pipefail\nOUTPUT=$(cat \"$1\")\nout=$OUTPUT\n{predicate}\n");
        Command::new("bash")
            .arg("-c")
            .arg(script)
            .arg("kei-quiet-grep")
            .arg(file.path())
            .output()
            .expect("run quiet-grep predicate")
    };

    for predicate in &predicates {
        let short = run(predicate, matching);
        assert!(
            short.status.success(),
            "short match failed for `{predicate}`: {:?}\n{}",
            short.status.code(),
            String::from_utf8_lossy(&short.stderr)
        );

        let large = run(predicate, &large_matching);
        assert!(
            large.status.success(),
            ">1MiB match-at-start failed for `{predicate}`: {:?}\n{}",
            large.status.code(),
            String::from_utf8_lossy(&large.stderr)
        );

        let absent = run(predicate, missing);
        assert_eq!(
            absent.status.code(),
            Some(1),
            "missing match must exit 1 for `{predicate}`: {:?}\n{}",
            absent.status,
            String::from_utf8_lossy(&absent.stderr)
        );
    }
}

fn repo_path(path: &str) -> PathBuf {
    let mut full = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    full.push(path);
    full
}

fn missing_required_fragments(contents: &str, required: &[&str]) -> Vec<String> {
    required
        .iter()
        .filter(|fragment| !contents.contains(**fragment))
        .map(|fragment| (*fragment).to_owned())
        .collect()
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

#[cfg(target_os = "linux")]
fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    let mut permissions = std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}

#[cfg(target_os = "linux")]
fn command_text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
fn assert_text_order(output: &str, names: &[&str]) {
    let mut previous = None;
    for name in names {
        let position = output
            .find(name)
            .unwrap_or_else(|| panic!("output missing {name}:\n{output}"));
        if let Some((previous_name, previous_position)) = previous {
            assert!(
                previous_position < position,
                "expected {previous_name} before {name}:\n{output}"
            );
        }
        previous = Some((name, position));
    }
}

#[cfg(target_os = "linux")]
fn write_json(path: &Path, value: &serde_json::Value) {
    std::fs::write(
        path,
        serde_json::to_vec_pretty(value)
            .unwrap_or_else(|e| panic!("serialize fixture for {}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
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
fn docker_entrypoint_hands_removed_service_commands_to_kei() {
    // Debian ships /usr/bin/install; without this, `docker run kei install`
    // would run coreutils instead of printing kei's removal guidance.
    let entrypoint = repo_file("docker/entrypoint.sh");
    let commands = entrypoint
        .lines()
        .find(|line| line.trim_start().starts_with("sync | login |"))
        .unwrap();
    for command in ["install", "uninstall", "service"] {
        assert!(
            commands
                .split('|')
                .any(|c| c.trim().trim_end_matches(')') == command),
            "{commands}"
        );
    }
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
    assert!(
        !dockerfile.contains("KEI_WATCH_WITH_INTERVAL"),
        "removed watch env mirror must not return in the Dockerfile"
    );

    let entrypoint = repo_file("docker/entrypoint.sh");
    let whitelist = entrypoint
        .lines()
        .find(|line| {
            ["sync", "login", "list", "password"]
                .iter()
                .all(|subcommand| line.contains(subcommand))
        })
        .expect("entrypoint must keep an explicit kei subcommand whitelist");
    for subcommand in docker_visible_commands() {
        assert!(
            whitelist
                .split(['|', ')', ' ', '\t'])
                .any(|token| token == subcommand),
            "entrypoint whitelist must include the kei `{subcommand}` subcommand"
        );
    }
    let whitelist_index = entrypoint
        .find(whitelist)
        .expect("entrypoint must contain its parsed subcommand whitelist");
    let command_lookup = entrypoint
        .find("command -v")
        .expect("entrypoint should still fall back to command lookup");
    assert!(
        whitelist_index < command_lookup,
        "`service` must be recognized as a kei subcommand before shell command lookup"
    );
}

/// Compose refuses a key such as `environment:` whose entries are all
/// commented out, so the sample would not start as shipped. Every key with
/// no value on its line must have an uncommented entry below it.
#[test]
fn docker_compose_sample_has_no_empty_sections() {
    let compose = repo_file("docker-compose.yml");
    let lines: Vec<&str> = compose
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
        .collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    for (index, line) in lines.iter().enumerate() {
        if !line.trim_end().ends_with(':') {
            continue;
        }
        let next = lines.get(index + 1).copied().unwrap_or_default();
        assert!(
            indent(next) > indent(line),
            "docker-compose.yml: `{}` has no uncommented entry",
            line.trim()
        );
    }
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

#[test]
fn migration_guide_uses_toml_for_durable_sync_settings() {
    let guide = repo_file("docs/migration-from-icloudpd.md");
    let stale = [
        "kei sync --library",
        "kei sync --download-dir",
        "kei sync --album",
        "| `-p`, `--password` | Same",
        "| `-a`, `--album` | Same",
        "| `--watch-with-interval` | Same",
        "| `--notification-script` | Same flag",
        "| `--threads-num` | `--threads`",
        "| `--report-json`",
        "| `--http-bind`, `--http-port`",
        "cp ~/.config/icloudpd-rs/config.toml ~/.config/kei/config.toml",
        "cp ~/.icloudpd-rs/* ~/.config/kei/cookies/",
        "| `[download.retry].per_transfer`",
        "| `[download].temp_suffix`",
    ];
    for needle in stale {
        assert!(
            !guide.contains(needle),
            "migration guide still advertises stale sync config surface: {needle}"
        );
    }

    for expected in [
        "kei sync --config ~/.config/kei/config.toml",
        "[download]\ndirectory = \"~/Photos/iCloud\"",
        "[filters]\nlibraries = [\"all\"]",
        "[watch].interval",
        "[notifications].script",
        "Removed `[download.retry]`",
        "Removed `[download].temp_suffix`",
        "follow [account-state adoption](account-state-migration.md)",
        "Do not copy or rename old authentication files into kei's current session directory",
    ] {
        assert!(
            guide.contains(expected),
            "migration guide missing TOML-first replacement: {expected}"
        );
    }
}

#[test]
fn notification_script_docs_pin_legacy_env_plus_report_json() {
    let changelog = repo_file("CHANGELOG.md");
    assert!(
        changelog.contains(
            "Notification scripts keep the existing `KEI_ICLOUD_USERNAME` and per-cycle `KEI_*` stat variables"
        ),
        "changelog must pin the legacy notification-script env contract"
    );
    assert!(
        changelog.contains("now also receive `KEI_REPORT_JSON` when `[report].json` is configured"),
        "changelog must call out report JSON as an addition"
    );

    let guide = repo_file("docs/migration-from-icloudpd.md");
    assert!(
        guide.contains("kei sends `KEI_EVENT`, `KEI_MESSAGE`, `KEI_ICLOUD_USERNAME`"),
        "migration guide must keep the legacy notification-script username env var"
    );
    assert!(
        guide.contains(
            "per-cycle `KEI_*` stats, and `KEI_REPORT_JSON` when `[report].json` is configured"
        ),
        "migration guide must document legacy stats plus report JSON"
    );

    let example_config = repo_file("example.config.toml");
    assert!(
        example_config.contains(
            "receives KEI_EVENT, KEI_MESSAGE, KEI_ICLOUD_USERNAME, per-cycle KEI_* stats, and KEI_REPORT_JSON when [report].json is configured"
        ),
        "example config must describe the current notification-script env surface"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn full_test_release_artifacts_follow_cargo_target_dir() {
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

#[cfg(target_os = "linux")]
#[test]
fn full_test_source_package_uses_fresh_archive_and_preserves_shared_cache() {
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
        echo "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
    fi
fi
"#,
    );
    let log = root.join("calls");
    for _ in 0..2 {
        std::fs::write(&log, "").unwrap();
        let output = Command::new("bash")
            .arg(root.join("scripts/fixtures/check-package.sh"))
            .current_dir(&root)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("CARGO_TARGET_DIR", &target)
            .env("EXPECTED_TARGET", &target)
            .env("PACKAGE_SOURCE", &source)
            .env("CALL_LOG", &log)
            .env("TMPDIR", temp.path())
            .output()
            .unwrap();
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
}

#[test]
fn full_test_run_start_metadata_is_stable_until_finalize() {
    let begin = repo_file("scripts/full-test/begin_run.sh");
    let finalize = repo_file("scripts/full-test/finalize_run.sh");

    for expected in [
        "start_file=\"$runs_dir/.run-started-at\"",
        "start_head_file=\"$runs_dir/.run-start-head\"",
        "start_worktree_file=\"$runs_dir/.run-start-worktree-clean\"",
        "lockfile=\"$runs_dir/.lock\"",
        "flock 9",
        "if [[ $marker_age -lt 3600 ]]; then",
        "staging: $current (no records yet)",
        "date +%Y-%m-%dT%H:%M:%S >\"$start_file\"",
        "git rev-parse HEAD >\"$start_head_file\"",
        "git status --porcelain=v1 --untracked-files=all",
    ] {
        assert!(
            begin.contains(expected),
            "begin_run must atomically record stable run-start metadata: {expected}"
        );
    }

    for expected in [
        "start_file=\"$runs_dir/.run-started-at\"",
        "start_head_file=\"$runs_dir/.run-start-head\"",
        "start_worktree_file=\"$runs_dir/.run-start-worktree-clean\"",
        "if [[ -s \"$start_file\" ]]; then",
        "started_at=$(head -n 1 \"$start_file\")",
        "head=$(head -n 1 \"$start_head_file\")",
        "end_head=$(git rev-parse HEAD",
        "start_worktree_clean=$(head -n 1 \"$start_worktree_file\")",
        "end_worktree_clean=true",
        "\"end_head\": end_head",
        "\"start_worktree_clean\": start_clean == \"true\"",
        "\"end_worktree_clean\": end_clean == \"true\"",
        "rm -f \"$current\" \"$runs_dir/.run-marker\" \"$start_file\" \"$start_head_file\" \"$start_worktree_file\"",
    ] {
        assert!(
            finalize.contains(expected),
            "finalize_run must use and clean the stable run-start metadata: {expected}"
        );
    }
}

#[test]
fn full_test_reports_include_newer_phase_metadata() {
    let render = repo_file("scripts/full-test/render_summary.py");
    let diff = repo_file("scripts/full-test/diff_runs.sh");

    // The service phases left with `kei install` in v0.30.0.
    for removed in [
        "\"service\"",
        "\"host_service\"",
        "\"service_smoke\"",
        "\"real_service_lifecycle\"",
    ] {
        assert!(
            !render.contains(removed),
            "render_summary.py maps {removed}"
        );
        assert!(!diff.contains(removed), "diff_runs.sh maps {removed}");
    }

    for phase in [
        "static_checks",
        "offline_core",
        "scenarios",
        "nightly_tools",
        "package",
        "docker_full",
        "live_provider",
        "live_import_rehearsal",
    ] {
        assert!(
            render.contains(phase),
            "render_summary.py must sort and display newer full-test phase {phase}"
        );
        assert!(
            diff.contains(phase),
            "diff_runs.sh must assign phase number/test metadata for {phase}"
        );
    }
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
fn config_reconciliation_scenario_pins_transition_seed_tests() {
    let scenario = repo_file("scripts/test-scenarios/config-reconciliation.sh");
    let required = [
        "plans_keep_paths_and_replace_only_through_pending",
        "the_date_range_limits_which_photos_are_saved",
    ];

    let missing = missing_required_fragments(&scenario, &required);
    assert!(
        missing.is_empty(),
        "config-reconciliation scenario missing seed tests: {missing:?}"
    );

    let deliberately_broken = scenario.replacen(required[0], "removed_seed_test", 1);
    assert_eq!(
        missing_required_fragments(&deliberately_broken, &required),
        vec![required[0].to_owned()],
        "the scenario contract check must detect a deliberately removed seed test"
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

#[cfg(target_os = "linux")]
#[test]
fn safety_contract_checker_rejects_missing_links() {
    let temp = tempfile::tempdir().expect("contract checker fixture");
    for directory in ["scripts", "docs/dev", "src", "tests"] {
        std::fs::create_dir_all(temp.path().join(directory)).unwrap();
    }
    let checker = temp.path().join("scripts/check-contracts");
    std::fs::copy(repo_path("scripts/check-contracts"), &checker).unwrap();
    let catalog = "| `FILE_PUBLISH_NO_OVERWRITE` | owner | rule |\n";
    let owner = "// CONTRACT: FILE_PUBLISH_NO_OVERWRITE\n";
    let test = "fn contract_file_publish_no_overwrite() {}\n";
    let run = |catalog: &str, owner: &str, test: &str| {
        std::fs::write(temp.path().join("docs/dev/architecture.md"), catalog).unwrap();
        std::fs::write(temp.path().join("src/lib.rs"), owner).unwrap();
        std::fs::write(temp.path().join("tests/contract.rs"), test).unwrap();
        Command::new("python3").arg(&checker).output().unwrap()
    };
    assert!(run(catalog, owner, test).status.success());
    for (catalog, owner, test, diagnostic) in [
        ("", owner, test, "production marker is not documented"),
        (catalog, "", test, "no production owner marker"),
        (catalog, owner, "", "missing contract_ test name"),
    ] {
        let output = run(catalog, owner, test);
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains(diagnostic));
    }
}

#[test]
fn scripted_test_filters_go_through_the_zero_match_guard() {
    let justfile = repo_file("justfile");
    assert!(
        justfile.contains("scripts/require-tests.sh cargo test \"$mode\""),
        "`just test PATTERN` must reject a pattern that runs no test"
    );
    let package = repo_file("scripts/fixtures/check-package.sh");
    for line in package.lines().filter(|line| line.contains("cargo test")) {
        assert!(
            line.trim_start()
                .starts_with("\"$require_tests\" cargo test"),
            "package check runs a filtered test without the guard: {line}"
        );
    }
    let scenarios = repo_file("scripts/test-scenarios/lib.sh");
    assert!(scenarios.contains("require-tests.sh\" \"$cargo_bin\" test"));
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[test]
fn full_test_reporting_executes_grouped_and_legacy_fixtures() {
    let temp = tempfile::tempdir().expect("report fixture tempdir");
    let grouped_phases = serde_json::json!({
        "live_import_rehearsal": {"status": "pass", "wall_s": 1.0},
        "scenarios": {"status": "pass", "wall_s": 2.0, "tests": 3},
        "offline_core": {"status": "pass", "wall_s": 3.0, "tests": 4},
        "static_checks": {"status": "pass", "wall_s": 4.0}
    });
    let legacy_phases = serde_json::json!({
        "docker_build": {"status": "pass", "wall_s": 1.0},
        "offline_all": {"status": "pass", "wall_s": 2.0, "tests": 5},
        "nodefault": {"status": "pass", "wall_s": 3.0},
        "gate": {"status": "pass", "wall_s": 4.0}
    });

    let grouped_record = temp.path().join("grouped.json");
    let legacy_record = temp.path().join("legacy.json");
    write_json(
        &grouped_record,
        &serde_json::json!({"phases": grouped_phases.clone(), "metrics": {}}),
    );
    write_json(
        &legacy_record,
        &serde_json::json!({"phases": legacy_phases.clone(), "metrics": {}}),
    );

    let render = repo_path("scripts/full-test/render_summary.py");
    let grouped_render = Command::new("python3")
        .arg(&render)
        .arg(&grouped_record)
        .args(["--result", "pass"])
        .output()
        .expect("render grouped fixture");
    assert!(grouped_render.status.success());
    assert_text_order(
        &command_text(&grouped_render),
        &[
            "static_checks",
            "offline_core",
            "scenarios",
            "live_import_rehearsal",
        ],
    );

    let legacy_render = Command::new("python3")
        .arg(&render)
        .arg(&legacy_record)
        .args(["--result", "pass"])
        .output()
        .expect("render legacy fixture");
    assert!(legacy_render.status.success());
    assert_text_order(
        &command_text(&legacy_render),
        &["gate", "nodefault", "offline_all", "docker_build"],
    );

    let diff = repo_path("scripts/full-test/diff_runs.sh");
    for (name, phases, order) in [
        (
            "grouped",
            grouped_phases,
            vec![
                "static_checks",
                "offline_core",
                "scenarios",
                "live_import_rehearsal",
            ],
        ),
        (
            "legacy",
            legacy_phases,
            vec!["gate", "nodefault", "offline_all", "docker_build"],
        ),
    ] {
        let runs = temp.path().join(name);
        std::fs::create_dir(&runs).expect("create report runs dir");
        for (timestamp, head) in [("20260716T000000", "old"), ("20260717T000000", "new")] {
            write_json(
                &runs.join(format!("{timestamp}.json")),
                &serde_json::json!({
                    "started_at": timestamp,
                    "branch": "fixture",
                    "head": head,
                    "phases": phases.clone(),
                    "metrics": {}
                }),
            );
        }
        let output = Command::new("bash")
            .arg(&diff)
            .env("KEI_FULL_TEST_RUNS_DIR", &runs)
            .output()
            .expect("diff run fixtures");
        assert!(
            output.status.success(),
            "diff fixture failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_text_order(&command_text(&output), &order);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn full_test_finalize_emits_metrics_and_cleans_staging() {
    let temp = tempfile::tempdir().expect("finalize fixture tempdir");
    let repo = temp.path().join("repo");
    let runs = temp.path().join("runs");
    let bin = temp.path().join("bin");
    std::fs::create_dir(&repo).expect("create fixture repo");
    std::fs::create_dir(&runs).expect("create finalize runs dir");
    std::fs::create_dir(&bin).expect("create stub bin dir");

    run_git(&repo, &["init", "-b", "fixture"]);
    run_git(&repo, &["config", "user.name", "Kei Test"]);
    run_git(&repo, &["config", "user.email", "kei-test@example.invalid"]);
    std::fs::write(repo.join("tracked.txt"), "fixture\n").expect("write fixture file");
    std::fs::write(repo.join("Cargo.lock"), "name = \"fixture\"\n")
        .expect("write fixture lockfile");
    run_git(&repo, &["add", "tracked.txt", "Cargo.lock"]);
    run_git(&repo, &["commit", "-m", "fixture"]);

    std::fs::write(runs.join(".current.jsonl"), full_test_phase_fixture())
        .expect("write phase fixture");
    std::fs::write(runs.join(".run-started-at"), "2026-07-17T12:34:56\n")
        .expect("write start fixture");
    let head = run_git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(runs.join(".run-start-head"), format!("{head}\n"))
        .expect("write start head fixture");
    std::fs::write(runs.join(".run-start-worktree-clean"), "true\n")
        .expect("write start worktree fixture");
    std::fs::write(runs.join(".run-marker"), "fixture\n").expect("write marker fixture");

    write_executable(&bin.join("cargo"), "#!/usr/bin/env bash\nexit 0\n");
    write_executable(&bin.join("docker"), "#!/usr/bin/env bash\nexit 1\n");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").expect("PATH must be set")
    );

    let valid = full_test_phase_fixture();
    for phase in [
        "static_checks",
        "offline_core",
        "nightly_tools",
        "package",
        "docker_full",
    ] {
        for status in ["missing", "skipped", "fail"] {
            let invalid: String = valid
                .lines()
                .filter_map(|line| {
                    if line.contains(&format!("\"phase\":\"{phase}\"")) {
                        (status != "missing")
                            .then(|| line.replace("\"pass\"", &format!("\"{status}\"")))
                    } else {
                        Some(line.to_owned())
                    }
                })
                .map(|line| format!("{line}\n"))
                .collect();
            std::fs::write(runs.join(".current.jsonl"), invalid).unwrap();
            let output = Command::new("bash")
                .arg(repo_path("scripts/full-test/finalize_run.sh"))
                .current_dir(&repo)
                .env("KEI_FULL_TEST_RUNS_DIR", &runs)
                .env("PATH", &path)
                .output()
                .unwrap();
            assert!(!output.status.success(), "must reject {phase}={status}");
            assert!(String::from_utf8_lossy(&output.stderr).contains(phase));
            assert!(runs.join(".current.jsonl").exists());
            assert!(runs.join(".run-marker").exists());
        }
    }
    // Explicit live skips are recorded, never converted to passing coverage.
    let valid = valid.replace(
        "\"phase\":\"live_provider\",\"status\":\"pass\"",
        "\"phase\":\"live_provider\",\"status\":\"skipped\"",
    );
    std::fs::write(runs.join(".current.jsonl"), valid).unwrap();

    let output = Command::new("bash")
        .arg(repo_path("scripts/full-test/finalize_run.sh"))
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .env("PATH", path)
        .output()
        .expect("finalize fixture run");
    assert!(
        output.status.success(),
        "finalize fixture failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let record_path = PathBuf::from(command_text(&output).trim());
    let record: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&record_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", record_path.display())),
    )
    .expect("parse finalized record");
    assert_eq!(record["started_at"], "2026-07-17T12:34:56");
    assert_eq!(record["head"], head);
    assert_eq!(record["end_head"], head);
    assert_eq!(record["start_worktree_clean"], true);
    assert_eq!(record["end_worktree_clean"], true);
    assert_eq!(record["phases"]["static_checks"]["status"], "pass");
    assert_eq!(record["phases"]["static_checks"]["tests"], 3);
    assert_eq!(record["phases"]["live_provider"]["status"], "skipped");
    assert!(record["metrics"].is_object());
    assert!(record["metrics"]["deps_count"].is_number());
    for staging in [
        ".current.jsonl",
        ".run-started-at",
        ".run-start-head",
        ".run-start-worktree-clean",
        ".run-marker",
    ] {
        assert!(
            !runs.join(staging).exists(),
            "finalize must remove {staging}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn full_test_head_change_is_not_current_validation() {
    let temp = tempfile::tempdir().expect("head change fixture tempdir");
    let repo = temp.path().join("repo");
    let runs = temp.path().join("runs");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&repo).expect("create fixture repo");
    std::fs::create_dir_all(&runs).expect("create fixture runs directory");
    std::fs::create_dir_all(&bin).expect("create stub bin directory");

    run_git(&repo, &["init", "-b", "feature"]);
    run_git(&repo, &["config", "user.name", "Kei Test"]);
    run_git(&repo, &["config", "user.email", "kei-test@example.invalid"]);
    std::fs::write(repo.join("tracked.txt"), "start\n").expect("write starting file");
    run_git(&repo, &["add", "tracked.txt"]);
    run_git(&repo, &["commit", "-m", "start"]);
    let start_head = run_git(&repo, &["rev-parse", "HEAD"]);

    let begin = Command::new(repo_path("scripts/full-test/begin_run.sh"))
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .output()
        .expect("begin full-test fixture run");
    assert!(
        begin.status.success(),
        "begin fixture failed: {}",
        String::from_utf8_lossy(&begin.stderr)
    );
    std::fs::write(runs.join(".current.jsonl"), full_test_phase_fixture())
        .expect("write phase fixture");

    std::fs::write(repo.join("tracked.txt"), "end\n").expect("write ending file");
    run_git(&repo, &["add", "tracked.txt"]);
    run_git(&repo, &["commit", "-m", "end"]);
    let end_head = run_git(&repo, &["rev-parse", "HEAD"]);

    write_executable(&bin.join("cargo"), "#!/usr/bin/env bash\nexit 0\n");
    write_executable(&bin.join("docker"), "#!/usr/bin/env bash\nexit 1\n");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").expect("PATH must be set")
    );
    let finalize = Command::new(repo_path("scripts/full-test/finalize_run.sh"))
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .env("PATH", path)
        .output()
        .expect("finalize full-test fixture run");
    assert!(
        finalize.status.success(),
        "finalize fixture failed: {}",
        String::from_utf8_lossy(&finalize.stderr)
    );

    let record_path = PathBuf::from(command_text(&finalize).trim());
    let record: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&record_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", record_path.display())),
    )
    .expect("parse head change record");
    assert_eq!(record["head"], start_head);
    assert_eq!(record["end_head"], end_head);
    assert_eq!(record["start_worktree_clean"], true);
    assert_eq!(record["end_worktree_clean"], true);

    let scope = Command::new(repo_path("scripts/just/review-scope.sh"))
        .arg("--validation-only")
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .output()
        .expect("check changed-head validation provenance");
    assert!(scope.status.success());
    let scope = command_text(&scope);
    assert!(scope.contains(&format!("validation_head: {start_head}")));
    assert!(scope.contains(&format!("validation_end_head: {end_head}")));
    assert!(
        scope.contains("validation_status: STALE"),
        "a run that changed heads must not be current:\n{scope}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn full_test_dirty_start_is_not_current_validation() {
    let temp = tempfile::tempdir().expect("dirty start fixture tempdir");
    let repo = temp.path().join("repo");
    let runs = temp.path().join("runs");
    let bin = temp.path().join("bin");
    std::fs::create_dir_all(&repo).expect("create fixture repo");
    std::fs::create_dir_all(&runs).expect("create fixture runs directory");
    std::fs::create_dir_all(&bin).expect("create stub bin directory");

    run_git(&repo, &["init", "-b", "feature"]);
    run_git(&repo, &["config", "user.name", "Kei Test"]);
    run_git(&repo, &["config", "user.email", "kei-test@example.invalid"]);
    std::fs::write(repo.join("tracked.txt"), "committed\n").expect("write committed file");
    run_git(&repo, &["add", "tracked.txt"]);
    run_git(&repo, &["commit", "-m", "base"]);
    let head = run_git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join("tracked.txt"), "validated dirty bytes\n")
        .expect("write dirty fixture");

    let begin = Command::new(repo_path("scripts/full-test/begin_run.sh"))
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .output()
        .expect("begin dirty fixture run");
    assert!(
        begin.status.success(),
        "begin fixture failed: {}",
        String::from_utf8_lossy(&begin.stderr)
    );
    std::fs::write(runs.join(".current.jsonl"), full_test_phase_fixture())
        .expect("write phase fixture");
    std::fs::write(repo.join("tracked.txt"), "committed\n").expect("restore committed file");

    write_executable(&bin.join("cargo"), "#!/usr/bin/env bash\nexit 0\n");
    write_executable(&bin.join("docker"), "#!/usr/bin/env bash\nexit 1\n");
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").expect("PATH must be set")
    );
    let finalize = Command::new(repo_path("scripts/full-test/finalize_run.sh"))
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .env("PATH", path)
        .output()
        .expect("finalize dirty fixture run");
    assert!(
        finalize.status.success(),
        "finalize fixture failed: {}",
        String::from_utf8_lossy(&finalize.stderr)
    );

    let record_path = PathBuf::from(command_text(&finalize).trim());
    let record: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&record_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", record_path.display())),
    )
    .expect("parse dirty-start record");
    assert_eq!(record["head"], head);
    assert_eq!(record["end_head"], head);
    assert_eq!(record["start_worktree_clean"], false);
    assert_eq!(record["end_worktree_clean"], true);

    let scope = Command::new(repo_path("scripts/just/review-scope.sh"))
        .arg("--validation-only")
        .current_dir(&repo)
        .env("KEI_FULL_TEST_RUNS_DIR", &runs)
        .output()
        .expect("check dirty-start validation provenance");
    assert!(scope.status.success());
    let scope = command_text(&scope);
    assert!(scope.contains("validation_start_worktree_clean: false"));
    assert!(scope.contains("validation_end_worktree_clean: true"));
    assert!(
        scope.contains("validation_status: STALE"),
        "a run that started dirty must not be current:\n{scope}"
    );
}

#[test]
fn scenario_fulltest_harness_rejects_unreferenced_helpers() {
    let full_test_dir = repo_path("scripts/full-test");
    let mut corpus = String::new();
    for path in [
        "justfile",
        "tests/README.md",
        "scripts/full-test/run_all.sh",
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
        if matches!(name, "run_all.sh") {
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

    let justfile = repo_file("justfile");
    let run_all = repo_file("scripts/full-test/run_all.sh");
    let finalize = repo_file("scripts/full-test/finalize_run.sh");
    assert!(
        !justfile.contains("backfill_metrics")
            && !run_all.contains("backfill_metrics")
            && !finalize.contains("backfill_metrics"),
        "historical metrics backfill helper must not be part of the current full-test path"
    );
    for expected in [
        r#"metrics_json=$("$script_dir/collect_metrics.py" 2>/dev/null || echo "{}")"#,
        "\"metrics\": json.loads(metrics_json or \"{}\")",
        "phases[phase] = rec",
    ] {
        assert!(
            finalize.contains(expected),
            "finalize_run must keep current metrics generation without a backfill step: {expected}"
        );
    }
}

#[test]
fn full_test_prereqs_report_script_tooling_gaps() {
    let prereqs = repo_file("scripts/full-test/check_prereqs.sh");

    for expected in [
        "optional-missing $cmd not found",
        "report_tool shellcheck shellcheck 1",
        "report_tool shfmt shfmt 1",
        "report_tool ruff ruff 1",
        "report_tool actionlint actionlint 1",
        "report_tool cargo-bloat cargo-bloat 1",
    ] {
        assert!(
            prereqs.contains(expected),
            "full-test prereqs must report script/tooling availability: {expected}"
        );
    }
}

#[test]
fn full_test_checks_gnu_linux_userland_before_begin_run() {
    let run_all = repo_file("scripts/full-test/run_all.sh");
    let check = repo_file("scripts/full-test/check_userland.sh");

    assert!(
        run_all.contains(r#""$script_dir/check_userland.sh""#),
        "full-test must check local userland before mutating run state"
    );
    let check_pos = run_all
        .find(r#""$script_dir/check_userland.sh""#)
        .expect("userland check must be present");
    let begin_pos = run_all
        .find(r#"run_id=$("$script_dir/begin_run.sh")"#)
        .expect("begin_run call must still exist");
    assert!(
        check_pos < begin_pos,
        "userland check must run before begin_run writes markers"
    );

    for expected in [
        "find does not support GNU -printf",
        "stat does not support GNU -c",
        "timeout command is present but failed a basic smoke test",
        "full-test: unsupported local userland",
        "GNU/Linux userland tools",
    ] {
        assert!(
            check.contains(expected),
            "userland check must explain unsupported local tooling: {expected}"
        );
    }
}

#[test]
fn full_test_docker_smokes_quote_configured_image() {
    let justfile = repo_file("justfile");
    let shell_suites = repo_file("scripts/full-test/run_shell_suites.sh");
    let docker_puid = repo_file("scripts/full-test/run_docker_puid_smoke.sh");
    let shell_lib = repo_file("tests/shell/lib.sh");

    for expected in [
        r#"docker run --rm "${KEI_DOCKER_IMAGE:-kei:dev}" --version"#,
        r#"docker run --rm "${KEI_DOCKER_IMAGE:-kei:dev}" --help"#,
        r#"timeout 8 docker run --rm -e ICLOUD_USERNAME=dummy@example.com "${KEI_DOCKER_IMAGE:-kei:dev}""#,
        "set +e",
        "[[ $rc -ne 2 ]]",
    ] {
        assert!(
            justfile.contains(expected),
            "docker-full recipe must use the configured, quoted docker image: {expected}"
        );
    }

    for expected in [
        r#"image="${KEI_DOCKER_IMAGE:-kei:dev}""#,
        r#"KEI_DOCKER_IMAGE="$image""#,
    ] {
        assert!(
            shell_suites.contains(expected),
            "shell suite runner must pass the selected docker image through: {expected}"
        );
    }
    assert!(
        docker_puid.contains(r#"image="${KEI_DOCKER_IMAGE:-kei:dev}""#),
        "docker PUID smoke must use the same KEI_DOCKER_IMAGE default as full-test"
    );
    assert!(
        shell_lib.contains(r#"printf '%s' "${KEI_DOCKER_IMAGE:-kei:latest}""#),
        "standalone shell tests must keep their documented local default"
    );
}

#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[test]
fn local_gate_includes_script_and_workflow_lint_recipes() {
    let justfile = repo_file("justfile");
    let ci = repo_file(".github/workflows/checks.yml");
    let gate = shell_block(&justfile, "\ngate:\n", "    ");
    let static_checks = shell_block(&justfile, "\nstatic-checks:\n", "    ");
    let scripts = shell_block(&justfile, "\nlint-scripts:\n", "    ");
    let workflows = shell_block(&justfile, "\nlint-workflows:\n", "    ");
    let ci_lint = ci
        .split_once("  script-lint:\n")
        .unwrap()
        .1
        .split_once("\n  typos:")
        .unwrap()
        .0;
    assert!(ci_lint.contains("run: bash scripts/ci/lint.sh"));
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

    // Retain CI tool pinning and aggregate-job reachability checks.
    for expected in [
        "jdx/mise-action@5228313ee0372e111a38da051671ca30fc5a96db",
        "actionlint = \"1.7.12\"",
        "ruff = \"0.16.3\"",
        "shellcheck = \"0.11.0\"",
        "shfmt = \"3.13.1\"",
    ] {
        assert!(
            ci_lint.contains(expected),
            "missing pinned CI tool: {expected}"
        );
    }
    let aggregate = ci.split_once("  ci:\n").unwrap().1;
    assert!(aggregate.contains("      - script-lint\n"));
}

#[test]
fn aggregate_ci_depends_on_no_default_feature_gate() {
    let ci = repo_file(".github/workflows/checks.yml");
    assert!(
        ci.contains("  test_no_default:\n"),
        "CI workflow must keep the no-default-features job"
    );

    let aggregate = ci
        .split_once("  ci:\n")
        .map(|(_, tail)| tail)
        .expect("CI aggregate job must exist");
    assert!(
        aggregate.contains("      - test_no_default\n"),
        "shared checks must require no-default-feature tests on main and in qualification"
    );
}

#[test]
fn rust_ci_runs_on_main_push_without_ci_coverage() {
    let ci = repo_file(".github/workflows/checks.yml");
    assert!(repo_file(".github/workflows/ci.yml").contains("  push:\n    branches: [main]"));
    assert!(ci.contains("  workflow_call:"));
    assert!(ci.contains("LIGHT_ENABLED: ${{ vars.CI_LIGHT_PR_ENABLED }}"));
    for stale in ["coverage-head", "coverage-base", "coverage-comment"] {
        assert!(
            !ci.contains(stale),
            "shared checks must not carry dead CI coverage surface: {stale}"
        );
    }
    assert!(
        !ci.contains("--no-report"),
        "shared checks must not run a non-gating coverage invocation"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn copies_stress_runs_in_main_and_qualification_checks() {
    // Exercise the real routing and fail-closed gate owners, including CLI
    // invocation, rather than duplicating their policy in this harness.
    let output = Command::new("python3")
        .args([
            "-m",
            "unittest",
            "discover",
            "-s",
            "scripts/ci",
            "-p",
            "test_*.py",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let ci = repo_file(".github/workflows/checks.yml");
    assert!(ci.contains("run: python3 scripts/ci/policy.py"));
    assert!(!ci.contains("needs.detect"));
    assert!(ci.contains("      - copies-stress\n"));
    assert!(repo_file(".github/workflows/ci.yml").contains("  workflow_dispatch:\n"));
    assert!(!ci.contains("  schedule:\n"));
    assert_eq!(
        repo_file("justfile")
            .matches(" --skip sync_core::tests::copies_stress")
            .count(),
        2
    );
}

#[cfg(target_os = "linux")]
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
            assert!(call.starts_with("sync_core::tests::copies_stress_"));
            assert!(call.contains(" --ignored --exact "));
        }
    }
}

#[test]
fn release_homebrew_downloads_fail_fast_and_verify_checksums() {
    let release = repo_file(".github/workflows/release.yml");
    let hardening = repo_file(".github/scripts/check_workflow_hardening.py");

    for expected in [
        "sha256sum -- *.tar.gz *.zip > SHA256SUMS.txt",
        r#"curl -fsSL "$BASE/SHA256SUMS.txt" -o /tmp/SHA256SUMS.txt"#,
        r#"curl -fsSL "$BASE/$file" -o "/tmp/$file""#,
        r#"expected_sha=$(awk -v file="$file" '$2 == file { print $1 }' /tmp/SHA256SUMS.txt)"#,
        r#"if [ "$actual_sha" != "$expected_sha" ]; then"#,
        r#"SHAS[$key]="$actual_sha""#,
    ] {
        assert!(
            release.contains(expected),
            "release Homebrew update must fail fast and verify checksums: {expected}"
        );
    }

    for expected in [
        r#"curl -fsSL "$BASE/SHA256SUMS.txt""#,
        r#"curl -fsSL "$BASE/$file""#,
        r#"expected_sha=$(awk -v file="$file""#,
        r#"if [ "$actual_sha" != "$expected_sha" ]; then"#,
        r#"SHAS[$key]="$actual_sha""#,
    ] {
        assert!(
            hardening.contains(expected),
            "workflow hardening script must pin release invariant: {expected}"
        );
    }
}

#[test]
fn release_attests_archives_and_published_container_digests() {
    let release = repo_file(".github/workflows/release.yml");
    let hardening = repo_file(".github/scripts/check_workflow_hardening.py");
    let action = "actions/attest-build-provenance";
    let action_sha = "977bb373ede98d70efdf65b84cb5f73e068dcc2a";

    assert_eq!(
        release.matches(&format!("{action}@{action_sha}")).count(),
        3,
        "the archive and tag-time container jobs must pin one provenance attestation each"
    );
    assert_eq!(
        release.matches("id-token: write").count(),
        2,
        "the tag-time release and containers jobs must grant id-token: write"
    );
    assert_eq!(
        release.matches("attestations: write").count(),
        2,
        "the tag-time release and containers jobs must grant attestations: write"
    );
    assert_eq!(
        release.matches("push-to-registry: true").count(),
        2,
        "each tag-time container attestation must push its bundle to the registry"
    );

    for expected in [
        "subject-path: |",
        "candidate/*.tar.gz",
        "candidate/*.zip",
        "candidate/SHA256SUMS.txt",
        r#"docker buildx imagetools inspect "$image:$version-$arch" --format '{{json .Manifest}}'"#,
        "jq -r .digest",
        "subject-name: ghcr.io/${{ github.repository }}",
        "subject-digest: ${{ steps.publish.outputs.amd64 }}",
        "subject-digest: ${{ steps.publish.outputs.arm64 }}",
    ] {
        assert!(
            release.contains(expected),
            "release provenance is missing pinned evidence: {expected}"
        );
    }
    assert_eq!(
        release
            .matches("subject-digest: ${{ steps.publish.outputs.amd64 }}")
            .count(),
        1,
        "the tag-time containers job must attest the amd64 digest"
    );
    assert_eq!(
        release
            .matches("subject-digest: ${{ steps.publish.outputs.arm64 }}")
            .count(),
        1,
        "the tag-time containers job must attest the arm64 digest"
    );

    let checksums = release
        .find("sha256sum -- *.tar.gz *.zip > SHA256SUMS.txt")
        .expect("release must generate checksums");
    let archive_attestation = release
        .find("subject-path: |")
        .expect("release must attest the archive bytes");
    let upload = release
        .find("- name: Upload release assets")
        .expect("release must upload the archives");
    assert!(
        checksums < archive_attestation && archive_attestation < upload,
        "archive attestation must run after checksums and before upload"
    );

    for expected in [
        action,
        action_sha,
        "id-token: write",
        "attestations: write",
        "subject-path: |",
        "subject-digest: ${{ steps.publish.outputs.amd64 }}",
        "subject-digest: ${{ steps.publish.outputs.arm64 }}",
        "push-to-registry: true",
        "jq -r .digest",
    ] {
        assert!(
            hardening.contains(expected),
            "workflow hardening must fail closed on release provenance: {expected}"
        );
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

#[cfg(target_os = "linux")]
#[test]
fn review_scope_reports_exact_diff_workspace_and_validation_provenance() {
    let temp = tempfile::tempdir().expect("review scope tempdir");
    let repo = temp.path().join("repo");
    let runs = temp.path().join("runs");
    std::fs::create_dir_all(&repo).expect("create fixture repo");
    std::fs::create_dir_all(&runs).expect("create fixture runs directory");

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

    let record = runs.join("latest.json");
    let abbreviated_head = head
        .get(..7)
        .expect("git SHA has at least seven ASCII bytes");
    write_json(
        &record,
        &serde_json::json!({
            "branch": "feature",
            "head": abbreviated_head,
            "end_head": head,
            "start_worktree_clean": true,
            "end_worktree_clean": true
        }),
    );
    let run_scope = || {
        Command::new(repo_path("scripts/just/review-scope.sh"))
            .arg("BASE=main")
            .current_dir(&repo)
            .env("KEI_FULL_TEST_RUNS_DIR", &runs)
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
        "validation_start_worktree_clean: true",
        "validation_end_worktree_clean: true",
        "validation_status: CURRENT",
    ] {
        assert!(
            current.contains(expected),
            "review scope output missing {expected}:\n{current}"
        );
    }

    write_json(
        &record,
        &serde_json::json!({"branch": "feature", "head": head, "end_head": head}),
    );
    assert!(
        command_text(&run_scope()).contains("validation_status: STALE"),
        "legacy records without worktree evidence must not be current"
    );

    write_json(
        &record,
        &serde_json::json!({
            "branch": "feature",
            "head": base,
            "end_head": base,
            "start_worktree_clean": true,
            "end_worktree_clean": true
        }),
    );
    assert!(
        command_text(&run_scope()).contains("validation_status: STALE"),
        "same-branch result at another head must be stale"
    );

    write_json(
        &record,
        &serde_json::json!({
            "branch": "other",
            "head": base,
            "end_head": base,
            "start_worktree_clean": true,
            "end_worktree_clean": true
        }),
    );
    assert!(
        command_text(&run_scope()).contains("validation_status: OTHER BRANCH"),
        "result from another branch must not prove the current head"
    );
}

#[test]
fn roundtrip_gate_documents_heuristic_limits_and_bypass_rationale() {
    let gate = repo_file("scripts/check-roundtrip-gate.sh");

    for expected in [
        "Heuristic diff guard for serializer changes",
        "intentionally heuristic",
        "false-positive",
        "false-negative",
        "review prompt, not proof that the code is wrong",
        "written reviewer rationale",
        "heuristic serializer change detected without a round-trip test edit",
    ] {
        assert!(
            gate.contains(expected),
            "roundtrip gate must document heuristic behavior and bypass rationale: {expected}"
        );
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
fn loopback_bound_tests_keep_explicit_skip_gate() {
    let helper = repo_file("src/test_helpers.rs");
    let metrics = repo_file("src/metrics.rs");
    let readme = repo_file("tests/README.md");

    for expected in [
        "loopback bind is not permitted on this host",
        "pub(crate) fn skip_if_loopback_bind_blocked",
        "pub(crate) async fn start_wiremock_or_skip",
        "macro_rules! start_wiremock_or_skip",
        "None => return",
    ] {
        assert!(
            helper.contains(expected),
            "loopback test helper must keep explicit skip support: {expected}"
        );
    }

    for expected in [
        "spawn_server_with_staleness_threshold_does_not_panic_inside_runtime",
        "spawn_server_serves_metrics_and_healthz_over_http",
        "skip_if_loopback_bind_blocked",
    ] {
        assert!(
            metrics.contains(expected),
            "metrics HTTP tests must remain covered by the loopback skip gate: {expected}"
        );
    }

    for expected in [
        "Some offline unit tests bind `127.0.0.1`",
        "Normal CI hosts still run the",
        "tests strictly; restricted sandboxes",
        "explicit skip line instead of a",
        "false bind failure",
    ] {
        assert!(
            readme.contains(expected),
            "tests/README.md must document loopback skip semantics: {expected}"
        );
    }
}

#[test]
fn deny_ignores_carry_removal_triggers() {
    let deny = repo_file("deny.toml");

    for expected in [
        "https://github.com/rhoopr/kei/issues/1066 removes chrono from the tree",
        "Remove this ignore once little_exif drops paste",
        "Remove these ignores once plist and little_exif can both resolve",
    ] {
        assert!(
            deny.contains(expected),
            "deny ignore must document removal trigger: {expected}"
        );
    }
}

#[test]
fn funding_file_contains_only_configured_sponsor_platforms() {
    let funding = repo_file(".github/FUNDING.yml");

    assert_eq!(
        funding.trim(),
        "ko_fi: rhoopr",
        "FUNDING.yml should not keep unconfigured GitHub template placeholders"
    );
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
        "classify_api_error",
        "classify_auth_error",
        "classify_auth_flow_error",
        "classify_cli_parse_exit",
        "classify_conditional_publish_error",
        "classify_exit_error",
        "classify_heif_layout_refusal",
        "classify_heif_metadata_limit",
        "classify_srp_post_error",
        "classify_support_error",
        "is_lasting_refusal",
        "is_session_error",
        "map_library_init_error",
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

#[test]
fn live_test_recipe_forces_all_features_after_nodefault_phase() {
    let justfile = repo_file("justfile");
    let live_case = justfile
        .split("live)")
        .nth(1)
        .and_then(|tail| tail.split(";;").next())
        .expect("justfile must have a live test recipe case");

    assert!(
        live_case.contains("for suite in sync state_auth import_existing_live; do")
            && live_case.contains("cargo test --all-features --test \"$suite\""),
        "`just test live` must rebuild each suite's child binary with XMP after full-test's no-default phase"
    );
}

#[test]
fn live_import_smoke_uses_toml_directory() {
    let smokes = repo_file("scripts/full-test/run_live_smokes.sh");

    assert!(
        smokes.contains("import-existing --dry-run --config \"$sync_config\""),
        "import-existing live smoke must pass the generated TOML config"
    );
    assert!(
        !smokes.contains("--recent") && !smokes.contains("--download-dir"),
        "import-existing live smoke must not use removed import flags"
    );
    assert!(
        smokes.contains("kei_seed_listed_state \"$DD\"") && !smokes.contains(".test-cookies}"),
        "live smokes must run in a scratch data dir with a listed catalog, never the shared session dir"
    );
    assert!(
        smokes
            .contains(r#"tmp_root="${TMPDIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/full-test/tmp}""#)
            && smokes.contains(r#"${KEI_TEST_DOWNLOAD_DIR:-$tmp_root/photos-test}"#),
        "live smoke download scratch should follow full-test's TMPDIR"
    );
}

#[test]
fn live_import_rehearsal_uses_shared_bounded_selection() {
    let rehearsal = repo_file("scripts/full-test/run_live_import_rehearsal.sh");
    assert!(
        rehearsal.contains("sync --no-progress-bar --config")
            && rehearsal.contains("kei_live_filters"),
        "live import rehearsal must seed from the shared single-pass selection"
    );
    assert!(
        rehearsal.contains("kei_preflight_selection")
            && rehearsal.contains("kei_seed_listed_state \"$data\""),
        "seed and import state must both start from the listed catalog"
    );
    assert!(
        rehearsal.contains("set +e\n    \"$@\" >\"$out\" 2>\"$err\"\n    local rc=$?\n    set -e"),
        "live import rehearsal must print command tails before propagating a failed command"
    );
    for command in [
        "import-existing --dry-run --no-progress-bar --config \"$import_config\"",
        "import-existing --no-progress-bar --config \"$import_config\"",
        "sync --no-progress-bar --config \"$import_config\"",
    ] {
        assert!(
            rehearsal.contains(command),
            "missing rehearsal step: {command}"
        );
    }
    assert!(
        !rehearsal.contains("--recent"),
        "import plans the whole selection; it takes no sample count"
    );
}

#[cfg(target_os = "linux")]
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
fn full_test_cross_zone_album_phase_is_opt_in_and_checks_source_zone() {
    let run_all = repo_file("scripts/full-test/run_all.sh");
    let script = repo_file("scripts/full-test/run_cross_zone_album_hydration.sh");
    let readme = repo_file("tests/README.md");

    assert!(
        run_all.contains(r#"if [[ -n "${KEI_FULL_TEST_CROSS_ZONE_ALBUM:-}" ]]; then"#),
        "cross-zone live full-test phase must stay opt-in"
    );
    assert!(
        run_all.contains(
            r#"run_live_phase live_cross_zone_album -- "$script_dir/run_cross_zone_album_hydration.sh""#
        ),
        "cross-zone album phase must use live phase wrapping for prereq and rate-limit handling"
    );
    assert!(
        script.contains("libraries = [\"all\"]"),
        "cross-zone fixture sync must include all visible libraries"
    );
    assert!(
        script.contains("AND f.zone <> 'PrimarySync'"),
        "cross-zone fixture assertion must prove a non-primary source zone"
    );
    assert!(
        script.contains("JOIN albums al ON al.name = f.album")
            && script.contains("WHERE al.title = '$quoted_album'"),
        "cross-zone fixture assertion must be tied to the selected album"
    );
    assert!(
        readme.contains("KEI_FULL_TEST_CROSS_ZONE_ALBUM"),
        "tests README must document the opt-in cross-zone fixture"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn full_test_cross_zone_album_requires_fixed_date_before_auth_and_preserves_selection() {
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
#[test]
fn full_test_offline_dispatch_preserves_features_and_checks_scenario_filters() {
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

#[cfg(target_os = "linux")]
#[test]
fn full_test_live_dispatch_runs_every_live_suite_and_propagates_failure() {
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

#[cfg(target_os = "linux")]
fn full_test_phase_fixture() -> String {
    [
        "static_checks",
        "offline_core",
        "nightly_tools",
        "package",
        "docker_full",
        "live_provider",
        "live_import_rehearsal",
    ]
    .iter()
    .map(|phase| {
        format!(
            "{{\"phase\":\"{phase}\",\"status\":\"pass\",\"exit\":0,\"wall_s\":1.25,\"tests\":3}}\n"
        )
    })
    .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn full_test_dispatch_reaches_required_phases_and_stops_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let scripts = root.join("scripts/full-test");
    let bin = root.join("bin");
    let runs = temp.path().join("runs");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::create_dir(&runs).unwrap();
    for name in [
        "run_all.sh",
        "begin_run.sh",
        "time_phase.sh",
        "finalize_run.sh",
        "render_summary.py",
    ] {
        write_executable(
            &scripts.join(name),
            &repo_file(&format!("scripts/full-test/{name}")),
        );
    }
    let recorder = r#"#!/bin/bash
set -euo pipefail
call=$(printf '%s' "${0##*/}"; if [[ $# -gt 0 ]]; then printf '\t%s' "$@"; fi)
printf '%s\n' "$call" >> "$CALL_LOG"
if [[ "$call" == "${FAIL_CALL:-}" ]]; then
    if [[ "${CANCEL_CHILD:-0}" == 1 ]]; then kill -TERM $$; fi
    exit 23
fi
if [[ "${0##*/}" == just || "${0##*/}" == run_* || "${0##*/}" == build_live_listing.sh ]]; then
    [[ "$TMPDIR" == "$KEI_FULL_TEST_TMPDIR" && "$TMP" == "$TMPDIR" && "$TEMP" == "$TMPDIR" ]]
    [[ "$KEI_TEST_SCRATCH_DIR" == "$TMPDIR/shell" ]]
    [[ "$KEI_DOCKER_IMAGE" == 'fixture image:dev' ]]
    [[ "$KEI_LIVE_LISTED_STATE_DIR" == "$KEI_TEST_SCRATCH_DIR/listed-state-run" ]]
    [[ "$KEI_LIVE_LISTING_CACHE_DIR" == "${KEI_TEST_ROOT:-$HOME/kei-testing}/live-listing-cache" ]]
fi
"#;
    write_executable(&bin.join("just"), recorder);
    for name in [
        "check_userland.sh",
        "check_prereqs.sh",
        "build_live_listing.sh",
        "run_shell_suites.sh",
        "run_live_smokes.sh",
        "run_live_import_rehearsal.sh",
        "run_cross_zone_album_hydration.sh",
        "diff_runs.sh",
    ] {
        write_executable(&scripts.join(name), recorder);
    }
    write_executable(
        &scripts.join("collect_metrics.py"),
        "#!/bin/bash\necho '{}'\n",
    );
    run_git(&root, &["init", "-b", "fixture"]);
    run_git(&root, &["config", "user.name", "Kei Test"]);
    run_git(&root, &["config", "user.email", "kei-test@example.invalid"]);
    std::fs::write(root.join("tracked"), "fixture").unwrap();
    run_git(&root, &["add", "tracked"]);
    run_git(&root, &["commit", "-m", "fixture"]);
    let log = temp.path().join("calls");
    let run = |fail: &str, cancel: bool| {
        std::fs::write(&log, "").unwrap();
        let output = Command::new("bash")
            .arg(scripts.join("run_all.sh"))
            .current_dir(&root)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("CALL_LOG", &log)
            .env("FAIL_CALL", fail)
            .env("CANCEL_CHILD", if cancel { "1" } else { "0" })
            .env("KEI_FULL_TEST_RUNS_DIR", &runs)
            .env("KEI_FULLTEST_LOG_DIR", temp.path().join("logs"))
            .env("KEI_FULL_TEST_TMPDIR", temp.path().join("tmp"))
            .env_remove("KEI_TEST_SCRATCH_DIR")
            .env("KEI_DOCKER_IMAGE", "fixture image:dev")
            .env("KEI_FULL_TEST_CROSS_ZONE_ALBUM", "fixture")
            .env("KEI_FULLTEST_VERBOSE", if cancel { "0" } else { "1" })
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
        "check_userland.sh",
        "check_prereqs.sh",
        "just\tstatic-checks",
        "just\ttest\toffline",
        "just\ttest\tnightly-tools",
        "just\ttest\tpackaging",
        "just\ttest\tdocker-full",
        "build_live_listing.sh",
        "just\ttest\tlive",
        "run_shell_suites.sh",
        "run_live_smokes.sh",
        "run_live_import_rehearsal.sh",
        "run_cross_zone_album_hydration.sh",
        "diff_runs.sh",
    ];
    let (output, calls) = run("", false);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(calls, expected);
    for call in expected {
        let (output, calls) = run(call, false);
        assert!(!output.status.success(), "must propagate {call}");
        assert_eq!(calls.last().unwrap(), call, "must stop after child failure");
        assert!(!command_text(&output).contains("Result: PASS"));
        assert!(!runs.join(".run-marker").exists());
    }
    let (output, calls) = run("just\ttest\toffline", true);
    assert!(
        !output.status.success(),
        "cancelled child must fail the run"
    );
    assert_eq!(calls.last().unwrap(), "just\ttest\toffline");
    assert!(!command_text(&output).contains("Result: PASS"));
    // Removing a required phase must not finalize an incomplete run as passing.
    let original = repo_file("scripts/full-test/run_all.sh");
    let omitted = original.replace("run_phase offline_core -- just test offline", ":");
    assert_ne!(omitted, original);
    std::fs::write(scripts.join("run_all.sh"), omitted).unwrap();
    let (output, _) = run("", false);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("offline_core"));
    assert!(!command_text(&output).contains("Result: PASS"));
}

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(target_os = "linux")]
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

#[cfg(unix)]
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
    for (pipeline, success) in [(pipeline, true), (early_close.as_str(), false)] {
        let command = format!(
            "set -o pipefail\ndocker() {{ printf 'Library: controlled\\n'; printf 'album %s\\n' {{1..10000}}; }}\n{pipeline}"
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

#[cfg(target_os = "linux")]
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
fn docker_publish_covers_real_build_inputs() {
    let workflow = repo_file(".github/workflows/docker.yml");
    for input in [
        "docker/**",
        ".dockerignore",
        "build.rs",
        ".github/workflows/docker.yml",
    ] {
        assert!(
            workflow
                .lines()
                .any(|line| line.trim() == format!("- {input}")),
            "Docker publication must include {input}"
        );
    }
    let dockerfile = repo_file("Dockerfile");
    assert!(dockerfile.contains("COPY Cargo.toml Cargo.lock build.rs ./"));
    assert!(!dockerfile.contains("ARG CARGO_TARGET\n"));
    assert!(!dockerfile.contains("ARG CARGO_LINKER_ENV\n"));
}

#[cfg(target_os = "linux")]
#[test]
fn docker_entrypoint_routes_visible_commands_before_conflicting_executables() {
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path();
    write_executable(&bin.join("kei"), "#!/bin/sh\nprintf '%s\\n' \"$@\"\n");
    for name in docker_visible_commands() {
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

#[cfg(target_os = "linux")]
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

    // The schema constants are in the code above the unit tests, which
    // create older schemas of their own.
    let source = repo_file("src/sync_core/state.rs");
    let (code, _) = source
        .split_once("\n#[cfg(test)]\nmod tests {")
        .unwrap_or_else(|| panic!("src/sync_core/state.rs has no unit test module"));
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
fn offline_tests_drop_full_test_live_listing_paths() {
    // full-test exports its live listing paths before the offline phase.
    // Offline fixtures that drive the live shell helpers would otherwise build
    // into the run's shared listing and the real listing cache.
    let run_all = repo_file("scripts/full-test/run_all.sh");
    let exported: Vec<&str> = run_all
        .lines()
        .filter_map(|line| line.trim().strip_prefix("export KEI_LIVE_"))
        .filter_map(|rest| rest.split('=').next())
        .collect();
    assert!(
        exported.contains(&"LISTED_STATE_DIR") && exported.contains(&"LISTING_CACHE_DIR"),
        "run_all.sh live listing exports changed: {exported:?}"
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
