"""The same required baseline must be reachable on draft and ready PRs."""

import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"


class PullRequestTests(unittest.TestCase):
    def test_one_baseline_on_every_pr(self):
        workflow = (WORKFLOWS / "pr.yml").read_text()
        admission, jobs = workflow.split("\njobs:\n")
        self.assertIn("  pull_request:", admission)
        for event in ("opened", "reopened", "synchronize"):
            self.assertIn(event, admission)
        # A description edit would start a run that cancels the push's run.
        self.assertNotIn("edited", admission)
        self.assertIn("cancel-in-progress: true", admission)
        # Two pushes to one PR must have the same key, even when their SHAs differ.
        self.assertRegex(admission, r"(?m)^  group: pr-baseline-\$\{\{ github.event.pull_request.number \}\}$")
        self.assertNotRegex(workflow, r"(?m)^\s+(?:paths(?:-ignore)?|branches(?:-ignore)?|ref):")
        self.assertNotRegex(workflow, r"pull_request\.(?:draft|labels)|CI_LIGHT_PR_ENABLED|ci:full")
        self.assertEqual(set(re.findall(r"(?m)^  ([\w-]+):$", jobs)),
                         {"route", "quality", "clippy", "smoke", "platform", "ci"})
        body = {job: re.split(r"(?m)^  [\w-]+:\n", jobs.split(f"  {job}:\n")[1], maxsplit=1)[0]
                for job in ("route", "quality", "clippy", "smoke", "platform")}
        # Changed paths select work only through scripts/ci/routing.py, never
        # trigger filters (the required CI check must always report) or
        # path lists in the workflow.
        for job in ("route", "quality"):
            self.assertNotRegex(body[job], r"(?m)^    (?:needs|if):", f"{job} must start on every PR")
        for job, output in (("clippy", "build"), ("smoke", "build"), ("platform", "platform")):
            self.assertRegex(body[job], r"(?m)^    needs: route$")
            self.assertRegex(body[job], rf"(?m)^    if: needs\.route\.outputs\.{output} == 'true'$")
        self.assertIn("run: python3 scripts/ci/routing.py route", body["route"])
        self.assertNotRegex(workflow, r"src/|\.rs\b|Cargo\.(?:toml|lock)|\*\*|\.md\b|hashFiles")
        self.assertNotIn("  pull_request:", (WORKFLOWS / "platform-tests.yml").read_text())
        for name in ("ci.yml", "checks.yml", "qualification.yml", "artifacts.yml"):
            self.assertNotIn("  pull_request:", (WORKFLOWS / name).read_text())

    def test_smoke_rejects_incomplete_libtest_success(self):
        # Stale filters, #[ignore], and a loopback fixture's early return can all exit 0.
        with tempfile.TemporaryDirectory() as directory:
            cargo = Path(directory) / "cargo"
            cargo.write_text('#!/bin/sh\nprintf "%s\\n" "$LIBTEST_OUTPUT"\nexit "$CARGO_STATUS"\n')
            cargo.chmod(0o755)
            just = Path(directory) / "just"
            just.write_text("#!/bin/sh\nexit 0\n")
            just.chmod(0o755)
            names = [
                "download::file::publication::tests::contract_file_publish_no_overwrite_destination_already_exists",
                "sync_core::tests::an_interrupted_listing_resumes_from_its_last_saved_page",
                "download::file::transfer::tests::attempt_download_happy_path_writes_and_renames",
                "sync_core::state::tests::example", "sync_core::plan::tests::example",
                "download::metadata_pass::tests::example", "icloud::photos::asset::example",
                "download::paths::example", "commands::import::example", "selection::tests::example",
                "fs_util::tests::example",
                "contract_restart_resumes_owed_work_killed_mid_download_leaves_no_partial_copy",
                "contract_restart_resumes_owed_work_killed_after_publication_keeps_and_records_the_file",
                "contract_metadata_completes_after_restart_killed_after_a_metadata_receipt",
                "contract_metadata_completes_after_restart_killed_after_an_embedded_publish",
                "contract_restart_resumes_owed_work_killed_between_listing_pages",
                "validation::maintenance_refresh_example_accepts_complete_sweep",
            ]
            success = "\n".join(f"test {name} ... ok" for name in names)
            success += "\ntest result: ok. 17 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;"
            skipped = "test fixture ... skipping sync_loop::tests: loopback bind is not permitted on this host: denied\n"
            for output, code, expected in [
                (success, 0, True), (success, 1, False), (success.replace("commands::import::", "other::"), 0, False),
                (success.replace("its_last_saved_page", "other"), 0, False),
                (success.replace("between_listing_pages", "other"), 0, False),
                (success.replace("accepts_complete_sweep", "other"), 0, False),
                (success.replace("0 ignored", "1 ignored"), 0, False),
                (skipped + success, 0, False),
            ]:
                with self.subTest(output=output, code=code):
                    result = subprocess.run(["bash", str(ROOT / "scripts/ci/pr-smoke.sh")], env={
                        **os.environ, "PATH": f"{directory}:{os.environ['PATH']}", "LIBTEST_OUTPUT": output,
                        "CARGO_STATUS": str(code),
                    }, capture_output=True, check=False)
                    self.assertEqual(result.returncode == 0, expected, result.stderr)

    def test_contract_catalog_rejects_missing_production_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("scripts", "docs/dev", "src"):
                (root / name).mkdir(parents=True)
            checker = root / "scripts/check-contracts"
            shutil.copyfile(ROOT / "scripts/check-contracts", checker)
            catalog = root / "docs/dev/architecture.md"
            catalog.write_text("| `SAFE_MEDIA` | synthetic contract |\n")
            (root / "src/owner.rs").write_text("// CONTRACT: SAFE_MEDIA\nfn contract_safe_media() {}\n")
            command = ["python3", str(checker)]
            self.assertEqual(subprocess.run(command, capture_output=True, check=False).returncode, 0)
            catalog.write_text("| `MISSING_OWNER` | invalid synthetic contract |\n")
            result = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("documented contract has no production owner marker", result.stderr)
