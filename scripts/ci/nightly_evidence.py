"""Read nightly qualification results from GitHub Actions.

  optimized  skip nightly's optimized library tests when an earlier nightly
             passed them on the same commit
  fuzz       fail unless a nightly on main passed its fuzz job in the last
             7 days; release qualification replays the corpus instead
"""

import os
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path

from nightly import api

OPTIMIZED_JOB = "Optimized library tests"
OPTIMIZED_STEP = "Run optimized library tests"
FUZZ_JOB = "Seeded fuzzing"
FUZZ_STEP = "Fuzz every registered target"
FUZZ_MAX_AGE = timedelta(days=7)


def passed(item):
    return item["status"] == "completed" and item["conclusion"] == "success"


def runs(repo, sha, workflow, query):
    return api(f"repos/{repo}/actions/workflows/{workflow}/runs?branch=main&head_sha={sha}&{query}")["workflow_runs"]


def matches(run, repo, sha, workflow, events):
    return (run["repository"]["full_name"] == repo and run["path"] == f".github/workflows/{workflow}"
            and run["head_branch"] == "main" and run["head_sha"] == sha and run["event"] in events)


def successful_job(repo, run, name):
    # The workflow fits on one page. Never treat an incomplete listing as proof.
    page = api(f"repos/{repo}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100")
    if len(page["jobs"]) != page["total_count"]:
        return None
    jobs = [job for job in page["jobs"] if job["name"] == name and job["run_id"] == run["id"]
            and job["run_attempt"] == run["run_attempt"] and job["head_sha"] == run["head_sha"]]
    return jobs[0] if len(jobs) == 1 and passed(jobs[0]) else None


def optimized_proof(repo, sha, current):
    # Look back at most one week of daily runs. Re-test if the proof ages out.
    for run in runs(repo, sha, "nightly.yml", "status=success&per_page=7"):
        if (str(run["id"]) == current or not matches(run, repo, sha, "nightly.yml", {"schedule", "workflow_dispatch"})
                or not passed(run)):
            continue
        job = successful_job(repo, run, OPTIMIZED_JOB)
        if job and any(step["name"] == OPTIMIZED_STEP and passed(step) for step in job["steps"]):
            return run["html_url"]
    return None


def plan_optimized(repo, sha, current, output):
    try:
        proof = optimized_proof(repo, sha, current)
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"Could not verify prior optimized tests; running them: {error}", file=sys.stderr)
        proof = None
    if proof:
        print(f"Reusing optimized tests from {proof}")
    with output.open("a", encoding="utf-8") as stream:
        stream.write(f"run={'false' if proof else 'true'}\n")


def recent_fuzz(repo, now):
    """The URL of a nightly on main whose fuzz step passed in the last 7 days."""
    listing = api(f"repos/{repo}/actions/workflows/nightly.yml/runs?branch=main&per_page=50")["workflow_runs"]
    for run in listing:
        created = datetime.fromisoformat(run["created_at"].replace("Z", "+00:00"))
        if (not timedelta() <= now - created <= FUZZ_MAX_AGE
                or not matches(run, repo, run["head_sha"], "nightly.yml", {"schedule", "workflow_dispatch"})):
            continue
        job = successful_job(repo, run, FUZZ_JOB)
        if job and any(step["name"] == FUZZ_STEP and passed(step) for step in job["steps"]):
            return run["html_url"]
    return None


def require_recent_fuzz(repo, now):
    try:
        proof = recent_fuzz(repo, now)
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        raise ValueError(f"Could not read nightly fuzz results: {error}") from error
    if not proof:
        raise ValueError("No nightly fuzz run on main passed in the last 7 days. Run Nightly qualification "
                         "on main, wait for its Seeded fuzzing job to pass, then rerun this job.")
    print(f"Nightly fuzzing passed: {proof}")


if __name__ == "__main__":
    repo = os.environ["GITHUB_REPOSITORY"]
    if sys.argv[1:] == ["fuzz"]:
        # Release qualification runs on tags and branches; the nightlies it reads run on main.
        try:
            require_recent_fuzz(repo, datetime.now(timezone.utc))
        except ValueError as error:
            sys.exit(str(error))
        sys.exit(0)
    if sys.argv[1:] != ["optimized"]:
        sys.exit("Expected optimized or fuzz")
    if os.environ["GITHUB_REF"] != "refs/heads/main":
        sys.exit("Nightly evidence is main-only")
    plan_optimized(repo, os.environ["GITHUB_SHA"], os.environ["GITHUB_RUN_ID"], Path(os.environ["GITHUB_OUTPUT"]))
