"""Fuzz budgets and the nightly corpus cache must stay explicit in CI."""

import re
import shutil
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CARGO_STUB = """#!/bin/bash
shift  # the toolchain
echo "$*" >>calls
if [[ "$*" == "fuzz list" ]]; then printf 'seeded\\nunseeded\\n'; fi
if [[ "$1 $2" == "fuzz run" && " ${FAILING_TARGETS:-} " == *" $3 "* ]]; then exit 77; fi
"""


def read(relative: str) -> str:
    return (ROOT / relative).read_text()


def fuzz_job(name: str, next_job: str) -> str:
    return read(f".github/workflows/{name}").split("\n  fuzz:\n", 1)[1].split(f"\n  {next_job}:\n", 1)[0]


def run_seeded_fuzz(symbolizer: bool = True, **env: str) -> tuple[int, list[str], str]:
    """Run the script in an empty folder with a stub cargo. Returns its status, cargo's calls and stderr."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "fuzz/seeds/seeded").mkdir(parents=True)
        (root / "bin").mkdir()
        (root / "bin/mkdir").symlink_to(shutil.which("mkdir"))
        stubs = {"cargo": CARGO_STUB}
        if symbolizer:
            stubs["llvm-symbolizer"] = "#!/bin/bash\n"
        for name, body in stubs.items():
            (root / "bin" / name).write_text(body)
            (root / "bin" / name).chmod(0o755)
        result = subprocess.run([shutil.which("bash"), str(ROOT / "scripts/ci/seeded-fuzz.sh")], cwd=root,
                                env={"PATH": str(root / "bin"), **env}, capture_output=True, text=True, check=False)
        calls = root / "calls"
        return result.returncode, calls.read_text().splitlines() if calls.exists() else [], result.stderr


class SeededFuzzScriptTests(unittest.TestCase):
    def assert_runs(self, options: str, **env: str):
        status, calls, _ = run_seeded_fuzz(**env)
        self.assertEqual((status, calls), (0, [
            "fuzz build",
            "fuzz list",
            f"fuzz run seeded fuzz/corpus/seeded fuzz/seeds/seeded -- {options}",
            f"fuzz run unseeded fuzz/corpus/unseeded -- {options}",
        ]))

    def test_reads_budgets_and_passes_them_to_cargo_fuzz(self):
        self.assert_runs("-max_total_time=120 -timeout=10")
        self.assert_runs("-max_total_time=7 -timeout=3", FUZZ_MAX_TOTAL_TIME="7", FUZZ_TIMEOUT="3")

    def test_a_failing_target_fails_the_run_after_the_others(self):
        for failing in ("seeded", "unseeded", "seeded unseeded"):
            status, calls, stderr = run_seeded_fuzz(FAILING_TARGETS=failing)
            self.assertEqual(status, 1, failing)
            self.assertEqual([call.split()[2] for call in calls if call.startswith("fuzz run")],
                             ["seeded", "unseeded"], failing)
            self.assertIn(f"Fuzz targets that failed: {failing}\n", stderr)

    def test_requires_a_symbolizer_before_building(self):
        status, calls, _ = run_seeded_fuzz(symbolizer=False)
        self.assertNotEqual(status, 0)
        self.assertEqual(calls, [])

    def test_every_fuzz_job_installs_the_symbolizer(self):
        for name, next_job in (("nightly.yml", "audit"), ("qualification.yml", "optimized")):
            self.assertRegex(fuzz_job(name, next_job), r"apt-install\.sh [^\n]*\bllvm\b", name)

    def test_replay_runs_each_saved_input_once(self):
        self.assert_runs("-runs=0 -timeout=10", FUZZ_REPLAY="1", FUZZ_MAX_TOTAL_TIME="7")


class NightlyFuzzTests(unittest.TestCase):
    def test_budgets_and_timeout_cover_every_target(self):
        fuzz = fuzz_job("nightly.yml", "audit")
        self.assertIn("run: bash scripts/ci/seeded-fuzz.sh", fuzz)
        targets = len(tomllib.loads(read("fuzz/Cargo.toml"))["bin"])
        seconds = int(re.search(r'(?m)^ +FUZZ_MAX_TOTAL_TIME: "(\d+)"$', fuzz)[1])
        job_minutes = int(re.search(r"(?m)^    timeout-minutes: (\d+)$", fuzz)[1])
        build_minutes = 30
        self.assertLessEqual(targets * seconds / 60 + build_minutes, job_minutes)

    def test_corpus_is_restored_and_saved(self):
        steps = fuzz_job("nightly.yml", "audit").split("\n      - ")
        [restore] = [step for step in steps if step.startswith("uses: actions/cache/restore@")]
        [save] = [step for step in steps if step.startswith("uses: actions/cache/save@")]
        [run] = [step for step in steps if "scripts/ci/seeded-fuzz.sh" in step]
        self.assertLess(steps.index(restore), steps.index(run))
        self.assertLess(steps.index(run), steps.index(save))
        # A crash fails the run, and its corpus is still worth keeping.
        self.assertRegex(save, r"(?m)^        if: always\(\)$")
        key = "fuzz-corpus-${{ github.run_id }}-${{ github.run_attempt }}"
        for step in (restore, save):
            self.assertRegex(step, r"(?m)^          path: fuzz/corpus$")
            self.assertRegex(step, rf"(?m)^          key: {re.escape(key)}$")
        self.assertRegex(restore, r"(?m)^          restore-keys: fuzz-corpus-$")


class QualificationFuzzTests(unittest.TestCase):
    def test_replays_the_nightly_corpus_after_checking_nightly_fuzzing(self):
        workflow = read(".github/workflows/qualification.yml")
        fuzz = fuzz_job("qualification.yml", "optimized")
        self.assertIn('FUZZ_REPLAY: "1"', fuzz)
        self.assertNotIn("FUZZ_MAX_TOTAL_TIME", fuzz)
        evidence = fuzz.index("run: python3 scripts/ci/nightly_evidence.py fuzz")
        restore = fuzz.index("actions/cache/restore@")
        self.assertLess(evidence, restore)
        self.assertLess(restore, fuzz.index("run: bash scripts/ci/seeded-fuzz.sh"))
        self.assertRegex(fuzz, r"(?m)^\s*restore-keys:\s*fuzz-corpus-\s*$")
        # Only nightly on main writes the corpus.
        self.assertNotIn("actions/cache/save", workflow)
        self.assertNotRegex(fuzz, r"(?m)^\s*key:\s*fuzz-corpus-\$")
        self.assertIn("      actions: read\n", fuzz)
        release = read(".github/workflows/release.yml")
        call = release.split("\n  qualification:\n", 1)[1].split("\n  release:\n", 1)[0]
        self.assertIn("      actions: read\n", call)


if __name__ == "__main__":
    unittest.main()
