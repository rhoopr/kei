#!/usr/bin/env python3
"""Upgrade from each released binary in scripts/ci/upgrade-pins.json.

For each pin: get the Linux x86_64 archive and the release's SHA256SUMS.txt,
check the archive against both the pin and the published checksums, extract
only the kei binary, and check its --version. Then the released binary
creates and checks its own state, and the candidate upgrades it, runs a first
cycle and two quiet repeats, inside a network-disabled Linux namespace
(tests/behavioral/released_upgrade.rs).

Use a disk-backed scratch directory outside /tmp. `--download` fetches the
assets with `gh release download`; `--assets DIR` reads DIR/<tag>/ instead.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PINS = ROOT / "scripts/ci/upgrade-pins.json"
TEST = "released_upgrade::released_binary_history_upgrades_and_repeats_quietly"
FIELDS = {"role", "tag", "archive", "sha256", "version", "state", "schema", "config_version"}


class QualificationError(Exception):
    pass


def load_pins(path: Path = PINS) -> list[dict]:
    releases = json.loads(path.read_text())["releases"]
    roles = [pin.get("role") for pin in releases]
    if sorted(roles) != ["beta", "stable"]:
        raise QualificationError(f"pins need one stable and one beta release, not {roles}")
    for pin in releases:
        if set(pin) != FIELDS:
            raise QualificationError(f"{pin.get('tag')}: pin fields must be {sorted(FIELDS)}")
        tag = pin["tag"]
        if not re.fullmatch(r"v\d+\.\d+\.\d+(?:-beta\.\d+)?", tag):
            raise QualificationError(f"{tag}: not a release tag")
        if ("-beta." in tag) != (pin["role"] == "beta"):
            raise QualificationError(f"{tag}: role {pin['role']} does not match the tag")
        if not re.fullmatch(r"[0-9a-f]{64}", pin["sha256"]):
            raise QualificationError(f"{tag}: sha256 must be the archive's 64-digit hex digest")
        if pin["version"] != f"kei {tag[1:]}":
            raise QualificationError(f"{tag}: version must be 'kei {tag[1:]}'")
        if pin["archive"] != "kei-linux-x86_64.tar.gz":
            raise QualificationError(f"{tag}: only the Linux x86_64 archive runs here")
        if pin["state"] not in {"legacy", "sync"} or not isinstance(pin["schema"], int):
            raise QualificationError(f"{tag}: state must be legacy or sync with an integer schema")
        if pin["config_version"] not in (None, 1, 2):
            raise QualificationError(f"{tag}: config_version must be null, 1 or 2")
    return releases


def verify_archive(pin: dict, assets: Path) -> str:
    """Return the archive digest after checking it against the pin and SHA256SUMS.txt."""
    archive = assets / pin["archive"]
    actual = hashlib.sha256(archive.read_bytes()).hexdigest()
    if actual != pin["sha256"]:
        raise QualificationError(f"{pin['tag']}: {pin['archive']} is sha256:{actual}, the pin says {pin['sha256']}")
    checksums = (assets / "SHA256SUMS.txt").read_text().splitlines()
    if not any(line.split() == [actual, pin["archive"]] for line in checksums):
        raise QualificationError(f"{pin['tag']}: SHA256SUMS.txt does not list {pin['archive']} at {actual}")
    return actual


def extract_binary(archive: Path, binary: Path) -> None:
    """Extract only the expected regular binary, never arbitrary archive paths."""
    with tarfile.open(archive) as release:
        members = [m for m in release.getmembers() if m.name in ("kei", "./kei") and m.isfile()]
        if len(members) != 1:
            raise QualificationError(f"{archive.name} must contain exactly one kei binary")
        with release.extractfile(members[0]) as stream:
            binary.write_bytes(stream.read())
    binary.chmod(0o700)


def passed_exactly_one(output: str) -> bool:
    """libtest exits 0 when a filter selects nothing; require the one test by name."""
    return (re.search(r"(?m)^test result: ok\. 1 passed; 0 failed;", output) is not None
            and re.search(rf"(?m)^test {re.escape(TEST)} \.\.\. ok$", output) is not None)


def outside_tmp(path: Path) -> bool:
    path = path.resolve()
    return path != Path("/tmp") and Path("/tmp") not in path.parents


def download(pin: dict, repo: str, assets: Path) -> None:
    assets.mkdir(parents=True, exist_ok=True)
    subprocess.run(["gh", "release", "download", pin["tag"], "--repo", repo, "--dir", str(assets),
                    "--clobber", "--pattern", pin["archive"], "--pattern", "SHA256SUMS.txt"], check=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--assets", type=Path, help="directory holding <tag>/<archive> and <tag>/SHA256SUMS.txt")
    source.add_argument("--download", action="store_true", help="download each pinned release with gh")
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", "rhoopr/kei"))
    parser.add_argument("--scratch", type=Path, required=True,
                        help="new or existing isolated disk-backed qualification directory")
    args = parser.parse_args()
    try:
        pins = load_pins()
    except QualificationError as error:
        parser.error(str(error))
    scratch = args.scratch.resolve()
    if not outside_tmp(scratch):
        parser.error("--scratch must be outside /tmp")
    scratch.mkdir(parents=True, exist_ok=True)
    temp = scratch / "tmp"
    temp.mkdir(exist_ok=True)
    env = dict(os.environ, TMPDIR=str(temp))
    # Require the caller's explicit disk-backed build cache, not a /tmp build.
    target = Path(env.get("CARGO_TARGET_DIR", scratch / "target")).resolve()
    if not outside_tmp(target):
        parser.error("CARGO_TARGET_DIR must be outside /tmp")
    env["CARGO_TARGET_DIR"] = str(target)

    binaries = []
    for pin in pins:
        assets = (scratch / "assets" if args.download else args.assets) / pin["tag"]
        if args.download:
            download(pin, args.repo, assets)
        try:
            digest = verify_archive(pin, assets)
            binary = scratch / f"kei-{pin['tag']}"
            extract_binary(assets / pin["archive"], binary)
        except (OSError, tarfile.TarError, QualificationError) as error:
            parser.error(str(error))
        output = subprocess.check_output(
            ["unshare", "-Urn", str(binary), "--version"], env={"PATH": os.defpath}, text=True
        ).strip()
        if output != pin["version"]:
            parser.error(f"{pin['tag']}: the binary reports {output!r}, the pin says {pin['version']!r}")
        print(f"Verified {pin['tag']} {pin['archive']}: sha256:{digest}; {output}", flush=True)
        binaries.append((pin, binary))

    # Dependencies and the test binary build with the network; the test runs without it.
    build = ["cargo", "test", "--locked", "--all-features", "--test", "behavioral", "--no-run"]
    subprocess.run(build, cwd=ROOT, env=env, check=True)
    results = []
    for pin, binary in binaries:
        command = ["unshare", "-Urn", "sh", "-ec", 'ip link set lo up; exec "$@"', "kei-upgrade",
                   "cargo", "test", "--offline", "--locked", "--all-features", "--test", "behavioral",
                   "--", "--ignored", "--exact", TEST, "--nocapture"]
        print(f"Network-disabled upgrade from {pin['tag']}:", " ".join(command), flush=True)
        result = subprocess.run(command, cwd=ROOT, text=True, capture_output=True, check=False, env={
            **env, "KEI_TEST_RELEASED_TAG": pin["tag"], "KEI_TEST_RELEASED_BINARY": str(binary)})
        sys.stdout.write(result.stdout)
        sys.stderr.write(result.stderr)
        results.append((pin, result.returncode == 0 and passed_exactly_one(result.stdout)))
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as report:
            report.write("## Released upgrade\n\n| Pin | Release | Result |\n|---|---|---|\n")
            for pin, ok in results:
                report.write(f"| {pin['role']} | `{pin['tag']}` | {'passed' if ok else 'failed'} |\n")
    failed = [pin["tag"] for pin, ok in results if not ok]
    if failed:
        sys.exit(f"released upgrade qualification failed for {', '.join(failed)}")


if __name__ == "__main__":
    main()
