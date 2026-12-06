"""Exercise the shared main and qualification gate with actual job results."""

import json
import os
import subprocess
import unittest
from pathlib import Path


def run_gate(results, heavy):
    return subprocess.run(
        ["python3", str(Path(__file__).with_name("policy.py"))],
        env={**os.environ, "HEAVY": str(heavy).lower(), "NEEDS": json.dumps(results)},
        capture_output=True, check=False,
    ).returncode


class PolicyTests(unittest.TestCase):
    def test_shared_gate_requires_all_work_selected_for_the_event(self):
        jobs = ["static", "clippy", "test_no_default", "test", "docs", "catalogs", "security", "copies-stress"]
        for heavy in (False, True):
            required = jobs + (["unused-deps"] if heavy else ["machete"])
            needs = {name: {"result": "success" if name in required else "skipped"}
                     for name in jobs + ["machete", "unused-deps"]}

            with self.subTest(heavy=heavy):
                self.assertEqual(run_gate(needs, heavy), 0)
                for job in required:
                    self.assertNotEqual(run_gate({**needs, job: {"result": "skipped"}}, heavy), 0, job)

    def test_shared_gate_needs_every_job_policy_requires(self):
        workflow = (Path(__file__).resolve().parents[2] / ".github/workflows/checks.yml").read_text()
        needs = workflow.split("  ci:\n", 1)[1].split("    runs-on:", 1)[0]
        for job in ["static", "clippy", "test_no_default", "test", "docs", "catalogs", "security",
                    "copies-stress", "machete", "unused-deps"]:
            with self.subTest(job=job):
                self.assertIn(f"      - {job}\n", needs)
                self.assertRegex(workflow, rf"(?m)^  {job}:$")
