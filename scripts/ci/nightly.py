#!/usr/bin/env python3
"""Report nightly failures once and close the incident after recovery."""

import json
import os
import re
import subprocess
import sys
from dataclasses import dataclass

MARKER = "<!-- kei-nightly-qualification -->"
RECORDS_HEADER = "Recorded findings:"
FOOTER = "Release qualification remains independent and must pass on the release commit."
INCIDENT_LABELS = ("@infra", "@test", "nightly fail")
INCIDENT_TYPE = "Bug"
INCIDENT_AUTHOR = "github-actions[bot]"
# The jobs nightly's result gate needs, by job id, with the names Actions shows.
JOBS = {
    "fuzz": "Seeded fuzzing",
    "audit": "Dependency policy",
    "udeps": "Unused dependencies",
    "optimized": "Optimized library tests",
    "packaging": "Source package",
    "upgrade": "Released upgrade",
    "storage": "Storage matrix",
}
RUN_RECORD = re.compile(r"^-\s*run (\d+) attempt (\d+)\b", re.MULTILINE)
RUN_URL = re.compile(r"/actions/runs/(\d+)(?:/attempts/(\d+))?")


@dataclass(frozen=True)
class Finding:
    """One nightly outcome and the failure identity that incidents record."""

    message: str
    url: str
    identity: str | None
    detail: str = ""

    @property
    def healthy(self) -> bool:
        return self.identity is None


def api(path: str, *, method: str | None = None, **fields):
    command = ["gh", "api", "--method", method or ("POST" if fields else "GET"), path]
    for key, value in fields.items():
        if isinstance(value, (list, tuple)):
            for item in value:
                command.extend(["-f", f"{key}[]={item}"])
        else:
            command.extend(["-f", f"{key}={value}"])
    return json.loads(subprocess.check_output(command))


def paginated(path: str) -> list[dict]:
    pages = json.loads(subprocess.check_output(["gh", "api", "--paginate", "--slurp", path]))
    return [item for page in pages for item in page]


def run_identity(run_id: int | str, attempt: int | str) -> str:
    return f"run {run_id} attempt {attempt}"


def findings_in(body: str) -> set[str]:
    """Return the failure identities that a body records."""
    records = {run_identity(run_id, attempt) for run_id, attempt in RUN_RECORD.findall(body)}
    if RECORDS_HEADER not in body:
        # Incidents created before findings were recorded carry only the run URL.
        records |= {run_identity(run_id, attempt or 1) for run_id, attempt in RUN_URL.findall(body)}
    return records


def record(finding: Finding) -> str:
    """The line an incident body records a finding with."""
    return f"- {finding.identity}: {finding.detail}" if finding.detail else f"- {finding.identity}"


def record_finding(body: str, finding: Finding) -> str:
    """Return a body that records the finding in addition to its findings."""
    bullet = f"{record(finding)}\n"
    if RECORDS_HEADER in body:
        return body.replace(f"{RECORDS_HEADER}\n", f"{RECORDS_HEADER}\n{bullet}", 1)
    section = f"{RECORDS_HEADER}\n{bullet}\n"
    return body.replace(FOOTER, f"{section}{FOOTER}", 1)


def incident_body(finding: Finding) -> str:
    """Build the body of a new incident."""
    lines = [MARKER, finding.message, ""]
    if finding.url:
        lines += [finding.url, ""]
    lines += [RECORDS_HEADER, record(finding), "", FOOTER]
    return "\n".join(lines)


def is_incident(issue: dict) -> bool:
    body = issue.get("body") or ""
    return (
        issue.get("user", {}).get("login") == INCIDENT_AUTHOR
        and "pull_request" not in issue
        and body.startswith(MARKER)
    )


def missing_labels(repo: str, incident: dict | None) -> list[str]:
    existing = {label["name"] for label in incident["labels"]} if incident else set()
    missing = [label for label in INCIDENT_LABELS if label not in existing]
    if "nightly fail" in missing:
        ensure_nightly_label(repo)
    return missing


def ensure_nightly_label(repo: str) -> None:
    labels = paginated(f"repos/{repo}/labels?per_page=100")
    if not any(label["name"] == "nightly fail" for label in labels):
        api(f"repos/{repo}/labels", name="nightly fail", color="B60205",
            description="Nightly qualification failed")


def notify(repo: str, finding: Finding) -> None:
    issues = paginated(f"repos/{repo}/issues?state=all&per_page=100")
    incidents = [issue for issue in issues if is_incident(issue)]
    open_incident = next((issue for issue in incidents if issue["state"] == "open"), None)
    if finding.healthy:
        if open_incident:
            number = open_incident["number"]
            body = f"{finding.message}\n\n{finding.url}\n\n{FOOTER}"
            api(f"repos/{repo}/issues/{number}/comments", body=body)
            api(f"repos/{repo}/issues/{number}", method="PATCH", state="closed")
    else:
        acknowledged = {
            identity for issue in incidents for identity in findings_in(issue.get("body") or "")
        }
        if open_incident is None:
            if finding.identity not in acknowledged:
                api(f"repos/{repo}/issues", title="Nightly qualification needs attention",
                    body=incident_body(finding), type=INCIDENT_TYPE,
                    labels=missing_labels(repo, None))
        else:
            number = open_incident["number"]
            labels = missing_labels(repo, open_incident)
            if labels:
                api(f"repos/{repo}/issues/{number}/labels", labels=labels)
            if (open_incident.get("type") or {}).get("name") != INCIDENT_TYPE:
                api(f"repos/{repo}/issues/{number}", method="PATCH", type=INCIDENT_TYPE)
            if finding.identity not in acknowledged:
                body = open_incident.get("body") or ""
                api(f"repos/{repo}/issues/{number}", method="PATCH",
                    body=record_finding(body, finding))
    print(finding.message)


def failed_jobs(needs: dict) -> str:
    """Name the gated jobs that did not succeed, in workflow order."""
    names = []
    for job, name in JOBS.items():
        result = needs.get(job, {}).get("result") if isinstance(needs.get(job), dict) else None
        if result == "failure":
            names.append(name)
        elif result and result != "success":
            names.append(f"{name} ({result})")
    return ", ".join(names)


def report_finding(repo: str, run_id: str, attempt: str, result: str, needs: dict) -> Finding:
    url = f"https://github.com/{repo}/actions/runs/{run_id}"
    if result == "success":
        return Finding("Nightly qualification passed.", url, None)
    jobs = failed_jobs(needs)
    message = f"Nightly qualification failed: {jobs}." if jobs else f"Nightly qualification: {result}."
    return Finding(message, url, run_identity(run_id, attempt), jobs)


def main() -> None:
    repo = os.environ["GITHUB_REPOSITORY"]
    if os.environ.get("GITHUB_REF") != "refs/heads/main":
        raise ValueError("nightly notifications may only run from main")
    if sys.argv[1:] != ["report"]:
        raise ValueError("expected report")
    try:
        needs = json.loads(os.environ.get("NEEDS") or "{}")
    except ValueError:
        # Still report the failure, without job names.
        needs = {}
    finding = report_finding(repo, os.environ["GITHUB_RUN_ID"], os.environ["GITHUB_RUN_ATTEMPT"],
                             os.environ["RESULT"], needs if isinstance(needs, dict) else {})
    notify(repo, finding)
    if not finding.healthy:
        sys.exit(1)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(str(error))
