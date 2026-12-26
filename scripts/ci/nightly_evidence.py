"""Check nightly fuzzing before a release.

`nightly_evidence.py fuzz` fails unless a nightly on main passed its fuzz job in
the last 7 days. Release qualification replays the corpus instead of fuzzing.
"""

import os
import subprocess
import sys
from datetime import UTC, datetime, timedelta

from nightly import api

FUZZ_JOB = "Seeded fuzzing"
FUZZ_STEP = "Fuzz every registered target"
FUZZ_MAX_AGE = timedelta(days=7)


def passed(item):
    return item["status"] == "completed" and item["conclusion"] == "success"


def main_nightly(run, repo):
    return (run["repository"]["full_name"] == repo and run["path"] == ".github/workflows/nightly.yml"
            and run["head_branch"] == "main" and run["event"] in {"schedule", "workflow_dispatch"})


def successful_job(repo, run, name):
    # The workflow fits on one page. Never treat an incomplete listing as proof.
    page = api(f"repos/{repo}/actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100")
    if len(page["jobs"]) != page["total_count"]:
        return None
    jobs = [job for job in page["jobs"] if job["name"] == name and job["run_id"] == run["id"]
            and job["run_attempt"] == run["run_attempt"] and job["head_sha"] == run["head_sha"]]
    return jobs[0] if len(jobs) == 1 and passed(jobs[0]) else None


def recent_fuzz(repo, now):
    """The URL of a nightly on main whose fuzz step passed in the last 7 days."""
    listing = api(f"repos/{repo}/actions/workflows/nightly.yml/runs?branch=main&per_page=50")["workflow_runs"]
    for run in listing:
        created = datetime.fromisoformat(run["created_at"])
        if not timedelta() <= now - created <= FUZZ_MAX_AGE or not main_nightly(run, repo):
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
    if sys.argv[1:] != ["fuzz"]:
        sys.exit("Expected fuzz")
    # Release qualification runs on tags and branches; the nightlies it reads run on main.
    try:
        require_recent_fuzz(os.environ["GITHUB_REPOSITORY"], datetime.now(UTC))
    except ValueError as error:
        sys.exit(str(error))
