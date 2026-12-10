#!/usr/bin/env python3
"""Fail a pull request that changes the public surface without a changelog entry.

`tests/data/public-surface.txt` lists what people script against: commands
and flags, config keys, exit codes, metrics, notification variables, and the
fields of the report, `health.json` and `kei manifest`. A Rust test keeps it
equal to the code (src/public_surface.rs), so a change to any of those
changes the file. kei may change them on purpose; this check only makes sure
the pull request tells users, in `CHANGELOG.md`.

  BASE_SHA=<base commit> surface_changelog.py

Compares the checked-out commit with its merge base with BASE_SHA.
"""

from __future__ import annotations

import os
import subprocess
import sys

SURFACE = "tests/data/public-surface.txt"
CHANGELOG = "CHANGELOG.md"


def problem(changed: set[str]) -> str | None:
    """What is wrong with a pull request that changes these files, if anything."""
    if SURFACE in changed and CHANGELOG not in changed:
        return (f"{SURFACE} changed, so a command, flag, config key, exit code, metric or output field "
                f"changed. Add a {CHANGELOG} entry that says what changes for users.")
    return None


def changed_files(base: str) -> set[str]:
    names = subprocess.run(["git", "diff", "--name-only", f"{base}...HEAD"],
                           check=True, capture_output=True, text=True).stdout
    return set(names.split())


def main() -> int:
    base = os.environ.get("BASE_SHA", "")
    if not base:
        print("surface changelog: set BASE_SHA to the pull request's base commit", file=sys.stderr)
        return 2
    found = problem(changed_files(base))
    if found:
        print(f"surface changelog: {found}", file=sys.stderr)
        return 1
    print("surface changelog: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
