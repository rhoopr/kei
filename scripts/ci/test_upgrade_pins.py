"""The released-upgrade pins and the checks the qualification applies to them."""

import copy
import hashlib
import importlib.util
import io
import json
import re
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("qualify", ROOT / "scripts/qualify-released-upgrade.py")
qualify = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(qualify)


def tarball(members):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as bundle:
        for name, data in members:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            bundle.addfile(info, io.BytesIO(data))
    return buffer.getvalue()


class UpgradePinTests(unittest.TestCase):
    def test_checked_in_pins_name_one_stable_one_beta_the_baseline_and_the_legacy_release(self):
        pins = qualify.load_pins()
        self.assertEqual(sorted(pin["role"] for pin in pins if pin["role"] != "schema"),
                         ["baseline", "beta", "legacy", "stable"])
        for pin in pins:
            self.assertRegex(pin["sha256"], r"^[0-9a-f]{64}$", pin["tag"])

    def test_the_baseline_stays_on_v0300_with_its_own_config(self):
        # Moving this pin drops the proof that a v0.30.0 config and state
        # still work. Change the tag here only with a changelog entry that
        # tells v0.30.0 users what to do: docs/dev/ci.md, "The v0.30.0 baseline".
        baseline = next(pin for pin in qualify.load_pins() if pin["role"] == "baseline")
        self.assertEqual(baseline["tag"], "v0.30.0")
        config = (ROOT / baseline["config_file"]).read_text()
        self.assertIn(f"config_version = {baseline['config_version']}\n", config)
        self.assertIn('directory = "@ROOT@/media"', config)

    def test_the_legacy_pin_stays_on_v0260(self):
        # v0.26.0 is the last release that kept its state in `<account>.db`.
        # Moving or removing this pin drops the upgrade from that file, run
        # with the released binary: docs/dev/ci.md, "The v0.26.0 legacy pin".
        legacy = next(pin for pin in qualify.load_pins() if pin["role"] == "legacy")
        self.assertEqual((legacy["tag"], legacy["state"]), ("v0.26.0", "legacy"))

    def test_the_stable_pin_may_be_the_baseline_release(self):
        good = json.loads(qualify.PINS.read_text())
        baseline = next(pin for pin in good["releases"] if pin["role"] == "baseline")
        for pin in good["releases"]:
            if pin["role"] == "stable":
                pin.update({**baseline, "role": "stable", "config_file": None})
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "pins.json"
            path.write_text(json.dumps(good))
            tags = [pin["tag"] for pin in qualify.load_pins(path) if pin["role"] != "schema"]
        self.assertEqual(tags.count(baseline["tag"]), 2)

    def test_every_checked_in_released_schema_has_a_pin(self):
        # The default gate seeds upgrade tests from these files; a release
        # binary must prove each one.
        files = {f"tests/data/{path.name}" for path in (ROOT / "tests/data").glob("released-*-schema.sql")}
        self.assertEqual({pin["schema_file"] for pin in qualify.load_pins()} - {None}, files)

    def test_malformed_pins_are_refused(self):
        good = json.loads(qualify.PINS.read_text())
        changes = [
            lambda pins: pins["releases"].pop(1),
            lambda pins: pins["releases"][0].update(sha256="TODO"),
            lambda pins: pins["releases"][0].update(version="kei 0.0.1"),
            lambda pins: pins["releases"][1].update(role="stable"),
            lambda pins: pins["releases"][0].update(state="other"),
            lambda pins: pins["releases"][3].update(state="sync"),
            lambda pins: pins["releases"].pop(3),
            lambda pins: pins["releases"][0].update(archive="kei-macos-aarch64.tar.gz"),
            lambda pins: pins["releases"][0].pop("schema"),
            lambda pins: pins["releases"][0].update(verified_label=None),
            lambda pins: pins["releases"][0].update(state="legacy-unowned"),
            lambda pins: pins["releases"][4].update(schema_file=None),
            lambda pins: pins["releases"][4].update(schema_file="tests/data/missing.sql"),
            lambda pins: pins["releases"][4].update(changed_label="CORRUPTED:"),
            lambda pins: pins["releases"][4].update(role="other"),
            lambda pins: pins["releases"].pop(2),
            lambda pins: pins["releases"][2].update(config_file=None),
            lambda pins: pins["releases"][2].update(config_file="tests/data/missing.toml"),
            lambda pins: pins["releases"][2].update(config_version=None),
            lambda pins: pins["releases"][2].update(tag="v0.30.0-rc.2", version="kei 0.30.0-rc.2"),
            lambda pins: pins["releases"][0].update(config_file="tests/data/baseline-v0300-config.toml"),
            lambda pins: pins["releases"].append(dict(pins["releases"][4])),
            lambda pins: pins["releases"][0].update(tag="v0.30.0-rc.1", version="kei 0.30.0-rc.1"),
            lambda pins: pins["releases"][1].update(tag="v0.30.0", version="kei 0.30.0"),
            lambda pins: pins["releases"][1].update(tag="v0.30.0-alpha.1", version="kei 0.30.0-alpha.1"),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "pins.json"
            for index, change in enumerate(changes):
                pins = copy.deepcopy(good)
                change(pins)
                path.write_text(json.dumps(pins))
                with self.subTest(change=index), self.assertRaises(qualify.QualificationError):
                    qualify.load_pins(path)

    def test_the_beta_pin_may_be_a_beta_or_a_release_candidate(self):
        good = json.loads(qualify.PINS.read_text())
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "pins.json"
            for tag in ("v0.30.0-beta.5", "v0.30.0-rc.2"):
                pins = copy.deepcopy(good)
                beta = next(pin for pin in pins["releases"] if pin["role"] == "beta")
                beta.update(tag=tag, version=f"kei {tag[1:]}")
                path.write_text(json.dumps(pins))
                with self.subTest(tag=tag):
                    self.assertIn(tag, [pin["tag"] for pin in qualify.load_pins(path)])

    def test_archive_must_match_the_pin_and_the_published_checksums(self):
        archive = tarball([("kei", b"binary")])
        digest = hashlib.sha256(archive).hexdigest()
        pin = {"tag": "v1.2.3", "archive": "kei-linux-x86_64.tar.gz", "sha256": digest}
        with tempfile.TemporaryDirectory() as directory:
            assets = Path(directory)
            (assets / pin["archive"]).write_bytes(archive)
            sums = assets / "SHA256SUMS.txt"
            sums.write_text(f"{digest}  {pin['archive']}\n")
            self.assertEqual(qualify.verify_archive(pin, assets), digest)
            for pinned, published in [("0" * 64, digest), (digest, "0" * 64)]:
                with self.subTest(pinned=pinned, published=published):
                    sums.write_text(f"{published}  {pin['archive']}\n")
                    with self.assertRaises(qualify.QualificationError):
                        qualify.verify_archive({**pin, "sha256": pinned}, assets)

    def test_only_the_single_kei_binary_is_extracted(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for members, ok in [
                ([("kei", b"one")], True),
                ([("./kei", b"one"), ("../escape", b"x")], True),
                ([("kei", b"one"), ("./kei", b"two")], False),
                ([("bin/kei", b"one")], False),
            ]:
                archive = root / "release.tar.gz"
                archive.write_bytes(tarball(members))
                binary = root / "kei-extracted"
                with self.subTest(members=[name for name, _ in members]):
                    if ok:
                        qualify.extract_binary(archive, binary)
                        self.assertEqual(binary.read_bytes(), b"one")
                    else:
                        with self.assertRaises(qualify.QualificationError):
                            qualify.extract_binary(archive, binary)
                self.assertFalse((root.parent / "escape").exists())

    def test_a_filter_that_selects_nothing_fails(self):
        ran = f"test {qualify.TEST} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored;"
        self.assertTrue(qualify.passed_exactly_one(ran))
        self.assertFalse(qualify.passed_exactly_one("test result: ok. 0 passed; 0 failed; 0 ignored;"))
        self.assertFalse(qualify.passed_exactly_one(ran.replace(qualify.TEST, "other::test")))

    def test_the_rust_test_reads_the_same_pins_and_tag(self):
        test = (ROOT / "tests/behavioral/released_upgrade.rs").read_text()
        self.assertIn('include_str!("../../scripts/ci/upgrade-pins.json")', test)
        self.assertIn(f"fn {qualify.TEST.rsplit('::', 1)[1]}()", test)
        script = (ROOT / "scripts/qualify-released-upgrade.py").read_text()
        for name in ("KEI_TEST_RELEASED_TAG", "KEI_TEST_RELEASED_ROLE", "KEI_TEST_RELEASED_BINARY"):
            self.assertIn(name, test)
            self.assertIn(name, script)

    def test_release_qualification_runs_and_requires_the_upgrade(self):
        workflow = (ROOT / ".github/workflows/qualification.yml").read_text()
        job = re.search(r"(?ms)^  upgrade:\n(.*?)(?=^  \w)", workflow).group(1)
        self.assertIn("python3 scripts/qualify-released-upgrade.py --download", job)
        self.assertIn("GH_TOKEN: ${{ github.token }}", job)
        gate = re.search(r"(?m)^\s+run: python3 scripts/ci/gate.py (.*)$", workflow).group(1).split()
        self.assertIn("upgrade", gate)
        self.assertRegex(workflow, r"(?m)^    needs: \[.*\bupgrade\b.*\]$")


if __name__ == "__main__":
    unittest.main()
