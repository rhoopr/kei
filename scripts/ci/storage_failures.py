#!/usr/bin/env python3
"""Read a storage-matrix test log: which tests failed, and why.

    storage_failures.py summary NAME LOG
    storage_failures.py check NAME LOG BASELINE

`summary` prints a Markdown section for NAME's volume: each failed test
with its panic message and kei's warnings, so the step summary shows every
failure even when the log itself is long. It exits 1 when the log names no
failed test.

`check` compares the log with NAME's expected failures in BASELINE (see
scripts/ci/storage-baseline.toml) and exits 1 on any difference: a new
failure, an expected failure with another message, an expected failure
that now passes, or an expected test that did not run.
"""

import re
import sys
import tomllib
from pathlib import Path

PANIC = re.compile(r"^thread '([^']+)' \(\d+\) panicked at (.+):$|^thread '([^']+)' panicked at (.+):$")
FAILED = re.compile(r"^test (\S+) \.\.\. FAILED$")
SECTION = re.compile(r"^---- (\S+) stdout ----$")


def failures(text: str) -> dict[str, str]:
    """Each failed test, mapped to the first line of its panic message ('' when none was printed)."""
    lines = text.splitlines()
    # The list after the last `failures:` header names exactly the failed
    # tests. A test that runs another in a child process prints the child's
    # `... FAILED` line too, so those lines count only when the run stopped
    # before printing the list.
    failed: dict[str, str] = {}
    for index in range(len(lines) - 1, -1, -1):
        if lines[index] == "failures:" and index + 1 < len(lines) and lines[index + 1].startswith("    "):
            for line in lines[index + 1:]:
                if not line.startswith("    "):
                    break
                failed[line.strip()] = ""
            break
    if not failed:
        failed = {match.group(1): "" for line in lines if (match := FAILED.match(line))}
    # A test's own section wins: a test that runs another in a child process
    # prints the child's panic inside its own section.
    own: set[str] = set()
    section = None
    for index, line in enumerate(lines):
        if heading := SECTION.match(line):
            section = heading.group(1)
            continue
        match = PANIC.match(line)
        if not match:
            continue
        name = match.group(1) or match.group(3)
        if name in failed and name not in own and (name == section or not failed[name]):
            if name == section:
                own.add(name)
            # The message runs to the next blank line. Each line is capped so a
            # long report cannot hide an assertion's `left:` and `right:`.
            message = []
            for later in lines[index + 1:index + 8]:
                if not later.strip() or later.startswith("note: run with"):
                    break
                message.append(later.strip()[:2000])
            where = match.group(2) or match.group(4)
            failed[name] = f"{' | '.join(message)} ({where})" if message else where
    return failed


WARNING = re.compile(r"^\S+Z\s+(WARN|ERROR) (\S+): (.*)$")


def warnings(text: str) -> dict[str, list[str]]:
    """kei's WARN and ERROR lines from each failed test's captured output, at most 3 each."""
    found: dict[str, list[str]] = {}
    current = None
    for line in text.splitlines():
        if match := SECTION.match(line):
            current = match.group(1)
        elif line == "failures:" or line.startswith("test result:"):
            current = None
        elif current and (match := WARNING.match(line)):
            lines = found.setdefault(current, [])
            if len(lines) < 3:
                lines.append(f"{match.group(1)} {match.group(3)}"[:300])
    return found


def summary(name: str, text: str) -> str:
    failed = failures(text)
    logged = warnings(text)
    out = [f"### {name}: {len(failed)} failed", ""]
    for test, reason in sorted(failed.items()):
        out.append(f"- `{test}`: {reason or 'no panic message'}")
        out.extend(f"  - {line}" for line in logged.get(test, []))
    return "\n".join(out) + "\n"


PASSED = re.compile(r"^test (\S+) \.\.\. ok$")
KINDS = {"storage", "refusal", "bug"}


def expected(baseline: dict, volume: str) -> dict[str, str]:
    """Each test expected to fail on VOLUME, mapped to the text its failure must contain."""
    found: dict[str, str] = {}
    for group in baseline.get("expected", []):
        kind = group.get("kind")
        if kind not in KINDS:
            raise ValueError(f"kind must be one of {sorted(KINDS)}, not {kind!r}")
        if kind == "bug" and not isinstance(group.get("issue"), int):
            raise ValueError(f"an expected failure of kind bug names its issue: {group.get('why')!r}")
        if not group.get("why") or not group.get("message") or not group.get("tests"):
            raise ValueError(f"every group needs why, message and tests: {group!r}")
        if volume not in group.get("volumes", []):
            continue
        for test in group["tests"]:
            if test in found:
                raise ValueError(f"{test} is listed twice for {volume}")
            found[test] = group["message"]
    return found


def check(volume: str, text: str, baseline: dict) -> list[str]:
    """What differs from the baseline; empty when the run matches it."""
    if not re.search(r"(?m)^test result: ", text):
        return ["the tests did not finish; see the log"]
    failed = failures(text)
    passed = {match.group(1) for line in text.splitlines() if (match := PASSED.match(line))}
    problems = []
    wanted = expected(baseline, volume)
    for test, reason in sorted(failed.items()):
        if test not in wanted:
            problems.append(f"new failure: `{test}`: {reason or 'no panic message'}")
        elif wanted[test] not in reason:
            problems.append(f"fails differently: `{test}`: {reason or 'no panic message'} "
                            f"(expected {wanted[test]!r})")
    for test in sorted(set(wanted) - set(failed)):
        if test in passed:
            problems.append(f"now passes; remove it from the baseline: `{test}`")
        else:
            problems.append(f"did not run; renamed or removed? `{test}`")
    return problems


def main(argv: list[str]) -> int:
    if len(argv) == 5 and argv[1] == "check":
        text = Path(argv[3]).read_text(errors="replace")
        baseline = tomllib.loads(Path(argv[4]).read_text())
        problems = check(argv[2], text, baseline)
        if problems:
            print(f"### {argv[2]}: differs from the baseline\n")
            print("\n".join(f"- {problem}" for problem in problems) + "\n")
            return 1
        count = len(expected(baseline, argv[2]))
        print(f"storage matrix: {argv[2]} matches the baseline ({count} expected failures)", file=sys.stderr)
        return 0
    if len(argv) == 4 and argv[1] == "summary":
        text = Path(argv[3]).read_text(errors="replace")
        sys.stdout.write(summary(argv[2], text))
        # No failed test named: the run broke some other way; show the log tail.
        return 0 if failures(text) else 1
    print(__doc__.strip(), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
