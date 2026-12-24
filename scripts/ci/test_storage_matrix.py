"""The nightly storage matrix: its filesystem tiers, suites, faults and wiring."""

import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/ci/storage-matrix.sh"
NIGHTLY = ROOT / ".github/workflows/nightly.yml"
UNVERIFIED = ROOT / ".github/workflows/storage-unverified.yml"


def job(workflow: str, name: str) -> str:
    return re.search(rf"(?ms)^  {re.escape(name)}:\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow).group(1)


class StorageMatrixTests(unittest.TestCase):
    def test_filesystem_tiers_are_pinned(self):
        listed = subprocess.run(["bash", str(SCRIPT), "list"], capture_output=True, text=True, check=True).stdout
        tiers = dict(line.split(": ", 1) for line in listed.splitlines())
        verified, unverified = tiers["verified"].split(), tiers["unverified"].split()
        docs = (ROOT / "docs/storage.md").read_text()
        supported = re.search(r"\| Supported \| [^|]*? local filesystem of the machine running kei: ([^|.]*)\.", docs)[1]
        # Nothing tests ZFS; APFS and NTFS run in the macOS and Windows platform tests.
        elsewhere = {"ZFS", "APFS", "NTFS"}
        self.assertEqual({name.removesuffix("-casefold") for name in verified},
                         set(re.split(r", | or ", supported)) - elsewhere)
        self.assertIn("ext4-casefold", verified)
        by_hand = re.search(r"A CI job, run by hand, tests the download folder on ([^.]*)\.", docs)[1]
        self.assertEqual(set(unverified), {name.lower() for name in re.findall(r"\b(?=\w*[A-Z])\w+", by_hand)})
        row = re.search(r"\| Unverified \| ([^|]*)\|", docs)[1].lower()
        for name in unverified:
            self.assertRegex(row, rf"\b{name}\b")

    def test_the_unverified_tier_keeps_the_state_on_the_runners_disk(self):
        # kei does not support its data directory on a network share, so only
        # the download folder goes on the volume under test.
        script = SCRIPT.read_text()
        self.assertIn('vars+=(KEI_TEST_STATE_ROOT="$state")', script)
        self.assertIn('UNVERIFIED_SKIPS=(--skip sync_core::state::)', script)
        self.assertIn('state="$work/state-$fs"', script)
        self.assertIn('std::env::var_os("KEI_TEST_STATE_ROOT")', (ROOT / "src/sync_core/tests.rs").read_text())

    def test_runs_the_decided_suites(self):
        script = SCRIPT.read_text()
        suites = re.search(r"(?ms)^SUITES=\(\n(.*?)^\)", script).group(1).split()
        self.assertEqual(suites, ["download::file::publication::", "download::file::replacement",
                                  "download::file::move_aside::", "fs_util::", "sync_core::"])
        self.assertIn('require_tests "$log" "${SUITES[@]}"', script)
        # The shared zero-match guard wraps every run (#1048 decision 4.2).
        self.assertEqual(len(re.findall(r'scripts/require-tests\.sh "\$', script)), 2)

    def test_every_fault_is_an_ignored_linux_test(self):
        listed = subprocess.run(["bash", str(SCRIPT), "list"], capture_output=True, text=True, check=True).stdout
        faults = dict(line.split(": ", 1) for line in listed.splitlines())["faults"].split()
        self.assertEqual(len(faults), 4)
        source = (ROOT / "src/sync_core/tests/storage_faults.rs").read_text()
        for name in faults:
            with self.subTest(name=name):
                self.assertRegex(source, rf"#\[ignore = [^\]]*storage-matrix\.sh faults\"\]\nasync fn {name}\(\)")
        self.assertIn('#[cfg(target_os = "linux")]\nmod storage_faults;', (ROOT / "src/sync_core/tests.rs").read_text())
        for var in ("KEI_TEST_STORAGE_FULL", "KEI_TEST_STORAGE_PERMISSION", "KEI_TEST_STORAGE_UNMOUNT",
                    "KEI_TEST_STORAGE_DATA_FULL"):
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

    def test_every_volume_clears_the_free_space_floor(self):
        # Below MIN_FREE_BYTES every cycle stops before it writes, so the
        # suites would test the disk-space check, and a test waiting for a
        # download would wait forever.
        floor = int(re.search(r"const MIN_FREE_BYTES: u64 = ([\d_]+);",
                              (ROOT / "src/disk_space.rs").read_text()).group(1).replace("_", ""))
        script = SCRIPT.read_text()
        sizes = {name: int(re.search(rf"(?m)^{name}=(\d+)$", script).group(1))
                 for name in ("VOLUME_MIB", "FULL_VOLUME_MIB")}
        for name, mib in sizes.items():
            with self.subTest(name=name):
                # Leave a fifth for the filesystem's own overhead.
                self.assertGreaterEqual(mib << 20, floor * 6 // 5)
        calls = re.findall(r"mount_image (?:\"\$fs\"|ext4) (\S+) ", script)
        self.assertEqual(len(calls), 5)
        self.assertTrue(set(calls) <= {'"$VOLUME_MIB"', '"$FULL_VOLUME_MIB"', '"$DATA_VOLUME_MIB"'}, calls)
        # The full data folder's volume holds only the state file, with the
        # download folder on the runner's disk, so the floor does not apply.
        self.assertEqual(calls.count('"$DATA_VOLUME_MIB"'), 1)
        self.assertIn('mount_image ext4 "$DATA_VOLUME_MIB" "$work/mnt/data"\n'
                      '    KEI_TEST_STORAGE_DATA_FULL="$work/mnt/data"', script)

    def test_host_services_need_actions_or_an_explicit_opt_in(self):
        env = {k: v for k, v in os.environ.items() if k not in {"GITHUB_ACTIONS", "KEI_STORAGE_MATRIX_HOST_SERVICES"}}
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(["bash", str(SCRIPT), "unverified"], env={**env, "KEI_STORAGE_WORK": directory},
                                    capture_output=True, text=True, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("KEI_STORAGE_MATRIX_HOST_SERVICES=1", result.stderr)
        script = SCRIPT.read_text()
        # Whatever happens, the run puts the host back.
        self.assertIn("trap restore_host_services EXIT", script)
        restore = re.search(r"(?ms)^restore_host_services\(\) \{\n(.*?)^\}", script).group(1)
        for undo in ('sudo cp -a "$smb_conf_backup" /etc/samba/smb.conf', 'sudo smbpasswd -x "$smb_user_added"',
                     "sudo rm -f /etc/exports.d/kei-storage.exports", "sudo exportfs -ra"):
            self.assertIn(undo, restore)

    def test_restoring_host_services_undoes_only_what_the_run_changed(self):
        with tempfile.TemporaryDirectory() as directory:
            bin_dir, log = Path(directory) / "bin", Path(directory) / "sudo.log"
            bin_dir.mkdir()
            (bin_dir / "sudo").write_text(f'#!/bin/sh\necho "$*" >>{log}\n')
            (bin_dir / "mountpoint").write_text("#!/bin/sh\nexit 1\n")
            for tool in ("sudo", "mountpoint"):
                (bin_dir / tool).chmod(0o755)
            env = {**os.environ, "PATH": f"{bin_dir}:{os.environ['PATH']}", "KEI_STORAGE_WORK": directory}
            for flags, expected in [
                (":", []),
                ('nfs_export_added=1 smb_user_added=runner smb_conf_backup="$work/smb.conf.orig"', [
                    "rm -f /etc/exports.d/kei-storage.exports", "exportfs -ra", "smbpasswd -x runner",
                    f"cp -a {directory}/smb.conf.orig /etc/samba/smb.conf", "systemctl restart smbd"]),
            ]:
                log.unlink(missing_ok=True)
                with self.subTest(flags=flags):
                    subprocess.run(["bash", "-c", f'source "$1"; {flags}; restore_host_services', "test", str(SCRIPT)],
                                   env=env, check=True, capture_output=True)
                    self.assertEqual(log.read_text().splitlines() if log.exists() else [], expected)

    def test_nightly_gates_the_verified_tier_and_only_a_manual_run_tests_the_unverified_one(self):
        workflow = NIGHTLY.read_text()
        storage = job(workflow, "storage")
        self.assertIn("run: bash scripts/ci/storage-matrix.sh verified", storage)
        self.assertIn("run: bash scripts/ci/storage-matrix.sh faults", storage)
        self.assertNotIn("continue-on-error", storage)
        for tool in ("xfsprogs", "btrfs-progs"):
            self.assertIn(tool, storage)
        self.assertNotIn("storage-matrix.sh unverified", workflow)
        manual = UNVERIFIED.read_text()
        self.assertIn("on:\n  workflow_dispatch:\n\n", manual)
        self.assertNotRegex(manual, r"(?m)^\s*(schedule|push|pull_request\w*)\s*:")
        unverified = job(manual, "storage-unverified")
        self.assertIn("run: bash scripts/ci/storage-matrix.sh unverified", unverified)
        for tool in ("exfatprogs", "nfs-kernel-server", "samba", "cifs-utils"):
            self.assertIn(tool, unverified)
        result = job(workflow, "result")
        self.assertRegex(result, r"(?m)^    needs: \[fuzz, audit, udeps, optimized, packaging, upgrade, storage\]$")
        self.assertIn("gate.py fuzz audit udeps optimized packaging upgrade storage", result)
        self.assertNotIn("pull_request", workflow)


LOG = """\
running 3 tests
test fs_util::tests::ok_one ... ok
test sync_core::tests::replaces ... FAILED
test fs_util::tests::links ... FAILED

failures:

---- sync_core::tests::replaces stdout ----
2026-12-02T22:59:09.694116Z  INFO kei::sync_core::drain: Saving copies zone=PrimarySync downloaded=1
2026-12-02T22:59:09.767251Z  WARN kei::sync_core::drain: Download failed; it will be retried path=2023/IMG_0001.JPG error=Operation not permitted (os error 1)

thread 'sync_core::tests::replaces' (11041) panicked at src/sync_core/tests.rs:1298:5:
assertion `left == right` failed
  left: 0
 right: 1
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

---- fs_util::tests::links stdout ----

thread 'fs_util::tests::links' (11214) panicked at src/fs_util.rs:1627:9:
called `Result::unwrap()` on an `Err` value: Os { code: 95, kind: Unsupported, message: "Operation not supported" }


failures:
    fs_util::tests::links
    sync_core::tests::replaces

test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 9 filtered out; finished in 0.20s
"""


class StorageFailuresTests(unittest.TestCase):
    def setUp(self):
        sys.path.insert(0, str(ROOT / "scripts/ci"))
        import storage_failures
        self.module = storage_failures

    def test_every_failure_keeps_its_whole_panic_message_and_warnings(self):
        failures = self.module.failures(LOG)
        self.assertEqual(sorted(failures), ["fs_util::tests::links", "sync_core::tests::replaces"])
        self.assertEqual(failures["sync_core::tests::replaces"],
                         "assertion `left == right` failed | left: 0 | right: 1 (src/sync_core/tests.rs:1298:5)")
        summary = self.module.summary("exfat", LOG)
        self.assertIn("### exfat: 2 failed", summary)
        self.assertIn("  - WARN Download failed; it will be retried path=2023/IMG_0001.JPG "
                      "error=Operation not permitted (os error 1)", summary)
        self.assertIn('`fs_util::tests::links`: called `Result::unwrap()` on an `Err` value: Os { code: 95', summary)

    def test_a_log_without_a_failed_test_exits_1_so_the_script_shows_its_tail(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "log"
            for text, expected in [(LOG, 0), ("error: could not compile `kei`\n", 1)]:
                log.write_text(text)
                result = subprocess.run([sys.executable, str(ROOT / "scripts/ci/storage_failures.py"), "summary",
                                         "x", str(log)], capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, expected, result.stderr)
        script = SCRIPT.read_text()
        self.assertIn('python3 scripts/ci/storage_failures.py summary "$name" "$log"', script)
        self.assertIn("storage-unverified-logs", UNVERIFIED.read_text())

    def test_a_child_process_s_failure_is_not_the_parent_s(self):
        child = ("---- fs_util::tests::links stdout ----\n"
                 "test fs_util::tests::child_only ... FAILED\n"
                 "failures:\n    fs_util::tests::child_only\n\n")
        log = LOG.replace("---- fs_util::tests::links stdout ----\n", child)
        self.assertEqual(sorted(self.module.failures(log)), ["fs_util::tests::links", "sync_core::tests::replaces"])
        # Without the final list, as when the run stops, the FAILED lines count.
        stopped = LOG[:LOG.index("failures:\n    fs_util")]
        self.assertEqual(sorted(self.module.failures(stopped)),
                         ["fs_util::tests::links", "sync_core::tests::replaces"])

    def test_a_test_s_own_panic_wins_over_a_child_process_s(self):
        log = LOG.replace("---- fs_util::tests::links stdout ----\n",
                          "---- fs_util::tests::links stdout ----\n"
                          "thread 'sync_core::tests::replaces' (99) panicked at src/child.rs:1:1:\n"
                          "the child's message\n\n")
        self.assertIn("left: 0", self.module.failures(log)["sync_core::tests::replaces"])

    def baseline(self, **group):
        entry = {"volumes": ["exfat"], "kind": "storage", "message": "Operation not supported",
                 "why": "no links", "tests": ["fs_util::tests::links"]}
        entry.update(group)
        return {"expected": [entry]}

    def test_the_baseline_passes_only_an_exact_match(self):
        check = self.module.check
        both = self.baseline(tests=["fs_util::tests::links"])
        both["expected"].append({"volumes": ["exfat"], "kind": "storage", "message": "left: 0",
                                 "why": "count", "tests": ["sync_core::tests::replaces"]})
        self.assertEqual(check("exfat", LOG, both), [])
        # The list is per volume.
        self.assertEqual(len(check("smb", LOG, both)), 2)
        problems = check("exfat", LOG, self.baseline())
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith("new failure: `sync_core::tests::replaces`"), problems)
        problems = check("exfat", LOG, self.baseline(message="Operation not permitted",
                                                     tests=["fs_util::tests::links", "sync_core::tests::replaces"]))
        self.assertTrue(all(problem.startswith("fails differently") for problem in problems), problems)
        passing = self.baseline(tests=["fs_util::tests::links", "sync_core::tests::replaces",
                                       "fs_util::tests::ok_one", "fs_util::tests::renamed"])
        problems = check("exfat", LOG, passing)
        self.assertIn("now passes; remove it from the baseline: `fs_util::tests::ok_one`", problems)
        self.assertIn("did not run; renamed or removed? `fs_util::tests::renamed`", problems)
        self.assertEqual(check("exfat", "error: could not compile `kei`\n", self.baseline()),
                         ["the tests did not finish; see the log"])

    def test_every_baseline_group_says_why_and_a_bug_names_its_issue(self):
        import tomllib
        for group, error in [({"kind": "bug"}, "names its issue"), ({"kind": "flaky"}, "kind must be"),
                             ({"why": ""}, "needs why")]:
            with self.subTest(group=group), self.assertRaisesRegex(ValueError, error):
                self.module.expected(self.baseline(**group), "exfat")
        self.module.expected(self.baseline(kind="bug", issue=1), "exfat")
        baseline = tomllib.loads((ROOT / "scripts/ci/storage-baseline.toml").read_text())
        for volume in ("exfat", "nfs", "smb"):
            self.module.expected(baseline, volume)
        self.assertIn("BASELINE=scripts/ci/storage-baseline.toml", SCRIPT.read_text())
        self.assertIn('storage_failures.py check "$name" "$log" "$BASELINE"', SCRIPT.read_text())

    def test_the_probe_reports_every_column_and_leaves_nothing_behind(self):
        probe = ROOT / "scripts/ci/storage_probe.py"
        header = subprocess.run([sys.executable, str(probe), "header"], capture_output=True, text=True,
                                check=True).stdout.splitlines()
        with tempfile.TemporaryDirectory() as directory:
            row = subprocess.run([sys.executable, str(probe), "local", directory], capture_output=True, text=True,
                                 check=True).stdout.strip()
            self.assertEqual(os.listdir(directory), [])
        self.assertEqual(row.count("|"), header[0].count("|"), row)
        self.assertTrue(row.startswith("| local | "), row)
        self.assertIn('probe "$fs" "$mnt"', SCRIPT.read_text())


if __name__ == "__main__":
    unittest.main()
