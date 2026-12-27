"""The same required baseline must be reachable on draft and ready PRs."""

import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github/workflows"



def copy_contract_checker(root: Path) -> Path:
    """Copy scripts/check-contracts and the module it reads the catalog with."""
    (root / "scripts/ci").mkdir(parents=True)
    shutil.copyfile(ROOT / "scripts/ci/contracts.py", root / "scripts/ci/contracts.py")
    checker = root / "scripts/check-contracts"
    shutil.copyfile(ROOT / "scripts/check-contracts", checker)
    return checker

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
                         {"route", "quality", "clippy", "no_default", "tests", "macos", "ci"})
        body = {job: re.split(r"(?m)^  [\w-]+:\n", jobs.split(f"  {job}:\n")[1], maxsplit=1)[0]
                for job in ("route", "quality", "clippy", "no_default", "tests", "macos", "ci")}
        # Changed paths select work only through scripts/ci/routing.py, never
        # trigger filters (the required CI check must always report) or
        # path lists in the workflow.
        for job in ("route", "quality"):
            self.assertNotRegex(body[job], r"(?m)^    (?:needs|if):", f"{job} must start on every PR")
        for job in ("clippy", "no_default", "tests"):
            self.assertRegex(body[job], r"(?m)^    needs: route$")
            self.assertRegex(body[job], r"(?m)^    if: needs\.route\.outputs\.build == 'true'$")
        # Linux always; Windows and macOS only when the route says so.
        self.assertIn("uses: ./.github/workflows/platform-tests.yml", body["tests"])
        self.assertIn("needs.route.outputs.platform == 'true' && '[\"ubuntu-latest\", \"windows-latest\"]' "
                      "|| '[\"ubuntu-latest\"]'", body["tests"])
        # macOS runs on the same PRs, but the required check does not wait for it.
        self.assertRegex(body["macos"], r"(?m)^    if: needs\.route\.outputs\.platform == 'true'$")
        self.assertIn("uses: ./.github/workflows/platform-tests.yml", body["macos"])
        self.assertIn("platforms: '[\"macos-latest\"]'", body["macos"])
        self.assertIn("    needs: [route, quality, clippy, no_default, tests]\n", body["ci"])
        self.assertIn("cargo test --locked --no-default-features", body["no_default"])
        self.assertIn("run: typos", body["quality"])
        self.assertIn("run: python3 scripts/ci/routing.py route", body["route"])
        self.assertNotRegex(workflow, r"src/|\.rs\b|Cargo\.(?:toml|lock)|\*\*|\.md\b|hashFiles")
        self.assertNotIn("  pull_request:", (WORKFLOWS / "platform-tests.yml").read_text())
        for name in ("ci.yml", "checks.yml", "qualification.yml", "artifacts.yml"):
            self.assertNotIn("  pull_request:", (WORKFLOWS / name).read_text())

    def test_named_tests_reject_incomplete_libtest_success(self):
        # A rename, #[ignore], or a loopback fixture's early return can all exit 0.
        sys.path.insert(0, str(ROOT / "scripts/ci"))
        import contracts
        import named_tests

        required = contracts.contract_tests()
        self.assertIn("contract_restart_resumes_owed_work_killed_between_listing_pages", required)
        linux = sorted(required - named_tests.NOT_ON_LINUX.keys())
        names = list(named_tests.NAMED) + [f"some::module::{name}" for name in linux[::2]] + linux[1::2]
        success = "\n".join(f"test {name} ... ok" for name in names)
        success += "\ntest result: ok. 9 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out;"
        skipped = "test fixture ... skipping sync_loop::tests: loopback bind is not permitted on this host: denied\n"
        coloured = success.replace(" ... ok", " ... \x1b[32mok\x1b[0m")
        windows_only = next(iter(named_tests.NOT_ON_LINUX))
        for output, expected in [
            (success, True), (coloured, True), (success.replace("\n", "\r\n"), True),
            (success.replace("its_last_saved_page ... ok", "its_last_saved_page ... FAILED"), False),
            (success.replace("its_last_saved_page", "other"), False),
            (success.replace("killed_between_listing_pages ... ok", "killed_between_listing_pages ... ignored"), False),
            (success.replace("between_listing_pages", "other"), False),
            (success.replace("accepts_complete_sweep", "other"), False),
            (success + f"\ntest {windows_only} ... ok", False),
            (skipped + success, False),
        ]:
            with self.subTest(output=output[:80]), tempfile.TemporaryDirectory() as directory:
                log = Path(directory) / "log"
                log.write_text(output, encoding="utf-8")
                result = subprocess.run(["python3", str(ROOT / "scripts/ci/named_tests.py"), str(log)],
                                        capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode == 0, expected, result.stderr)
                self.assertEqual(named_tests.problems(output, required) == [], expected)

    def test_named_tests_reject_a_stale_platform_exemption(self):
        sys.path.insert(0, str(ROOT / "scripts/ci"))
        import named_tests

        log = "\n".join(f"test {name} ... ok" for name in named_tests.NAMED)
        found = named_tests.problems(log, required={"contract_kept"})
        self.assertIn("contract_kept did not run and pass", found)
        self.assertTrue(any("no longer exists" in problem for problem in found), found)
        self.assertIn("no contract_ tests were found in src/ or tests/", named_tests.problems(log, required=set()))

    def test_contract_catalog_rejects_missing_production_owner(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("docs/dev", "src"):
                (root / name).mkdir(parents=True)
            checker = copy_contract_checker(root)
            catalog = root / "docs/dev/architecture.md"
            catalog.write_text("| `SAFE_MEDIA` | `src/owner.rs` | synthetic contract |\n")
            owner = root / "src/owner.rs"
            marker, test = "// CONTRACT: SAFE_MEDIA\n", "#[test]\nfn contract_safe_media() {}\n"
            owner.write_text(marker + test)
            (root / "src/other.rs").write_text("fn other() {}\n")
            command = ["python3", str(checker)]
            result = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stderr)
            for row, message in [
                ("| `MISSING_OWNER` | `src/owner.rs` | invalid |", "documented contract has no production owner marker"),
                ("| `SAFE_MEDIA` | `src/owner.rs`, `src/other.rs` | invalid |",
                 "owner src/other.rs has no `CONTRACT: SAFE_MEDIA` marker"),
                ("| `SAFE_MEDIA` | `src/gone.rs`, `src/owner.rs` | invalid |", "owner src/gone.rs does not exist"),
                ("| `SAFE_MEDIA` | `src/other.rs` | invalid |", "src/owner.rs has a marker but is not listed"),
                ("", "SAFE_MEDIA: production marker is not documented (src/owner.rs:1)"),
            ]:
                with self.subTest(row=row):
                    catalog.write_text(row + "\n")
                    result = subprocess.run(command, capture_output=True, text=True, check=False)
                    self.assertEqual(result.returncode, 1)
                    self.assertIn(message, result.stderr)
            catalog.write_text("| `SAFE_MEDIA` | `src/owner.rs` | synthetic contract |\n")
            owner.write_text(marker + test.replace("safe_media", "other_media"))
            result = subprocess.run(command, capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 1)
            self.assertIn("SAFE_MEDIA: missing contract_ test name containing 'safe_media'", result.stderr)
