#!/usr/bin/env python3
"""Choose the PR baseline's work from the files a pull request changes.

Every PR runs Quality. A docs-only PR stops there. Any other PR, including
one that edits a doc a Rust test reads, also runs Clippy, the
no-default-features job and the complete offline suite on Linux; a PR that
changes platform-sensitive code runs that suite on macOS and Windows too.
This file is the only place the rule lives; pr.yml reads its outputs and the
CI gate below requires the jobs it selected.

  routing.py route   write build=/platform= to $GITHUB_OUTPUT (PR merge commit)
  routing.py gate    check the PR baseline results in $NEEDS
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass, field

from gate import check

# File publication and replacement, the shared filesystem helpers, the drain
# that writes copies, and the metadata writers.
PLATFORM_TREES = (
    "src/download/file/",
    "src/download/metadata/",
    "src/download/heif/",
    "src/download/metadata_pass/",
    ".github/workflows/",
)
PLATFORM_FILES = frozenset({
    "src/download/file.rs",
    "src/download/metadata.rs",
    "src/download/heif.rs",
    "src/fs_util.rs",
    "src/sync_core/drain.rs",
    # The Windows job registers the Task Scheduler task this guide documents.
    "docs/background-sync.md",
    "scripts/ci/check-task-scheduler.ps1",
})
# The safety contract catalog. Every owner file a contract row lists is
# platform-sensitive: the contracts are what the macOS and Windows suites
# exist to keep true there.
CATALOG = "docs/dev/architecture.md"
CATALOG_ROW = re.compile(r"(?m)^\| `[A-Z][A-Z0-9_]*` \| ([^|]*) \|")
OWNER = re.compile(r"`([^`\s]+\.rs)`")
# Build inputs, wherever they are.
PLATFORM_NAMES = frozenset({"Cargo.toml", "Cargo.lock", "build.rs"})
# `cfg(windows)`, `cfg(not(unix))`, `cfg!(windows)`, `cfg_attr(unix, ...)`,
# any `target_os`, `target_family`, `target_env` or `target_vendor` condition,
# and platform-only standard library paths such as `std::os::unix::fs`.
PLATFORM_ANYWHERE = re.compile(r"\btarget_(?:os|family|env|vendor)\b|\bstd::os::(?:unix|windows|macos|linux|wasi)\b")
CFG_START = re.compile(r"\bcfg(?:_attr)?!?\s*\(")
PLATFORM_TOKEN = re.compile(r"\b(?:windows|unix|target_os|target_family)\b")

# Docs-only: Markdown anywhere, anything under docs/, and the license and
# logo images. Nothing here is compiled, and the Quality job still runs the
# checks that read docs (the contract catalog in docs/dev/architecture.md and
# the Python tests).
#
# Except the docs that the Rust tests in DOC_TESTS read. The offline suite
# runs those tests, so an edit to one of these docs runs the build jobs.
# test_routing.py fails when those tests read a doc missing here.
DOCS_TREES = ("docs/", "assets/")
DOCS_SUFFIXES = (".md",)
DOCS_FILES = frozenset({"LICENSE"})
DOC_TESTS = ("tests/branch_static.rs", "tests/behavioral/validation.rs", "tests/media_fixtures.rs")
DOC_TEST_INPUTS = frozenset({
    ".github/pull_request_template.md",
    "CHANGELOG.md",
    "CONTRIBUTING.md",
    "docs/background-sync.md",
    "docs/backup-maintenance.md",
    "docs/dev/sync-core.md",
    "docs/migration-from-icloudpd.md",
    "docs/upgrade.md",
    "tests/README.md",
    "tests/data/README.md",
})


@dataclass
class Route:
    build: bool = False
    platform: bool = False
    reasons: list[str] = field(default_factory=list)


def is_docs(path: str) -> bool:
    return path in DOCS_FILES or path.startswith(DOCS_TREES) or path.lower().endswith(DOCS_SUFFIXES)


def has_platform_cfg(text: str) -> bool:
    if PLATFORM_ANYWHERE.search(text):
        return True
    for start in CFG_START.finditer(text):
        depth, end = 1, start.end()
        while depth and end < len(text):
            depth += {"(": 1, ")": -1}.get(text[end], 0)
            end += 1
        if PLATFORM_TOKEN.search(text, start.end(), end):
            return True
    return False


def contract_owners(catalogs: list[str]) -> frozenset[str]:
    """The owner files of every safety contract in these catalog texts."""
    return frozenset(owner for text in catalogs for cell in CATALOG_ROW.findall(text) for owner in OWNER.findall(cell))


def platform_reason(path: str, sources: list[str], owners: frozenset[str] = frozenset()) -> str | None:
    """Why a changed path needs the platform tests. `sources` holds the file's
    text before and after the change, where each exists; `owners` the safety
    contract owner files."""
    if path.startswith(PLATFORM_TREES) or path in PLATFORM_FILES:
        return f"{path} is platform-sensitive"
    if path in owners:
        return f"{path} owns a safety contract"
    if path.rsplit("/", 1)[-1] in PLATFORM_NAMES:
        return f"{path} is a build input"
    if path.endswith(".rs") and any(has_platform_cfg(text) for text in sources):
        return f"{path} has platform cfg code"
    return None


def classify(changes: list[tuple[str, str]], sources, owners: frozenset[str] = frozenset()) -> Route:
    """`changes` is (status, path) from `git diff --name-status --no-renames`;
    `sources(path)` returns the texts of that path before and after, and
    `owners` holds the safety contract owner files before and after."""
    route = Route()
    if not changes:
        # Nothing to compare is not proof of a docs-only change.
        route.build = True
        route.reasons.append("no changed files were found; running the build jobs")
    for status, path in changes:
        # A deleted or renamed document can break code that includes it.
        if not is_docs(path) or status.startswith("D"):
            route.build = True
        reason = platform_reason(path, sources(path) if path.endswith(".rs") else [], owners)
        if reason:
            route.build = route.platform = True
            route.reasons.append(reason)
        elif path in DOC_TEST_INPUTS:
            route.build = True
            route.reasons.append(f"{path} is read by the Rust doc tests")
    return route


def git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def base_commit() -> str:
    """The base a pull request's merge commit was made on, or, outside a
    merge commit, the merge base with $BASE_SHA."""
    parents = git("rev-list", "--parents", "-n", "1", "HEAD").split()
    if len(parents) == 3:
        return parents[1]
    return git("merge-base", os.environ["BASE_SHA"], "HEAD").strip()


def changed(base: str) -> list[tuple[str, str]]:
    out = git("diff", "--name-status", "--no-renames", "-z", base, "HEAD").split("\0")
    return [(out[i], out[i + 1]) for i in range(0, len(out) - 1, 2)]


def revision_text(rev: str, path: str) -> list[str]:
    result = subprocess.run(["git", "show", f"{rev}:{path}"], capture_output=True, check=False)
    return [result.stdout.decode("utf-8", "replace")] if result.returncode == 0 else []


def route_main() -> None:
    base = base_commit()
    owners = contract_owners(revision_text(base, CATALOG) + revision_text("HEAD", CATALOG))
    if not owners:
        raise ValueError(f"no safety contract owners were found in {CATALOG}")
    route = classify(changed(base), lambda path: revision_text(base, path) + revision_text("HEAD", path), owners)
    outputs = {"build": route.build, "platform": route.platform}
    lines = [f"{name}={str(value).lower()}" for name, value in outputs.items()]
    print("\n".join(lines + route.reasons))
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
            out.write("\n".join(lines) + "\n")
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            work = "docs-only: Quality only" if not route.build else (
                "build jobs; tests on Linux, macOS and Windows" if route.platform else "build jobs; tests on Linux")
            summary.write(f"## PR routing\n\n{work}\n\n" + "".join(f"- {r}\n" for r in route.reasons[:50]))


def required(needs: dict) -> list[str]:
    """The jobs the route selected. A missing or unreadable route fails."""
    outputs = needs.get("route", {}).get("outputs") or {}
    flags = {name: outputs.get(name) for name in ("build", "platform")}
    if needs.get("route", {}).get("result") != "success" or any(v not in {"true", "false"} for v in flags.values()):
        raise ValueError(f"route did not decide the PR's work: {flags}")
    if flags["platform"] == "true" and flags["build"] != "true":
        raise ValueError("platform tests were selected without the build jobs")
    jobs = ["route", "quality"]
    if flags["build"] == "true":
        # The tests job runs macOS and Windows as well when platform is true.
        jobs += ["clippy", "no_default", "tests"]
    return jobs


def gate_main() -> None:
    needs = json.loads(os.environ["NEEDS"])
    jobs = required(needs)
    check(needs, jobs)
    print("Required and passed: " + ", ".join(jobs))


if __name__ == "__main__":
    commands = {"route": route_main, "gate": gate_main}
    if len(sys.argv) != 2 or sys.argv[1] not in commands:
        sys.exit("usage: routing.py route|gate")
    try:
        commands[sys.argv[1]]()
    except (KeyError, ValueError, TypeError, subprocess.CalledProcessError) as error:
        sys.exit(f"routing {sys.argv[1]}: {error!r}")
