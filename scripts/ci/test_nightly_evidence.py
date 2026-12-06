"""An exact successful attempt can replace work; an absent or skipped test cannot."""

import subprocess
import tempfile
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest.mock import patch

import nightly_evidence as evidence

REPO = "example/kei"
SHA = "a" * 40
SUCCESS = {"status": "completed", "conclusion": "success"}
NOW = datetime(2026, 12, 6, 12, 0, tzinfo=timezone.utc)


def record(workflow, event):
    return {**SUCCESS, "id": 10, "run_attempt": 2, "repository": {"full_name": REPO},
            "path": f".github/workflows/{workflow}", "head_branch": "main", "head_sha": SHA,
            "event": event, "html_url": "https://example.com/run/10"}


class EvidenceTests(unittest.TestCase):
    def exercise(self, *, change=None, job_change=None, step_conclusion="success",
                 missing=False, api_failure=False, current="11", total=1):
        run = record("nightly.yml", "schedule") | (change or {})
        job = {**SUCCESS, "name": evidence.OPTIMIZED_JOB, "run_id": 10,
               "run_attempt": 2, "head_sha": SHA, "steps": [
                   {**SUCCESS, "name": evidence.OPTIMIZED_STEP, "conclusion": step_conclusion},
               ]} | (job_change or {})

        def read(path):
            if api_failure:
                raise subprocess.CalledProcessError(1, "gh")
            if path == f"repos/{REPO}/actions/workflows/nightly.yml/runs?branch=main&head_sha={SHA}&status=success&per_page=7":
                return {"workflow_runs": [] if missing else [run]}
            self.assertEqual(path, f"repos/{REPO}/actions/runs/10/attempts/2/jobs?per_page=100")
            return {"jobs": [job], "total_count": total}

        with patch.object(evidence, "api", side_effect=read), tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            evidence.plan_optimized(REPO, SHA, current, output)
            return output.read_text().strip()

    def test_only_real_optimized_evidence_can_skip_execution(self):
        self.assertEqual(self.exercise(), "run=false")
        self.assertEqual(self.exercise(change={"event": "workflow_dispatch"}), "run=false")
        for case in [{"missing": True}, {"api_failure": True}, {"current": "10"}, {"total": 101},
                     {"change": {"path": ".github/workflows/pr.yml"}}, {"change": {"head_sha": "b" * 40}},
                     {"change": {"repository": {"full_name": "other/repo"}}}, {"change": {"event": "pull_request"}},
                     {"change": {"conclusion": "failure"}}, {"job_change": {"run_id": 11}},
                     {"job_change": {"run_attempt": 1}}, {"job_change": {"conclusion": "skipped"}},
                     {"job_change": {"steps": []}}, {"step_conclusion": "skipped"}, {"step_conclusion": "failure"}]:
            with self.subTest(case=case):
                self.assertEqual(self.exercise(**case), "run=true")

    def fuzz(self, *runs, jobs=None, total=None):
        """recent_fuzz over the given runs; each run's fuzz job passed unless `jobs` says otherwise."""
        def read(path):
            if path == f"repos/{REPO}/actions/workflows/nightly.yml/runs?branch=main&per_page=50":
                return {"workflow_runs": list(runs)}
            run_id = int(path.split("/runs/")[1].split("/")[0])
            job = {**SUCCESS, "name": evidence.FUZZ_JOB, "run_id": run_id, "run_attempt": 2, "head_sha": SHA,
                   "steps": [{**SUCCESS, "name": evidence.FUZZ_STEP}]} | (jobs or {}).get(run_id, {})
            self.assertEqual(path, f"repos/{REPO}/actions/runs/{run_id}/attempts/2/jobs?per_page=100")
            return {"jobs": [job], "total_count": total or 1}

        with patch.object(evidence, "api", side_effect=read):
            return evidence.recent_fuzz(REPO, NOW)

    def test_release_fuzzing_needs_a_passed_nightly_fuzz_job_from_the_last_week(self):
        def run(run_id, age, **change):
            created = (NOW - age).isoformat().replace("+00:00", "Z")
            return record("nightly.yml", "schedule") | {"id": run_id, "created_at": created,
                                                        "html_url": f"https://example.com/run/{run_id}"} | change
        # A nightly whose other jobs failed still proves fuzzing.
        self.assertEqual(self.fuzz(run(10, timedelta(days=6), conclusion="failure")), "https://example.com/run/10")
        self.assertEqual(self.fuzz(run(10, timedelta(days=1), event="workflow_dispatch")), "https://example.com/run/10")
        # The newest qualifying run wins; an older one counts when the newer fails.
        self.assertEqual(self.fuzz(run(11, timedelta(days=1)), run(10, timedelta(days=2)),
                                   jobs={11: {"conclusion": "failure"}}), "https://example.com/run/10")
        for case in [run(10, timedelta(days=7, seconds=1)), run(10, -timedelta(minutes=1)),
                     run(10, timedelta(days=1), event="push"), run(10, timedelta(days=1), head_branch="feature"),
                     run(10, timedelta(days=1), path=".github/workflows/ci.yml"),
                     run(10, timedelta(days=1), repository={"full_name": "other/repo"})]:
            with self.subTest(case=case):
                self.assertIsNone(self.fuzz(case))
        for jobs in [{"conclusion": "failure"}, {"conclusion": "skipped"}, {"name": "Storage matrix"},
                     {"steps": []}, {"steps": [{**SUCCESS, "name": evidence.FUZZ_STEP, "conclusion": "skipped"}]},
                     {"run_attempt": 1}]:
            with self.subTest(jobs=jobs):
                self.assertIsNone(self.fuzz(run(10, timedelta(days=1)), jobs={10: jobs}))
        self.assertIsNone(self.fuzz(run(10, timedelta(days=1)), total=2))
        self.assertIsNone(self.fuzz())

    def test_release_fuzzing_fails_without_proof_or_when_github_cannot_be_read(self):
        with patch.object(evidence, "recent_fuzz", return_value=None), \
                self.assertRaisesRegex(ValueError, "No nightly fuzz run on main passed in the last 7 days"):
            evidence.require_recent_fuzz(REPO, NOW)
        with patch.object(evidence, "recent_fuzz", side_effect=subprocess.CalledProcessError(1, "gh")), \
                self.assertRaisesRegex(ValueError, "Could not read nightly fuzz results"):
            evidence.require_recent_fuzz(REPO, NOW)

    def test_workflow_executes_the_evidence_bound_step_without_proof(self):
        workflow = (Path(__file__).resolve().parents[2] / ".github/workflows/nightly.yml").read_text()
        self.assertIn(f"    name: {evidence.OPTIMIZED_JOB}\n", workflow)
        self.assertIn(f"      - name: {evidence.OPTIMIZED_STEP}\n"
                      "        if: steps.evidence.outputs.run != 'false'\n"
                      "        run: cargo test --locked --release --all-features --lib", workflow)
        self.assertIn(f"    name: {evidence.FUZZ_JOB}\n", workflow)
        self.assertIn(f"      - name: {evidence.FUZZ_STEP}\n        run: bash scripts/ci/seeded-fuzz.sh\n", workflow)
