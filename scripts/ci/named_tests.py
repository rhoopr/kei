#!/usr/bin/env python3
"""Check a complete offline suite log for tests that must have run and passed.

`cargo test` exits 0 when a renamed test, a new `#[ignore]` or a cfg change
drops a test, and the loopback fixtures return early when the host refuses a
local bind. This reads the Linux suite's output and fails unless every named
test, every `contract_` test in src/ and tests/ and every test
docs/dev/contract-clauses.toml links to a clause passed, and no loopback
fixture skipped. A required test that cannot run on Linux is listed in
NOT_ON_LINUX, so dropping one from Linux is a reviewed change.

  named_tests.py LOG
"""

import re
import sys

import contracts

# Safety contract and sync core tests in the library harness.
LIBRARY = (
    "sync_core::tests::cycle::an_interrupted_listing_resumes_from_its_last_saved_page",
    "download::file::transfer::tests::publication::attempt_download_happy_path_writes_and_renames",
    # Pins that make a change users would notice show up in review.
    "public_surface::the_public_surface_changes_only_on_purpose",
    "sync_core::tests::paths::the_planning_fingerprint_changes_only_on_purpose",
)
# A test that reads the maintenance guide (tests/behavioral/validation.rs).
DOCS = ("validation::maintenance_refresh_example_accepts_complete_sweep",)
NAMED = LIBRARY + DOCS

# Required tests compiled only for another platform, with that platform.
NOT_ON_LINUX = {
    "contract_download_folder_must_hold_saved_copies_a_drive_removed_mid_cycle_is_not_recreated": "windows",
    "contract_publish_stays_below_download_folder_a_linked_download_folder_is_refused_on_windows": "windows",
}

ANSI = re.compile(r"\x1b\[[0-9;]*m")
PASSED = re.compile(r"^test (\S+) \.\.\. ok$")
LOOPBACK_SKIP = re.compile(r"skipping .*loopback bind is not permitted")


def required_tests() -> set[str]:
    """Every `contract_` test and every test a contract clause links to."""
    return contracts.contract_tests() | contracts.linked_tests()


def problems(log: str, required: set[str] | None = None) -> list[str]:
    required = required_tests() if required is None else required
    lines = [ANSI.sub("", line).rstrip("\r") for line in log.splitlines()]
    passed = {match[1] for line in lines if (match := PASSED.match(line))}
    # Integration tests print bare names and library tests their module path.
    passed_fns = {name.rsplit("::", 1)[-1] for name in passed}
    found = [f"{name} did not run and pass" for name in NAMED if name not in passed]
    if not any(name.startswith("contract_") for name in required):
        found.append("no contract_ tests were found in src/ or tests/")
    for name in sorted(required - NOT_ON_LINUX.keys()):
        if name not in passed_fns:
            found.append(f"{name} did not run and pass")
    for name, platform in sorted(NOT_ON_LINUX.items()):
        if name not in required:
            found.append(f"NOT_ON_LINUX lists {name}, which no longer exists")
        elif name in passed_fns:
            found.append(f"NOT_ON_LINUX lists {name} as {platform}-only, but it ran on Linux")
    if any(LOOPBACK_SKIP.search(line) for line in lines):
        found.append("a test skipped because loopback bind is unavailable")
    return found


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: named_tests.py LOG", file=sys.stderr)
        return 2
    with open(sys.argv[1], encoding="utf-8", errors="replace") as log:
        text = log.read()
    required = required_tests()
    found = problems(text, required)
    for problem in found:
        print(f"named tests: {problem}", file=sys.stderr)
    if found:
        return 1
    print(f"named tests: all {len(NAMED) + len(required - NOT_ON_LINUX.keys())} passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
