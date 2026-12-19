"""Fuzz budgets and the nightly corpus cache must stay explicit in CI."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def read(relative: str) -> str:
    return (ROOT / relative).read_text()


class SeededFuzzScriptTests(unittest.TestCase):
    def test_reads_budgets_and_passes_them_to_cargo_fuzz(self):
        script = read("scripts/ci/seeded-fuzz.sh")
        self.assertRegex(script, r"FUZZ_MAX_TOTAL_TIME:-120")
        self.assertRegex(script, r"FUZZ_TIMEOUT:-10")
        self.assertRegex(script, r'-max_total_time=\s*"\$fuzz_max_total_time"')
        self.assertRegex(script, r'-timeout=\s*"\$fuzz_timeout"')

    def test_requires_a_symbolizer_before_building(self):
        script = read("scripts/ci/seeded-fuzz.sh")
        check = script.index("command -v llvm-symbolizer")
        self.assertLess(check, script.index("fuzz build"))

    def test_every_fuzz_job_installs_the_symbolizer(self):
        for name, next_job in (("nightly.yml", "audit"), ("qualification.yml", "optimized")):
            workflow = read(f".github/workflows/{name}")
            fuzz = workflow.split("\n  fuzz:\n", 1)[1].split(f"\n  {next_job}:\n", 1)[0]
            self.assertRegex(fuzz, r"apt-install\.sh [^\n]*\bllvm\b", name)

    def test_replay_runs_each_saved_input_once(self):
        script = read("scripts/ci/seeded-fuzz.sh")
        self.assertIn('if [[ "${FUZZ_REPLAY:-0}" == 1 ]]; then\n    budget=(-runs=0)\n', script)
        self.assertIn('"${budget[@]}" -timeout="$fuzz_timeout"', script)


class NightlyFuzzTests(unittest.TestCase):
    def test_budgets_and_timeout_cover_every_target(self):
        workflow = read(".github/workflows/nightly.yml")
        self.assertRegex(workflow, r'FUZZ_MAX_TOTAL_TIME:\s*"120"')
        self.assertRegex(workflow, r'FUZZ_TIMEOUT:\s*"10"')
        self.assertRegex(workflow, r"timeout-minutes:\s*90")
        self.assertIn("bash scripts/ci/seeded-fuzz.sh", workflow)

    def test_corpus_is_restored_and_saved(self):
        workflow = read(".github/workflows/nightly.yml")
        for action in ("actions/cache/restore@", "actions/cache/save@"):
            self.assertRegex(workflow, re.escape(action) + r"[0-9a-f]{40}")
        self.assertRegex(workflow, r"(?m)^\s*path:\s*fuzz/corpus\s*$")
        self.assertRegex(
            workflow,
            r"(?m)^\s*key:\s*fuzz-corpus-\$\{\{\s*github\.run_id\s*\}\}-\$\{\{\s*github\.run_attempt\s*\}\}\s*$",
        )
        self.assertRegex(workflow, r"(?m)^\s*restore-keys:\s*fuzz-corpus-\s*$")
        self.assertRegex(
            workflow,
            r"(?ms)actions/cache/save@[0-9a-f]{40}.*?if:\s*always\(\)",
        )


class QualificationFuzzTests(unittest.TestCase):
    def test_replays_the_nightly_corpus_after_checking_nightly_fuzzing(self):
        workflow = read(".github/workflows/qualification.yml")
        fuzz = workflow.split("\n  fuzz:\n", 1)[1].split("\n  optimized:\n", 1)[0]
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
