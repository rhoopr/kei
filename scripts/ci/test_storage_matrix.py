"""The nightly storage matrix: its filesystem tiers, suites, faults and wiring."""

import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/ci/storage-matrix.sh"
NIGHTLY = ROOT / ".github/workflows/nightly.yml"


def job(workflow: str, name: str) -> str:
    return re.search(rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow).group(1)


class StorageMatrixTests(unittest.TestCase):
    def test_filesystem_tiers_are_pinned(self):
        listed = subprocess.run(["bash", str(SCRIPT), "list"], capture_output=True, text=True, check=True).stdout
        tiers = dict(line.split(": ", 1) for line in listed.splitlines())
        self.assertEqual(tiers["verified"].split(), ["ext4", "xfs", "btrfs", "ext4-casefold", "exfat"])
        self.assertEqual(tiers["unverified"].split(), ["nfs", "smb"])
        script = SCRIPT.read_text()
        self.assertIn("mkfs.ext4 -q -F -m 0 -O casefold", script)
        self.assertIn('sudo chattr +F "$tmp"', script)
        self.assertIn('TMPDIR="$tmp" "$bin" "${SUITES[@]}"', script)

    def test_runs_the_decided_suites(self):
        script = SCRIPT.read_text()
        suites = re.search(r"(?ms)^SUITES=\(\n(.*?)^\)", script).group(1).split()
        self.assertEqual(suites, ["download::file::publication::", "download::file::replacement",
                                  "fs_util::", "sync_core::"])
        self.assertIn('require_tests "$log" "${SUITES[@]}"', script)

    def test_every_fault_is_an_ignored_linux_test(self):
        listed = subprocess.run(["bash", str(SCRIPT), "list"], capture_output=True, text=True, check=True).stdout
        faults = dict(line.split(": ", 1) for line in listed.splitlines())["faults"].split()
        self.assertEqual(len(faults), 3)
        source = (ROOT / "src/sync_core/tests/storage_faults.rs").read_text()
        for name in faults:
            with self.subTest(name=name):
                self.assertRegex(source, rf"#\[ignore = [^\]]*storage-matrix\.sh faults\"\]\nasync fn {name}\(\)")
        self.assertIn('#[cfg(target_os = "linux")]\nmod storage_faults;', (ROOT / "src/sync_core/tests.rs").read_text())
        for var in ("KEI_TEST_STORAGE_FULL", "KEI_TEST_STORAGE_PERMISSION", "KEI_TEST_STORAGE_UNMOUNT"):
            self.assertIn(var, source)
            self.assertIn(var, SCRIPT.read_text())

    def test_a_selection_that_runs_nothing_fails(self):
        ok = ("test sync_core::tests::a ... ok\ntest fs_util::tests::b ... ok\n\n"
              "test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 9 filtered out;\n")
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "log"
            for output, filters, expected in [
                (ok, ["sync_core::", "fs_util::"], 0),
                (ok, ["sync_core::", "download::file::publication::"], 1),
                ("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out;\n", ["x"], 1),
                (ok.replace("0 failed", "1 failed"), ["sync_core::"], 1),
            ]:
                log.write_text(output)
                with self.subTest(output=output, filters=filters):
                    result = subprocess.run(["bash", "-c", 'source "$1"; shift; require_tests "$@"', "test", str(SCRIPT),
                                             str(log), *filters], capture_output=True, text=True, check=False)
                    self.assertEqual(result.returncode, expected, result.stderr)

    def test_a_failed_mount_is_not_taken_for_the_volume(self):
        # Otherwise the suites run on the disk underneath and pass.
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(["bash", "-c", 'source "$1"; mounted_as "$2" ext4', "test", str(SCRIPT),
                                     directory], capture_output=True, text=True, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("is not a ext4 mount", result.stderr)
        script = SCRIPT.read_text()
        self.assertEqual(script.count('mounted_as "$mnt"'), 3)

    def test_nightly_gates_the_verified_tier_and_reports_the_unverified_one(self):
        workflow = NIGHTLY.read_text()
        storage = job(workflow, "storage")
        self.assertIn("run: bash scripts/ci/storage-matrix.sh verified", storage)
        self.assertIn("run: bash scripts/ci/storage-matrix.sh faults", storage)
        self.assertNotIn("continue-on-error", storage)
        for tool in ("xfsprogs", "btrfs-progs", "exfatprogs"):
            self.assertIn(tool, storage)
        unverified = job(workflow, "storage-unverified")
        self.assertIn("run: bash scripts/ci/storage-matrix.sh unverified", unverified)
        self.assertRegex(unverified, r"(?m)^    continue-on-error: true$")
        for tool in ("nfs-kernel-server", "samba", "cifs-utils"):
            self.assertIn(tool, unverified)
        result = job(workflow, "result")
        self.assertRegex(result, r"(?m)^    needs: \[broad, fuzz, audit, optimized, storage\]$")
        self.assertIn("gate.py broad fuzz audit optimized storage", result)
        self.assertNotIn("pull_request", workflow)


if __name__ == "__main__":
    unittest.main()
