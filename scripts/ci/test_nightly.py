"""Nightly incident transitions without remote writes."""

import json
import os
import re
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

import nightly

REPO = "example/repo"
BOT = {"login": "github-actions[bot]"}
WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/nightly.yml"


def needs(**results: str) -> dict:
    """The NEEDS context: every gated job passed unless a result is given."""
    return {job: {"result": results.get(job, "success")} for job in nightly.JOBS}


def issue(
    number: int,
    *,
    state: str = "open",
    body: str = "",
    author: dict = BOT,
    labels: tuple[str, ...] = (),
    issue_type: str | None = None,
    comments: tuple[str, ...] = (),
) -> dict:
    return {
        "number": number,
        "state": state,
        "body": body,
        "user": author,
        "type": {"name": issue_type} if issue_type else None,
        "labels": [{"name": label} for label in labels],
        "comments": list(comments),
    }


def legacy_body(message: str, url: str) -> str:
    """Incident body written before findings were recorded, such as #999."""
    return f"{nightly.MARKER}\n{message}\n\n{url}\n\n{nightly.FOOTER}"


def run_url(run_id: int, attempt: int = 1) -> str:
    base = f"https://github.com/{REPO}/actions/runs/{run_id}"
    return base if attempt == 1 else f"{base}/attempts/{attempt}"


class FakeGitHub:
    """Stateful stand-in for the GitHub REST calls that nightly.py makes."""

    def __init__(
        self,
        *,
        issues: tuple[dict, ...] = (),
        labels: tuple[str, ...] = nightly.INCIDENT_LABELS,
        page_size: int = 100,
    ):
        self.issues = list(issues)
        self.labels = [{"name": name} for name in labels]
        self.page_size = page_size
        self.reads = []

    def check_output(self, command):
        path = command[command.index("--slurp") + 1]
        self.reads.append(path)
        if path == f"repos/{REPO}/issues?state=all&per_page=100":
            items = self.issues
        elif path == f"repos/{REPO}/labels?per_page=100":
            items = self.labels
        else:
            raise AssertionError(f"unexpected read: {path}")
        pages = [
            items[index : index + self.page_size]
            for index in range(0, len(items), self.page_size)
        ] or [[]]
        return json.dumps(pages).encode()

    def api(self, path: str, *, method: str | None = None, **fields):
        if path == f"repos/{REPO}/labels":
            self.labels.append({"name": fields["name"]})
            return {}
        if path == f"repos/{REPO}/issues":
            number = max((item["number"] for item in self.issues), default=0) + 1
            self.issues.append(
                issue(
                    number,
                    body=fields["body"],
                    labels=tuple(fields.get("labels", ())),
                    issue_type=fields.get("type"),
                )
            )
            return {"number": number}
        match = re.fullmatch(rf"repos/{REPO}/issues/(\d+)(?:/(comments|labels))?", path)
        if not match:
            raise AssertionError(f"unexpected write: {method} {path}")
        target = next(item for item in self.issues if item["number"] == int(match.group(1)))
        if match.group(2) == "comments":
            target["comments"].append(fields["body"])
        elif match.group(2) == "labels":
            target["labels"] += [{"name": label} for label in fields["labels"]]
        else:
            if "type" in fields:
                fields = {**fields, "type": {"name": fields["type"]}}
            target.update(fields)
        return target

    def incidents(self) -> list[dict]:
        return [
            item
            for item in self.issues
            if (item["body"] or "").startswith(nightly.MARKER)
            and item["user"]["login"] == nightly.INCIDENT_AUTHOR
        ]

    def open_incidents(self) -> list[dict]:
        return [item for item in self.incidents() if item["state"] == "open"]


class NightlyCase(unittest.TestCase):
    def report(
        self,
        github: FakeGitHub,
        result: str = "failure",
        *,
        run_id: str = "39125943231",
        attempt: str = "1",
        jobs: dict | str | None = None,
        argv: tuple[str, ...] = ("report",),
    ) -> int:
        """Run main() against the fake and return its exit code."""
        if jobs is None:
            jobs = needs(fuzz="failure") if result == "failure" else needs()
        env = {"GITHUB_REPOSITORY": REPO, "GITHUB_REF": "refs/heads/main", "RESULT": result,
               "GITHUB_RUN_ID": run_id, "GITHUB_RUN_ATTEMPT": attempt,
               "NEEDS": jobs if isinstance(jobs, str) else json.dumps(jobs)}
        with (
            patch.dict(os.environ, env),
            patch.object(sys, "argv", ["nightly.py", *argv]),
            patch.object(nightly, "api", github.api),
            patch.object(nightly.subprocess, "check_output", github.check_output),
        ):
            try:
                nightly.main()
            except SystemExit as status:
                return int(status.code)
        return 0


class ReportTests(NightlyCase):
    def test_a_failure_names_the_jobs_that_did_not_pass(self):
        github = FakeGitHub()
        jobs = needs(fuzz="failure", optimized="cancelled", storage="skipped")
        self.assertEqual(self.report(github, jobs=jobs), 1)
        body = github.open_incidents()[0]["body"]
        self.assertIn("Nightly qualification failed: Seeded fuzzing, Optimized library tests (cancelled), "
                      "Storage matrix (skipped).", body)
        self.assertIn("- run 39125943231 attempt 1: Seeded fuzzing, Optimized library tests (cancelled), "
                      "Storage matrix (skipped)\n", body)
        self.assertIn(f"https://github.com/{REPO}/actions/runs/39125943231", body)

    def test_a_failure_without_job_results_is_still_reported(self):
        for jobs in ("", "not json", "[]", json.dumps(needs())):
            github = FakeGitHub()
            with self.subTest(jobs=jobs):
                self.assertEqual(self.report(github, "cancelled", jobs=jobs), 1)
                body = github.open_incidents()[0]["body"]
                self.assertIn("Nightly qualification: cancelled.", body)
                self.assertIn("- run 39125943231 attempt 1\n", body)

    def test_only_the_report_command_and_main_are_accepted(self):
        for argv in ((), ("health",), ("report", "extra")):
            with self.subTest(argv=argv), self.assertRaises(ValueError):
                self.report(FakeGitHub(), argv=argv)
        with patch.dict(os.environ, {"GITHUB_REPOSITORY": REPO, "GITHUB_REF": "refs/heads/feature"}), \
                self.assertRaises(ValueError):
            nightly.main()

    def test_jobs_match_the_workflow(self):
        workflow = WORKFLOW.read_text()
        gated = ", ".join(nightly.JOBS)
        self.assertIn(f"  result:\n    if: always() && github.ref == 'refs/heads/main'\n    needs: [{gated}]\n",
                      workflow)
        self.assertIn(f"needs: [{gated}, result]\n", workflow)
        self.assertIn("          NEEDS: ${{ toJSON(needs) }}\n          RESULT: ${{ needs.result.result }}\n"
                      "        run: python3 scripts/ci/nightly.py report", workflow)
        for job, name in nightly.JOBS.items():
            with self.subTest(job=job):
                self.assertRegex(workflow, rf"(?m)^  {job}:\n(?:    .*\n)*?    name: {re.escape(name)}$")

    def test_findings_are_read_from_records_and_legacy_urls(self):
        body = (
            f"{nightly.RECORDS_HEADER}\n- run 39125943231 attempt 2\n"
            "- run 39168454114 attempt 1: Seeded fuzzing\n"
            "- stale run 39168454115\n"
        )
        self.assertEqual(
            nightly.findings_in(body),
            {"run 39125943231 attempt 2", "run 39168454114 attempt 1"},
        )
        self.assertEqual(
            nightly.findings_in(legacy_body("failed", run_url(39125943231))),
            {"run 39125943231 attempt 1"},
        )
        self.assertEqual(
            nightly.findings_in(legacy_body("failed", run_url(39125943231, attempt=3))),
            {"run 39125943231 attempt 3"},
        )
        self.assertEqual(nightly.findings_in(f"{nightly.MARKER}\nno findings yet\n"), set())

    @patch.object(nightly.subprocess, "check_output", return_value=b"{}")
    def test_issue_updates_use_patch(self, output):
        nightly.api("repos/example/repo/issues/1", method="PATCH", state="closed")
        self.assertEqual(output.call_args.args[0], ["gh", "api", "--method", "PATCH",
                         "repos/example/repo/issues/1", "-f", "state=closed"])

    @patch.object(nightly.subprocess, "check_output", return_value=b"{}")
    def test_issue_label_arrays_preserve_spaces(self, output):
        nightly.api("repos/example/repo/issues", labels=nightly.INCIDENT_LABELS)
        self.assertEqual(output.call_args.args[0], [
            "gh", "api", "--method", "POST", "repos/example/repo/issues",
            "-f", "labels[]=@infra", "-f", "labels[]=@test", "-f", "labels[]=nightly fail",
        ])

    @patch.object(nightly, "api")
    @patch.object(nightly.subprocess, "check_output")
    def test_nightly_label_is_created_only_when_absent(self, output, api):
        output.return_value = b'[[{"name":"@infra"}], [{"name":"nightly fail"}]]'
        nightly.ensure_nightly_label("example/repo")
        api.assert_not_called()
        output.return_value = b'[[{"name":"@infra"}]]'
        nightly.ensure_nightly_label("example/repo")
        api.assert_called_once_with("repos/example/repo/labels", name="nightly fail",
                                   color="B60205", description="Nightly qualification failed")


class IncidentTests(NightlyCase):
    def test_close_acknowledges_the_same_failed_run(self):
        github = FakeGitHub()
        self.assertEqual(self.report(github), 1)
        incident = github.open_incidents()[0]
        self.assertIn("- run 39125943231 attempt 1: Seeded fuzzing\n", incident["body"])
        incident["state"] = "closed"
        snapshot = json.dumps(github.issues)
        self.assertEqual(self.report(github), 1)
        self.assertEqual(json.dumps(github.issues), snapshot)
        self.assertEqual(len(github.incidents()), 1)

    def test_new_failed_run_after_close_opens_a_new_incident(self):
        closed = issue(
            999,
            state="closed",
            body=legacy_body("Nightly qualification: failure.", run_url(39125943231)),
            labels=nightly.INCIDENT_LABELS,
        )
        github = FakeGitHub(issues=(closed,))
        self.assertEqual(self.report(github, run_id="39168454114"), 1)
        opened = github.open_incidents()
        self.assertEqual(len(opened), 1)
        self.assertIn("- run 39168454114 attempt 1", opened[0]["body"])
        self.assertEqual(closed["state"], "closed")

    def test_message_text_does_not_identify_failures(self):
        github = FakeGitHub()
        self.assertEqual(self.report(github), 1)
        self.assertEqual(self.report(github, jobs=needs(audit="failure")), 1)
        opened = github.open_incidents()
        self.assertEqual(len(opened), 1)
        self.assertEqual(opened[0]["body"].count("- run 39125943231 attempt 1"), 1)
        self.assertEqual(opened[0]["comments"], [])

    def test_open_incident_records_later_failures_without_comment(self):
        github = FakeGitHub()
        for run_id in ("39125943231", "39125943232", "39125943233"):
            self.assertEqual(self.report(github, run_id=run_id), 1)
        opened = github.open_incidents()
        self.assertEqual(len(opened), 1)
        self.assertEqual(len(github.incidents()), 1)
        self.assertEqual(opened[0]["comments"], [])
        for run_id in (39125943231, 39125943232, 39125943233):
            self.assertIn(f"- run {run_id} attempt 1: Seeded fuzzing\n", opened[0]["body"])
        opened[0]["state"] = "closed"
        snapshot = json.dumps(github.issues)
        self.assertEqual(self.report(github, run_id="39125943233"), 1)
        self.assertEqual(json.dumps(github.issues), snapshot)

    def test_legacy_incident_dedups_without_backfill(self):
        closed = issue(
            999,
            state="closed",
            body=legacy_body("Nightly qualification: failure.", run_url(39125943231)),
            labels=nightly.INCIDENT_LABELS,
        )
        github = FakeGitHub(issues=(issue(998, body="unrelated"), closed), page_size=1)
        snapshot = json.dumps(github.issues)
        self.assertEqual(self.report(github), 1)
        self.assertEqual(json.dumps(github.issues), snapshot)
        self.assertIn(f"repos/{REPO}/issues?state=all&per_page=100", github.reads)

    def test_rerun_attempt_is_a_distinct_failure(self):
        closed = issue(
            999,
            state="closed",
            body=legacy_body("Nightly qualification: failure.", run_url(39125943231)),
            labels=nightly.INCIDENT_LABELS,
        )
        github = FakeGitHub(issues=(closed,))
        self.assertEqual(self.report(github, attempt="2"), 1)
        opened = github.open_incidents()
        self.assertEqual(len(opened), 1)
        self.assertIn("- run 39125943231 attempt 2", opened[0]["body"])

    def test_recovery_comments_and_closes_once(self):
        github = FakeGitHub()
        self.assertEqual(self.report(github), 1)
        incident = github.open_incidents()[0]
        self.assertEqual(self.report(github, "success", run_id="39168454114"), 0)
        self.assertEqual(incident["state"], "closed")
        self.assertEqual(len(incident["comments"]), 1)
        self.assertIn("Nightly qualification passed.", incident["comments"][0])
        self.assertIn(f"https://github.com/{REPO}/actions/runs/39168454114", incident["comments"][0])
        snapshot = json.dumps(github.issues)
        self.assertEqual(self.report(github, "success", run_id="39168454115"), 0)
        self.assertEqual(json.dumps(github.issues), snapshot)

    def test_recovery_without_incident_writes_nothing(self):
        github = FakeGitHub()
        self.assertEqual(self.report(github, "success"), 0)
        self.assertEqual(github.issues, [])

    def test_untrusted_marker_issues_are_ignored(self):
        spoofed = issue(
            1,
            body=legacy_body("fake", run_url(39125943231)),
            author={"login": "someone"},
        )
        github = FakeGitHub(issues=(spoofed,))
        self.assertEqual(self.report(github), 1)
        self.assertEqual(spoofed["state"], "open")
        self.assertEqual(spoofed["labels"], [])
        self.assertEqual(len(github.open_incidents()), 1)
        self.assertNotEqual(github.open_incidents()[0]["number"], 1)

        self.assertEqual(self.report(github, "success", run_id="39168454114"), 0)
        self.assertEqual(spoofed["state"], "open")
        self.assertEqual(spoofed["comments"], [])
        self.assertEqual(spoofed["labels"], [])

    def test_new_incident_has_bug_type_and_no_bug_label(self):
        github = FakeGitHub()
        self.assertEqual(self.report(github), 1)
        incident = github.open_incidents()[0]
        self.assertEqual(incident["type"], {"name": nightly.INCIDENT_TYPE})
        self.assertNotIn("bug", [label["name"] for label in incident["labels"]])

    def test_existing_incident_gets_bug_type_once(self):
        github = FakeGitHub()
        self.assertEqual(self.report(github), 1)
        incident = github.open_incidents()[0]
        incident["type"] = None
        self.assertEqual(self.report(github), 1)
        self.assertEqual(incident["type"], {"name": nightly.INCIDENT_TYPE})
        snapshot = json.dumps(github.issues)
        self.assertEqual(self.report(github), 1)
        self.assertEqual(json.dumps(github.issues), snapshot)

    def test_existing_incident_gets_only_missing_labels(self):
        github = FakeGitHub(labels=("@infra", "@test"))
        self.assertEqual(self.report(github), 1)
        incident = github.open_incidents()[0]
        incident["labels"] = [{"name": "@infra"}, {"name": "priority:high"}]
        body = incident["body"]
        self.assertEqual(self.report(github), 1)
        self.assertEqual(
            [label["name"] for label in incident["labels"]],
            ["@infra", "priority:high", "@test", "nightly fail"],
        )
        self.assertIn("nightly fail", [label["name"] for label in github.labels])
        self.assertEqual(incident["body"], body)
        self.assertEqual(incident["comments"], [])


if __name__ == "__main__":
    unittest.main()
