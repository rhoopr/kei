#!/usr/bin/env python3
"""Check a complete offline suite log for tests that must have run and passed.

`cargo test` exits 0 when a renamed test, a new `#[ignore]` or a cfg change
drops a test, and the loopback fixtures return early when the host refuses a
local bind. This reads the Linux suite's output and fails unless every named
test passed and no loopback fixture skipped.

  named_tests.py LOG
"""

import re
import sys

# Safety contract and sync core tests in the library harness.
LIBRARY = (
    "download::file::publication::tests::contract_file_publish_no_overwrite_destination_already_exists",
    "sync_core::tests::cycle::an_interrupted_listing_resumes_from_its_last_saved_page",
    "download::file::transfer::tests::publication::attempt_download_happy_path_writes_and_renames",
    # Pins that make a change users would notice show up in review.
    "public_surface::the_public_surface_changes_only_on_purpose",
    "sync_core::tests::paths::the_planning_fingerprint_changes_only_on_purpose",
)
# The real kei binary killed at named points, then run again (tests/kill_recovery.rs).
KILL_RECOVERY = (
    "contract_restart_resumes_owed_work_killed_mid_download_leaves_no_partial_copy",
    "contract_restart_resumes_owed_work_killed_after_publication_keeps_and_records_the_file",
    "contract_metadata_completes_after_restart_killed_after_a_metadata_receipt",
    "contract_metadata_completes_after_restart_killed_after_an_embedded_publish",
    "contract_restart_resumes_owed_work_killed_between_listing_pages",
    "contract_temp_file_delete_requires_durable_ownership_killed_after_swapping_in_a_metadata_rewrite",
)
# A test that reads the maintenance guide (tests/behavioral/validation.rs).
DOCS = ("validation::maintenance_refresh_example_accepts_complete_sweep",)
REQUIRED = LIBRARY + KILL_RECOVERY + DOCS

ANSI = re.compile(r"\x1b\[[0-9;]*m")
PASSED = re.compile(r"^test (\S+) \.\.\. ok$")
LOOPBACK_SKIP = re.compile(r"skipping .*loopback bind is not permitted")


def problems(log: str) -> list[str]:
    lines = [ANSI.sub("", line).rstrip("\r") for line in log.splitlines()]
    passed = {match[1] for line in lines if (match := PASSED.match(line))}
    found = [f"{name} did not run and pass" for name in REQUIRED if name not in passed]
    if any(LOOPBACK_SKIP.search(line) for line in lines):
        found.append("a test skipped because loopback bind is unavailable")
    return found


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: named_tests.py LOG", file=sys.stderr)
        return 2
    with open(sys.argv[1], encoding="utf-8", errors="replace") as log:
        found = problems(log.read())
    for problem in found:
        print(f"named tests: {problem}", file=sys.stderr)
    if found:
        return 1
    print(f"named tests: all {len(REQUIRED)} passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
