"""Exercise local dispatch and evidence without credentials."""

import datetime
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import local_release

ROOT = Path(__file__).resolve().parents[2]


def executable(path, body):
    path.write_text("#!/usr/bin/env bash\nset -euo pipefail\n" + body)
    path.chmod(0o755)


class LocalRunnerTests(unittest.TestCase):
    def test_dispatch_and_finalize_without_offline_replay(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "repo"
            scripts = root / "scripts/full-test"
            scripts.mkdir(parents=True)
            (root / "scripts/ci").mkdir()
            (root / "tests/shell").mkdir(parents=True)
            (root / "bin").mkdir()
            for name in ("run_local_release.sh", "begin_run.sh", "time_phase.sh"):
                shutil.copyfile(ROOT / "scripts/full-test" / name, scripts / name)
                (scripts / name).chmod(0o755)
            shutil.copyfile(ROOT / "scripts/ci/local_release.py", root / "scripts/ci/local_release.py")
            for name in ("cargo", "docker", "just"):
                executable(root / "bin" / name, 'printf "%s %s\\n" "$(basename "$0")" "$*" >> "$CALLS"\necho "test result: ok. 1 passed; 0 failed; 0 ignored;"\n')
            executable(scripts / "check_prereqs.sh", ":\n")
            executable(scripts / "run_shell_suites.sh", ":\n")
            # Records the shared listing dir and the kept-listing dir, and fills the
            # shared one, so the test can see the run remove it.
            executable(scripts / "build_live_listing.sh",
                       'printf "build_live_listing %s %s\\n" "$KEI_LIVE_LISTED_STATE_DIR" '
                       '"${KEI_LIVE_LISTING_CACHE_DIR-unset}" >> "$CALLS"\n'
                       'mkdir -p "$KEI_LIVE_LISTED_STATE_DIR" && : > "$KEI_LIVE_LISTED_STATE_DIR/state"\n')
            executable(scripts / "run_live_import_rehearsal.sh", ":\n")
            # Records the date window the last live phase sees.
            executable(scripts / "run_live_released_upgrade.sh",
                       'printf "window %s %s\\n" "$KEI_LIVE_SKIP_CREATED_BEFORE" '
                       '"${KEI_LIVE_SKIP_CREATED_AFTER-unset}" >> "$CALLS"\n')
            executable(scripts / "run_live_smokes.sh", "\n".join(
                f"scripts/full-test/time_phase.sh --live {phase} -- true" for phase in sorted(local_release.LIVE_COMMANDS)))
            def git(*args):
                subprocess.run(["git", *args], cwd=root, check=True, capture_output=True)
            git("init", "-q")
            git("add", "scripts", "bin")
            git("-c", "user.name=CI", "-c", "user.email=ci@example.invalid", "commit", "-qm", "fixture")
            state = Path(directory) / "state"
            env = {**os.environ, "PATH": f"{root / 'bin'}:{os.environ['PATH']}",
                   "CALLS": str(Path(directory) / "calls"), "KEI_FULL_TEST_RUNS_DIR": str(state),
                   "KEI_FULLTEST_LOG_DIR": str(Path(directory) / "logs"),
                   "KEI_TEST_SCRATCH_DIR": str(Path(directory) / "shell"),
                   "KEI_FULL_TEST_TMPDIR": str(Path(directory) / "tmp"),
                   "KEI_TEST_ROOT": str(Path(directory) / "root"),
                   "KEI_RELEASE_LOCAL_AUTHORIZED": "0", "KEI_FULL_TEST_CROSS_ZONE_ALBUM": "",
                   # The run replaces a window set by the caller with the last 14 days.
                   "KEI_LIVE_SKIP_CREATED_BEFORE": "2025-01-02", "KEI_LIVE_SKIP_CREATED_AFTER": "2025-01-03"}
            env.pop("KEI_DOCKER_IMAGE", None)
            env.pop("KEI_LIVE_LISTING_CACHE_DIR", None)
            kept = Path(directory) / "root/live-listing-cache"
            def window():
                today = datetime.datetime.now(datetime.UTC).astimezone().date()
                return f"window {today - datetime.timedelta(days=14)} unset"
            def run():
                return subprocess.run(["bash", str(scripts / "run_local_release.sh")], cwd=root, env=env, capture_output=True, text=True, check=False)
            refused = run()
            self.assertEqual(refused.returncode, 64)
            self.assertIn("KEI_RELEASE_LOCAL_AUTHORIZED=1", refused.stderr)
            self.assertFalse(Path(env["CALLS"]).exists())
            self.assertFalse(state.exists())
            env["KEI_RELEASE_LOCAL_AUTHORIZED"] = "1"
            started = window()
            result = run()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            record = json.loads((state / "qualified.json").read_text())
            self.assertEqual(set(record["phases"]),
                             local_release.BASE_PHASES | local_release.LIVE_COMMANDS | {"live_listing"})
            listed = Path(directory) / "shell/listed-state-run"
            calls = Path(env["CALLS"]).read_text().splitlines()
            self.assertEqual(calls[:-1], [
                "cargo build --locked --release", "docker build -t kei:local-release .",
                f"build_live_listing {listed} {kept}", "just test live"])
            # A run that crosses midnight saw the date from when it started.
            self.assertIn(calls[-1], {started, window()})
            self.assertFalse(listed.exists(), "the run removes its shared listing")
            self.assertFalse((state / ".run-marker").exists())
            Path(env["CALLS"]).unlink()
            env["KEI_DOCKER_IMAGE"] = "fixture:explicit-release"
            # An empty setting turns the kept listing off.
            env["KEI_LIVE_LISTING_CACHE_DIR"] = ""
            # Without a window from the caller, the run still sets the last 14 days.
            del env["KEI_LIVE_SKIP_CREATED_BEFORE"], env["KEI_LIVE_SKIP_CREATED_AFTER"]
            started = window()
            result = run()
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            calls = Path(env["CALLS"]).read_text().splitlines()
            self.assertEqual(calls[:-1], [
                "cargo build --locked --release", "docker build -t fixture:explicit-release .",
                f"build_live_listing {listed} ", "just test live"])
            self.assertIn(calls[-1], {started, window()})
            self.assertFalse((state / ".run-marker").exists())
            (root / "dirty").touch()
            self.assertNotEqual(run().returncode, 0)


if __name__ == "__main__":
    unittest.main()
