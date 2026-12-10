"""A change to the public surface file needs a changelog entry."""

import importlib.util
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("surface_changelog", ROOT / "scripts/ci/surface_changelog.py")
surface = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(surface)


class SurfaceChangelogTests(unittest.TestCase):
    def test_a_surface_change_needs_a_changelog_entry(self):
        self.assertIn("CHANGELOG.md", surface.problem({surface.SURFACE, "src/cli.rs"}))
        self.assertIsNone(surface.problem({surface.SURFACE, "src/cli.rs", "CHANGELOG.md"}))

    def test_other_changes_need_none(self):
        self.assertIsNone(surface.problem({"src/cli.rs", "README.md"}))
        self.assertIsNone(surface.problem(set()))

    def test_the_rust_test_compares_the_same_file(self):
        test = (ROOT / "src/public_surface.rs").read_text()
        self.assertIn(f'include_str!("../{surface.SURFACE}")', test)
        self.assertIn("fn the_public_surface_changes_only_on_purpose()", test)
        self.assertTrue((ROOT / surface.SURFACE).read_text().startswith("# What people script against."))

    def test_the_pr_baseline_runs_the_check_against_the_event_base(self):
        workflow = (ROOT / ".github/workflows/pr.yml").read_text()
        job = re.search(r"(?ms)^  quality:\n(.*?)(?=^  \w)", workflow).group(1)
        step = re.search(r"(?ms)^      - name: [^\n]*\n((?:        [^\n]*\n)*?)        run: "
                         r"python3 scripts/ci/surface_changelog\.py\n", job)
        self.assertIsNotNone(step, "the Quality job does not run surface_changelog.py")
        self.assertIn("BASE_SHA: ${{ github.event.pull_request.base.sha }}", step.group(1))
        # `base...HEAD` needs the merge base, so the job fetches full history.
        self.assertIn("fetch-depth: 0", job)


if __name__ == "__main__":
    unittest.main()
