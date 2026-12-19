"""Read the safety contract catalog and find the tests that check it.

scripts/check-contracts, routing.py and named_tests.py all read the catalog
and the tests through this module, so they cannot disagree about what a
contract's owner files or its tests are.
"""

from __future__ import annotations

import re
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CATALOG = "docs/dev/architecture.md"
CLAUSES = "docs/dev/contract-clauses.toml"

# A catalog row: | `CONTRACT_ID` | owner files | required behavior |
CATALOG_ROW = re.compile(r"(?m)^\| `([A-Z][A-Z0-9_]*)` \| ([^|]*) \|")
OWNER = re.compile(r"`([^`\s]+\.rs)`")
# A function with a test attribute, possibly followed by other attributes
# and comments, such as `#[cfg(unix)]` or `#[tracing_test::traced_test]`.
TEST_FN = re.compile(
    r"#\[(?:tokio::)?test(?:\([^)]*\))?\]\s*"
    r"(?:(?:#\[[^\]]*\]|//[^\n]*)\s*)*"
    r"(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)\s*\("
)


def catalog(text: str) -> list[tuple[str, list[str]]]:
    """Each catalog row's contract ID and owner files, in order."""
    return [(contract_id, OWNER.findall(cell)) for contract_id, cell in CATALOG_ROW.findall(text)]


def owners(texts: list[str]) -> frozenset[str]:
    """The owner files of every contract in these catalog texts."""
    return frozenset(owner for text in texts for _, files in catalog(text) for owner in files)


def test_functions(text: str) -> list[tuple[str, int]]:
    """Each test function in Rust source, with the offset of its attribute."""
    return [(match[1], match.start()) for match in TEST_FN.finditer(text)]


def rust_files(root: Path = ROOT) -> list[Path]:
    """Every Rust file in src/ and tests/."""
    return [path for tree in ("src", "tests") for path in sorted((root / tree).rglob("*.rs"))]


def contract_tests(root: Path = ROOT) -> set[str]:
    """Every `contract_` test function in src/ and tests/."""
    return {
        name
        for path in rust_files(root)
        for name, _ in test_functions(path.read_text(encoding="utf-8"))
        if name.startswith("contract_")
    }


def linked_tests(root: Path = ROOT) -> set[str]:
    """Every test docs/dev/contract-clauses.toml links to a clause."""
    path = root / CLAUSES
    if not path.is_file():
        return set()
    links = tomllib.loads(path.read_text(encoding="utf-8"))
    return {test for entries in links.values() for entry in entries for test in entry.get("tests", [])}
