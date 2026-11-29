"""The Task Scheduler guide and the Windows check that registers it.

check-task-scheduler.ps1 runs the guide's block on Windows only. These tests
fail on Linux as soon as the guide drops the marker, or changes a line the
check replaces, so a docs-only change cannot leave the check behind.
"""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GUIDE = ROOT / "docs" / "background-sync.md"
SCRIPT = ROOT / "scripts" / "ci" / "check-task-scheduler.ps1"
WORKFLOW = ROOT / ".github" / "workflows" / "platform-tests.yml"
MARKER = "<!-- ci: scripts/ci/check-task-scheduler.ps1 registers this block -->"


def guide_block() -> str:
    lines = GUIDE.read_text(encoding="utf-8").splitlines()
    at = lines.index(MARKER)
    end = lines.index("```", at + 2)
    return "\n".join(lines[at + 2 : end])


def replaced_lines() -> list[str]:
    text = SCRIPT.read_text(encoding="utf-8")
    table = re.search(r"\$Replacements = \[ordered\]@\{\n(.*?)\n\}", text, re.DOTALL)
    assert table, "check-task-scheduler.ps1 has no $Replacements table"
    return re.findall(r"^\s*'([^']+)' = ", table.group(1), re.MULTILINE)


class TaskSchedulerGuideTests(unittest.TestCase):
    def test_the_marker_opens_the_one_registration_block(self):
        text = GUIDE.read_text(encoding="utf-8")
        self.assertEqual(text.count(MARKER), 1)
        lines = text.splitlines()
        self.assertEqual(lines[lines.index(MARKER) + 1], "```powershell")
        self.assertIn(f"$Marker = '{MARKER}'", SCRIPT.read_text(encoding="utf-8"))
        block = guide_block()
        self.assertEqual(block.count("Register-ScheduledTask"), 1)
        for needle in ["-AtLogOn", "-RepetitionInterval (New-TimeSpan -Minutes 5)", "-MultipleInstances IgnoreNew",
                       "-ExecutionTimeLimit ([TimeSpan]::Zero)", '"service run --config `"$config`""']:
            self.assertIn(needle, block)

    def test_every_line_the_check_replaces_is_in_the_block_once(self):
        lines = replaced_lines()
        self.assertEqual(len(lines), 5, lines)
        block = guide_block()
        for line in lines:
            with self.subTest(line=line):
                # The check replaces in order, so an earlier line can hold a later one.
                self.assertEqual(block.count(line), 1, block)
                block = block.replace(line, "")
        self.assertNotIn("Start-ScheduledTask", block, "the check must never start the task")
        self.assertNotIn('"kei"', block, "the check must not register the real task name")

    def test_the_windows_job_runs_the_check_in_both_powershells(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        for run in ["run: powershell -NoProfile -ExecutionPolicy Bypass -File scripts/ci/check-task-scheduler.ps1",
                    "run: pwsh -NoProfile -File scripts/ci/check-task-scheduler.ps1"]:
            step = workflow[: workflow.index(run)].rsplit("- name:", 1)[1]
            self.assertIn("if: runner.os == 'Windows'", step)
        self.assertLess(workflow.index("check-task-scheduler.ps1"), workflow.index("run: cargo test --locked"))

    def test_the_check_removes_its_task_and_never_starts_it(self):
        script = SCRIPT.read_text(encoding="utf-8")
        finally_block = script[script.index("} finally {") :]
        self.assertIn("Unregister-ScheduledTask -TaskName $CheckTask -Confirm:$false", finally_block)
        self.assertIn("is still registered", finally_block)
        self.assertNotRegex(script, r"(?m)^\s*Start-ScheduledTask")
        self.assertTrue(script.isascii(), "Windows PowerShell 5.1 reads a script without a BOM as ANSI")


if __name__ == "__main__":
    unittest.main()
