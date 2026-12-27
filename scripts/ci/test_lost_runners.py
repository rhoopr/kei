"""Re-running jobs GitHub never gave a machine, without remote writes."""

import contextlib
import io
import re
import subprocess
import unittest
from pathlib import Path
from unittest.mock import patch

import lost_runners

REPO = "example/repo"
WORKFLOWS = Path(__file__).resolve().parents[2] / ".github/workflows"
LOST = "The job was not acquired by Runner of type hosted even after multiple attempts"
CAPACITY = "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer queue times."
SUPERSEDED = "Canceling since a higher priority waiting request for pr-baseline-1 exists"
MACOS = "macOS (not required) / Test (macos-latest)"


def job(name: str, conclusion: str = "success", *, runner: int = 7, notes: tuple[str, ...] = ()) -> dict:
    """One job as GitHub lists it, with the annotations on its check run."""
    steps = [{"name": "Set up job", "conclusion": "success"}] if runner else []
    return {"name": name, "conclusion": conclusion, "runner_id": runner, "steps": steps, "notes": notes}


def waiting(name: str = MACOS, *notes: str) -> dict:
    """A job cancelled before any machine took it."""
    return job(name, "cancelled", runner=0, notes=notes or (LOST, CAPACITY))


GATE = job("CI", "failure")
LINUX = job("Tests / Test (ubuntu-latest)")


class GitHub:
    """A run whose attempts end with the given jobs, and the re-runs asked for."""

    def __init__(self, *attempts: list[dict], first: int = 1, event: str = "pull_request",
                 heads: tuple[str, ...] = ("abc",), fork: bool = True):
        ids = iter(range(100))
        self.attempts = {
            first + offset: [{**entry, "id": next(ids)} for entry in jobs] for offset, jobs in enumerate(attempts)
        }
        self.first = self.attempt = first
        self.event, self.heads, self.fork = event, heads, fork
        self.reruns, self.pull_queries = [], []
        # Reads of the run still to answer "in progress", and to fail.
        self.unfinished = self.broken = 0

    def run(self) -> dict:
        ended = self.unfinished == 0
        self.unfinished -= not ended
        passed = all(entry["conclusion"] in ("success", "skipped") for entry in self.attempts[self.attempt])
        return {
            "status": "completed" if ended else "in_progress", "run_attempt": self.attempt,
            "conclusion": ("success" if passed else "failure") if ended else None,
            "event": self.event, "head_sha": "abc", "head_branch": "fix/a&b",
            "head_repository": {"owner": {"login": "someone"}} if self.fork else None,
        }

    def api(self, path: str, *, method: str | None = None):
        if method == "POST":
            self.reruns.append(path)
            self.attempt += 1
            self.unfinished = 2
            return {}
        if "/annotations" in path:
            number = int(re.search(r"check-runs/(\d+)/", path).group(1))
            return [{"message": note} for jobs in self.attempts.values() for entry in jobs
                    if entry["id"] == number for note in entry["notes"]]
        if "/pulls?" in path:
            self.pull_queries.append(path)
            return [{"head": {"sha": sha}} for sha in self.heads]
        if self.broken:
            self.broken -= 1
            raise subprocess.CalledProcessError(1, "gh")
        return self.run()

    def retry(self) -> int:
        """Run the script on the first attempt and count the re-runs."""
        with patch.object(lost_runners, "api", self.api), \
                patch.object(lost_runners, "run_jobs", lambda _repo, _run, attempt: self.attempts[int(attempt)]), \
                patch.object(lost_runners.time, "sleep"), contextlib.redirect_stdout(io.StringIO()):
            self.outcome = lost_runners.retry(REPO, "42", self.first)
        assert set(self.reruns) <= {f"repos/{REPO}/actions/runs/42/rerun-failed-jobs"}
        return len(self.reruns)


LOST_RUN = [LINUX, waiting(), GATE]
PASSED = [LINUX, job(MACOS), job("CI")]


class LostRunnerTests(unittest.TestCase):
    def test_a_job_that_never_got_a_machine_is_rerun_until_it_runs(self):
        self.assertEqual(GitHub(LOST_RUN, PASSED).retry(), 1)
        self.assertEqual(GitHub(LOST_RUN, LOST_RUN, LOST_RUN, PASSED).retry(), 3)

    def test_a_lost_macos_job_is_rerun_when_the_required_check_passed(self):
        self.assertEqual(GitHub([LINUX, waiting(), job("CI")], PASSED).retry(), 1)

    def test_a_rerun_that_really_fails_is_not_rerun(self):
        self.assertEqual(GitHub(LOST_RUN, [LINUX, job(MACOS, "failure"), GATE]).retry(), 1)

    def test_jobs_of_called_workflows_and_their_gates_are_recognized(self):
        lost = [
            waiting("qualification / quality / test / Test (macos-latest)"),
            waiting("qualification / artifacts / Archive (aarch64-apple-darwin)"),
            job("qualification / quality / Shared checks result", "failure"),
            job("qualification / Heavy qualification result", "failure"),
            job("release", "skipped", runner=0),
        ]
        github = GitHub(lost, PASSED, event="push")
        self.assertEqual(github.retry(), 1)
        self.assertEqual(github.pull_queries, [])

    def test_a_real_failure_is_not_rerun(self):
        failed = job("Tests / Test (ubuntu-latest)", "failure")
        for jobs in ([failed, GATE], [failed, waiting(), GATE], [job("Clippy", "timed_out"), waiting(), GATE]):
            with self.subTest(jobs=[entry["name"] for entry in jobs]):
                self.assertEqual(GitHub(jobs).retry(), 0)

    def test_a_job_cancelled_for_another_reason_is_not_rerun(self):
        for jobs in ([waiting(MACOS, SUPERSEDED, CAPACITY), GATE],
                     [job(MACOS, "cancelled", notes=(LOST,)), GATE],
                     [waiting(), waiting("Clippy", SUPERSEDED), GATE]):
            with self.subTest(notes=[entry["notes"] for entry in jobs]):
                self.assertEqual(GitHub(jobs).retry(), 0)

    def test_a_failed_gate_alone_is_not_rerun(self):
        self.assertEqual(GitHub([LINUX, GATE]).retry(), 0)

    def test_an_outdated_pull_request_run_is_not_rerun(self):
        self.assertEqual(GitHub(LOST_RUN, heads=("newer",)).retry(), 0)
        self.assertEqual(GitHub(LOST_RUN, heads=()).retry(), 0)
        self.assertEqual(GitHub(LOST_RUN, fork=False).retry(), 0)

    def test_the_branch_name_is_escaped(self):
        github = GitHub(LOST_RUN, PASSED)
        github.retry()
        self.assertEqual(github.pull_queries, [f"repos/{REPO}/pulls?state=open&head=someone:fix%2Fa%26b"])

    def test_reruns_stop_at_the_last_attempt(self):
        github = GitHub(*[LOST_RUN] * lost_runners.MAX_ATTEMPTS)
        self.assertEqual(github.retry(), lost_runners.MAX_ATTEMPTS - 1)
        self.assertIn(MACOS, github.outcome)

    def test_a_run_someone_already_reran_is_left_alone(self):
        github = GitHub(LOST_RUN, LOST_RUN)
        github.attempt = 2
        self.assertEqual(github.retry(), 0)

    def test_a_failed_read_does_not_end_the_wait(self):
        github = GitHub(LOST_RUN, PASSED)
        github.broken = lost_runners.READ_TRIES - 1
        self.assertEqual(github.retry(), 1)
        github.broken = lost_runners.READ_TRIES
        with self.assertRaises(subprocess.CalledProcessError):
            github.retry()

    def test_the_workflow_follows_the_runs_that_use_hosted_macos(self):
        text = (WORKFLOWS / "lost-runner-retry.yml").read_text()
        named = re.search(r"(?m)^    workflows: \[(.*)\]$", text).group(1).split(", ")
        names = {
            path.name: re.search(r"(?m)^name: (.*)$", path.read_text()).group(1)
            for path in WORKFLOWS.glob("*.yml")
        }
        self.assertEqual(named, [names[file] for file in ("pr.yml", "ci.yml", "qualification.yml", "release.yml")])
        self.assertIn(f"github.event.workflow_run.run_attempt < {lost_runners.MAX_ATTEMPTS}\n", text)
        self.assertIn("run: python3 scripts/ci/lost_runners.py", text)
        # It holds a write token, so it must never check out the run's code.
        self.assertNotRegex(text, r"(?m)^\s*(?:ref|repository):")

    def test_the_gates_are_the_result_jobs(self):
        for file, gate in zip(("pr.yml", "checks.yml", "qualification.yml"), lost_runners.GATES, strict=True):
            with self.subTest(file=file):
                self.assertRegex((WORKFLOWS / file).read_text(), rf"(?m)^    name: {re.escape(gate)}\n    if: always\(\)$")


if __name__ == "__main__":
    unittest.main()
