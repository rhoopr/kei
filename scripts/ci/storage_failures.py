#!/usr/bin/env python3
"""Read a storage-matrix test log: which tests failed, and why.

    storage_failures.py summary NAME LOG

prints a Markdown section for NAME's volume: each failed test with the first
line of its panic message, so the step summary shows every failure even when
the log itself is long. Exits 1 when the log names no failed test.
"""

import re
import sys
from pathlib import Path

PANIC = re.compile(r"^thread '([^']+)' \(\d+\) panicked at (.+):$|^thread '([^']+)' panicked at (.+):$")
FAILED = re.compile(r"^test (\S+) \.\.\. FAILED$")


def failures(text: str) -> dict[str, str]:
    """Each failed test, mapped to the first line of its panic message ('' when none was printed)."""
    lines = text.splitlines()
    failed = {match.group(1): "" for line in lines if (match := FAILED.match(line))}
    # The list after the last `failures:` header names every failed test,
    # including ones whose `... FAILED` line was interleaved with other output.
    for index in range(len(lines) - 1, -1, -1):
        if lines[index] == "failures:":
            for line in lines[index + 1:]:
                if not line.startswith("    "):
                    break
                failed.setdefault(line.strip(), "")
            break
    for index, line in enumerate(lines):
        match = PANIC.match(line)
        if not match:
            continue
        name = match.group(1) or match.group(3)
        if name in failed and not failed[name]:
            # The message runs to the next blank line; keep each line short so
            # an assertion's `left:` and `right:` survive a long first line.
            message = []
            for later in lines[index + 1:index + 8]:
                if not later.strip() or later.startswith("note: run with"):
                    break
                message.append(later.strip()[:300])
            where = match.group(2) or match.group(4)
            failed[name] = f"{' | '.join(message)} ({where})" if message else where
    return failed


SECTION = re.compile(r"^---- (\S+) stdout ----$")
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


def main(argv: list[str]) -> int:
    if len(argv) == 4 and argv[1] == "summary":
        text = Path(argv[3]).read_text(errors="replace")
        sys.stdout.write(summary(argv[2], text))
        # No failed test named: the run broke some other way; show the log tail.
        return 0 if failures(text) else 1
    print(__doc__.strip(), file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
