"""The Docker quick starts name one minor-version image tag, never `latest`.

A new minor version can refuse an older config, so a quick start that names
`latest` would move an unattended backup onto it at the next pull. The `X.Y`
tag gets that minor version's fixes only.
"""

import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
QUICK_STARTS = ("README.md", "docs/docker-first-backup.md", "docs/docker.md", "docs/install.md",
                "docs/migration-from-icloudpd.md")
IMAGE = re.compile(r"ghcr\.io/rhoopr/kei:([A-Za-z0-9._-]+)")


def quick_start_tags():
    return {doc: set(IMAGE.findall((ROOT / doc).read_text(encoding="utf-8"))) for doc in QUICK_STARTS}


def check(tags, version):
    """Problems with the quick starts' image tags for the crate `version`."""
    problems = [f"{doc} names no kei image" for doc, found in tags.items() if not found]
    every = set().union(*tags.values())
    if len(every) > 1:
        problems.append(f"the quick starts name different image tags: {sorted(every)}")
    release, _, prerelease = version.partition("-")
    current = tuple(int(part) for part in release.split(".")[:2])
    for tag in sorted(every):
        if not re.fullmatch(r"\d+\.\d+", tag):
            problems.append(f"{tag!r} is not an X.Y tag such as 0.30")
            continue
        named = tuple(int(part) for part in tag.split("."))
        if named > current:
            problems.append(f"{tag} is ahead of version {version}")
        elif named < current and not prerelease:
            # The release PR sets the plain version; `X.Y` moves with it.
            problems.append(f"{tag} is behind release {version}: name {current[0]}.{current[1]}")
    return problems


class QuickStartTagTests(unittest.TestCase):
    def test_quick_starts_name_the_minor_version_tag(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
        self.assertEqual(check(quick_start_tags(), version), [])

    def test_wrong_tags_are_reported(self):
        def tags(*names):
            return {"README.md": set(names)}

        self.assertEqual(check(tags("0.30"), "0.30.1-dev"), [])
        self.assertEqual(check(tags("0.30"), "0.31.0-dev"), [])
        self.assertEqual(check(tags("0.30"), "0.31.0-rc.1"), [])
        self.assertEqual(check(tags("0.31"), "0.31.0"), [])
        for found, version in [
            (tags("latest"), "0.30.1-dev"),
            (tags("0.30.0"), "0.30.1-dev"),
            (tags("0.30", "0.29"), "0.30.1-dev"),
            (tags("0.31"), "0.30.1-dev"),
            (tags("0.30"), "0.31.0"),
            (tags(), "0.30.1-dev"),
        ]:
            self.assertNotEqual(check(found, version), [], (found, version))


if __name__ == "__main__":
    unittest.main()
