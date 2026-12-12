"""Finish a `mise upgrade --bump` for the Tool version bump workflow.

With a minimum release age, mise picks the newest release old enough, which
can be older than the pin already in mise.toml. This keeps every pin that is
newer than mise's choice, then makes ruff.toml require the pinned ruff.

Usage: tool_bump.py BEFORE_MISE_TOML MISE_TOML RUFF_TOML
"""

import re
import sys
import tomllib
from pathlib import Path


def version_key(version: str) -> tuple[int, ...]:
    return tuple(int(part) for part in version.split("."))


def keep_newer_pins(before: str, after: str) -> str:
    """Return `after` with any tool that moved to an older version put back."""
    old = tomllib.loads(before)["tools"]
    new = tomllib.loads(after)["tools"]
    for tool, version in new.items():
        if tool in old and version_key(version) < version_key(old[tool]):
            pattern = rf'(?m)^("?{re.escape(tool)}"? = )"{re.escape(version)}"$'
            after, count = re.subn(pattern, rf'\g<1>"{old[tool]}"', after)
            if count != 1:
                raise ValueError(f"cannot restore the {tool} pin in mise.toml")
    return after


def require_ruff(ruff_toml: str, ruff: str) -> str:
    updated, count = re.subn(r'(?m)^required-version = ".*"$', f'required-version = "=={ruff}"', ruff_toml)
    if count != 1:
        raise ValueError("ruff.toml has no required-version line")
    return updated


def main(argv: list[str]) -> int:
    before_path, mise_path, ruff_path = map(Path, argv)
    mise_toml = keep_newer_pins(before_path.read_text(), mise_path.read_text())
    mise_path.write_text(mise_toml)
    ruff = tomllib.loads(mise_toml)["tools"]["ruff"]
    ruff_path.write_text(require_ruff(ruff_path.read_text(), ruff))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
