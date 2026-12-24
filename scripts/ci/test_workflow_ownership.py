"""Each workflow must own a distinct trigger and route to the right caller."""

import re
import unittest
from html import unescape
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"


def workflow(name: str) -> str:
    return (WORKFLOWS / name).read_text()


def triggers(name: str) -> str:
    return workflow(name).split("\njobs:\n", maxsplit=1)[0]


class WorkflowOwnershipTests(unittest.TestCase):
    def test_heavy_qualification_is_called_or_manually_dispatched(self):
        text = triggers("qualification.yml")
        self.assertIn("workflow_call:", text)
        self.assertIn("workflow_dispatch:", text)
        self.assertNotRegex(text, r"(?m)^\s*schedule\s*:")

    def test_nightly_keeps_its_schedule_and_manual_dispatch(self):
        text = triggers("nightly.yml")
        self.assertRegex(text, r"(?m)^\s*schedule\s*:")
        self.assertRegex(text, r"(?m)^\s*-\s*cron:\s*\S")
        self.assertIn("workflow_dispatch:", text)

    def test_readme_badges_match_trigger_ownership(self):
        text = (ROOT / "README.md").read_text()
        badges = re.findall(r'<a href="([^"]*/actions/workflows/[^"]*)"><img src="([^"]*)"', text)
        self.assertGreaterEqual(len(badges), 2)
        for link, image in badges:
            with self.subTest(link=link):
                page, status = urlsplit(link), urlsplit(unescape(image))
                name = page.path.rsplit("/", 1)[1]
                runs = dict(part.split(":") for part in parse_qs(page.query)["query"][0].split())
                shown = {key: values[0] for key, values in parse_qs(status.query).items()}
                self.assertEqual(status.path.rsplit("/", 1)[1], name)
                self.assertEqual((shown["branch"], shown["event"]), (runs["branch"], runs["event"]))
                self.assertEqual(runs["branch"], "main")
                trigger = re.search(rf"(?m)^  {runs['event']}:\n((?:    .*\n)*)", triggers(name))
                self.assertIsNotNone(trigger, f"{name} has no {runs['event']} trigger")
                if runs["event"] == "push":
                    self.assertIn("branches: [main]", trigger[1])


if __name__ == "__main__":
    unittest.main()
