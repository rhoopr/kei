"""The weekly tool bump never moves a pin to an older release."""

import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/ci"))

import tool_bump

BEFORE = '''[tools]
"aqua:rhysd/actionlint" = "1.7.12"
ruff = "0.17.7"
shfmt = "3.14.1"
'''


class ToolBumpTests(unittest.TestCase):
    def test_keeps_a_pin_newer_than_the_aged_release(self):
        # 0.17.7 is under the minimum release age, so mise chose 0.17.6.
        after = BEFORE.replace('ruff = "0.17.7"', 'ruff = "0.17.6"')
        self.assertEqual(tool_bump.keep_newer_pins(BEFORE, after), BEFORE)

    def test_takes_newer_releases_and_compares_numerically(self):
        after = (BEFORE.replace('ruff = "0.17.7"', 'ruff = "0.17.10"')
                 .replace('shfmt = "3.14.1"', 'shfmt = "3.15.0"'))
        self.assertEqual(tool_bump.keep_newer_pins(BEFORE, after), after)

    def test_restores_a_quoted_backend_key(self):
        after = BEFORE.replace('"1.7.12"', '"1.7.9"')
        self.assertEqual(tool_bump.keep_newer_pins(BEFORE, after), BEFORE)

    def test_main_keeps_ruff_toml_in_step(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "before.toml").write_text(BEFORE)
            (tmp / "mise.toml").write_text(BEFORE.replace('ruff = "0.17.7"', 'ruff = "0.18.0"'))
            (tmp / "ruff.toml").write_text('required-version = "==0.17.7"\ntarget-version = "py311"\n')
            tool_bump.main([str(tmp / name) for name in ("before.toml", "mise.toml", "ruff.toml")])
            self.assertEqual((tmp / "ruff.toml").read_text(),
                             'required-version = "==0.18.0"\ntarget-version = "py311"\n')

    def test_workflow_runs_the_guard_after_the_bump(self):
        text = (ROOT / ".github/workflows/tool-bump.yml").read_text()
        upgrade = text.index("mise upgrade --bump --yes")
        guard = text.index("python3 scripts/ci/tool_bump.py")
        self.assertLess(upgrade, guard)


if __name__ == "__main__":
    unittest.main()
