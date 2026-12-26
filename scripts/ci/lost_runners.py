#!/usr/bin/env python3
"""Re-run jobs that GitHub cancelled because it never gave them a machine.

When hosted runners are short, GitHub cancels a job that has waited 15 minutes
for one. The job ran nothing, but the run's required check fails. This re-runs
such jobs, up to MAX_ATTEMPTS attempts of the run, and leaves every other
failure alone: a run where a job really failed, or was cancelled for another
reason, is not re-run.

Reads RUN_ID and RUN_ATTEMPT; lost-runner-retry.yml calls it after a run ends.
It waits for each re-run itself: GitHub may not start another workflow for a
run that a workflow's own token re-ran.
"""

import json
import os
import subprocess
import sys
import time
from urllib.parse import quote

from nightly import api

MAX_ATTEMPTS = 5
POLL_SECONDS = 60
READ_TRIES = 5
# The start of the annotation GitHub leaves on a job no runner took.
LOST = "The job was not acquired by Runner of type hosted"
# Jobs that only collect the results of others, so they fail when a job is
# lost. A job in a called workflow is listed as "<caller> / <name>".
GATES = ("CI", "Shared checks result", "Heavy qualification result")


def run_jobs(repo: str, run_id: str, attempt: str) -> list[dict]:
    path = f"repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100"
    pages = json.loads(subprocess.check_output(["gh", "api", "--paginate", "--slurp", path]))
    return [job for page in pages for job in page["jobs"]]


def is_lost(repo: str, job: dict) -> bool:
    """Whether GitHub cancelled the job without ever giving it a machine."""
    if job.get("conclusion") != "cancelled" or job.get("runner_id") or job.get("steps"):
        return False
    # A job a newer push cancelled while it waited looks the same but for this.
    notes = api(f"repos/{repo}/check-runs/{job['id']}/annotations")
    return any((note.get("message") or "").startswith(LOST) for note in notes)


def lost_jobs(repo: str, jobs: list[dict]) -> list[str]:
    """Name the run's lost jobs, or none when any job failed another way."""
    unfinished = [
        job for job in jobs
        if job.get("conclusion") not in ("success", "skipped", "neutral")
        and job["name"].rsplit(" / ", 1)[-1] not in GATES
    ]
    if all(is_lost(repo, job) for job in unfinished):
        return [job["name"] for job in unfinished]
    return []


def is_current(repo: str, run: dict) -> bool:
    """Whether a PR run still tests the head of an open PR. Re-running an older
    one would cancel the newer run, which shares its concurrency group."""
    if run["event"] != "pull_request":
        return True
    fork = run.get("head_repository")
    if not fork:
        return False
    head = quote(f"{fork['owner']['login']}:{run['head_branch']}", safe=":")
    pulls = api(f"repos/{repo}/pulls?state=open&head={head}")
    return any(pull["head"]["sha"] == run["head_sha"] for pull in pulls)


def finished_attempt(repo: str, run_id: str, attempt: int) -> dict | None:
    """Wait for this attempt of the run to end. None when a later one exists."""
    failures = 0
    while True:
        try:
            run = api(f"repos/{repo}/actions/runs/{run_id}")
            failures = 0
        except subprocess.CalledProcessError:
            # One failed read must not end an hour of waiting.
            failures += 1
            if failures == READ_TRIES:
                raise
            run = None
        if run and run["run_attempt"] > attempt:
            return None
        # A re-run may take a moment to show, so an older attempt means wait.
        if run and run["run_attempt"] == attempt and run["status"] == "completed":
            return run
        time.sleep(POLL_SECONDS)


def retry(repo: str, run_id: str, attempt: int) -> str:
    """Re-run the attempt's lost jobs while it has nothing else wrong, and wait
    for each re-run to end. Returns why it stopped."""
    while True:
        run = finished_attempt(repo, run_id, attempt)
        if run is None:
            return "Someone else re-ran the run; leaving it alone."
        if run["conclusion"] == "success":
            return f"Attempt {attempt} passed."
        names = lost_jobs(repo, run_jobs(repo, run_id, str(attempt)))
        if not names:
            return "No job was lost to a missing machine, or another job failed too; nothing to re-run."
        if attempt >= MAX_ATTEMPTS:
            return f"No machine after {attempt} attempts; re-run the jobs by hand: {', '.join(names)}."
        if not is_current(repo, run):
            return "The pull request has moved on or is closed; nothing to re-run."
        api(f"repos/{repo}/actions/runs/{run_id}/rerun-failed-jobs", method="POST")
        print(f"Attempt {attempt} never got a machine for {', '.join(names)}; re-running.", flush=True)
        attempt += 1


if __name__ == "__main__":
    try:
        print(retry(os.environ["GITHUB_REPOSITORY"], os.environ["RUN_ID"], int(os.environ["RUN_ATTEMPT"])))
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Could not check the run for jobs that never got a machine: {error!r}")
