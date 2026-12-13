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
            message = next((later for later in lines[index + 1:index + 4] if later.strip()), "")
            where = match.group(2) or match.group(4)
            failed[name] = f"{message.strip()} ({where})" if message else where
    return failed


def summary(name: str, text: str) -> str:
    failed = failures(text)
    out = [f"### {name}: {len(failed)} failed", ""]
    for test, reason in sorted(failed.items()):
        out.append(f"- `{test}`: {reason or 'no panic message'}"[:600])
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
