#!/usr/bin/env bash
# Live upgrade from the pinned stable release.
#
# The released binary named by the `stable` pin in scripts/ci/upgrade-pins.json
# syncs a bounded selection from the real library into fresh state with its
# own default config. The candidate then:
#   1. refuses that config before it writes any state,
#   2. dry-runs the upgrade without changing files or what the state records,
#   3. syncs, downloading exactly what the dry run counted and keeping every
#      file the released binary saved, byte for byte,
#   4. syncs twice more, downloading nothing and changing nothing,
#   5. passes `verify --checksums`.
# A stable release whose config has no version, such as v0.26.0, never saved
# edits by default, so the dry run must count at least one edit: choose live
# dates that include an edited photo.
#
# Heavy qualification runs the same upgrade offline against synthetic state;
# this phase runs it against iCloud. Set KEI_RELEASED_UPGRADE_ASSETS=DIR, with
# DIR/<tag>/ holding the archive and SHA256SUMS.txt, to skip the download.

set -euo pipefail

repo_root=$(git rev-parse --show-toplevel 2>/dev/null) || {
    echo "run_live_released_upgrade: not in a git repo" >&2
    exit 1
}
cd "$repo_root"

PROJECT_DIR="$repo_root"
# shellcheck disable=SC1091
source "$repo_root/tests/shell/lib.sh"

kei_require_env
kei_require_release_binary

candidate=$(kei_release_bin)
tmp_root="${TMPDIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/full-test/tmp}"
mkdir -p "$tmp_root"
work=$(mktemp -d "$tmp_root/kei-live-released-upgrade-XXXXX")
trap 'rm -rf "$work"' EXIT

# Fetch the stable pin's archive, check it against the pin and the release's
# SHA256SUMS.txt, and extract only its kei binary.
released="$work/kei-released"
pin_json="$work/pin.json"
python3 - "$repo_root" "$work" "$released" "$pin_json" "${KEI_RELEASED_UPGRADE_ASSETS:-}" <<'PY'
import importlib.util
import json
import pathlib
import subprocess
import sys

root, work, binary, pin_json, assets_root = sys.argv[1:]
spec = importlib.util.spec_from_file_location("qualify", f"{root}/scripts/qualify-released-upgrade.py")
qualify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(qualify)
pin = next(pin for pin in qualify.load_pins() if pin["role"] == "stable")
if assets_root:
    assets = pathlib.Path(assets_root) / pin["tag"]
else:
    assets = pathlib.Path(work) / "assets" / pin["tag"]
    qualify.download(pin, "rhoopr/kei", assets)
digest = qualify.verify_archive(pin, assets)
qualify.extract_binary(assets / pin["archive"], pathlib.Path(binary))
version = subprocess.check_output([binary, "--version"], text=True).strip()
if version != pin["version"]:
    sys.exit(f"{pin['tag']}: the binary reports {version!r}, the pin says {pin['version']!r}")
print(f"Released binary: {pin['tag']} sha256:{digest}; {version}")
pathlib.Path(pin_json).write_text(json.dumps(pin))
PY
pin_field() {
    python3 -c 'import json, sys; value = json.load(open(sys.argv[1]))[sys.argv[2]]; print("" if value is None else value)' "$pin_json" "$1"
}
released_tag=$(pin_field tag)
released_config_version=$(pin_field config_version)

data="$work/data"
photos="$work/photos"
mkdir -p "$photos"
# A copy of the test session, without state: the released binary creates its
# own state, and the candidate upgrades it. No listed state is seeded, so the
# candidate's first sync lists the library from the start, as an upgrade does.
kei_copy_session_without_state "$data"

write_config() {
    local path="$1" config_version="$2"
    {
        if [[ -n "$config_version" ]]; then
            echo "config_version = $config_version"
        fi
        echo "[auth]"
        printf 'username = %s\n' "$(kei_toml_string "$ICLOUD_USERNAME")"
        echo
        echo "[download]"
        printf 'directory = %s\n' "$(kei_toml_string "$photos")"
        echo
        kei_live_filters
    } >"$path"
}
released_config="$work/released.toml"
candidate_config="$work/candidate.toml"
write_config "$released_config" "$released_config_version"
write_config "$candidate_config" 2

run_and_show() {
    local name="$1"
    shift
    local out="$work/$name.out"
    local err="$work/$name.err"
    set +e
    KEI_DATA_DIR="$data" "$@" >"$out" 2>"$err"
    local rc=$?
    set -e
    echo "--- $name (exit $rc) stderr tail ---"
    tail -30 "$err"
    echo "--- $name stdout tail ---"
    tail -30 "$out"
    return "$rc"
}

# Every file under the download folder: relative path, size and SHA-256.
media_listing() {
    python3 - "$photos" "$1" <<'PY'
import hashlib
import json
import os
import pathlib
import sys

root, output = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2])
rows = {}
for path in sorted(root.rglob("*")):
    if path.is_file():
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        rows[os.fsencode(path.relative_to(root)).hex()] = [path.stat().st_size, digest]
output.write_text(json.dumps(rows, sort_keys=True))
PY
}

# Name of every state database in the data folder, with the SHA-256 of what it
# records: its schema and every row. A command that reads a state may fold
# SQLite's log into the file, so the bytes can differ. Each file is read from a
# copy, so this changes nothing in the data folder.
state_listing() {
    python3 - "$data" <<'PY'
import contextlib
import hashlib
import pathlib
import shutil
import sqlite3
import sys
import tempfile

for path in sorted(pathlib.Path(sys.argv[1]).glob("*.db")):
    with tempfile.TemporaryDirectory() as scratch:
        for suffix in ("", "-wal", "-journal"):
            companion = path.with_name(path.name + suffix)
            if companion.exists():
                shutil.copyfile(companion, pathlib.Path(scratch) / companion.name)
        digest = hashlib.sha256()
        with contextlib.closing(sqlite3.connect(pathlib.Path(scratch) / path.name)) as state:
            for pragma in ("user_version", "journal_mode"):
                digest.update(f"{pragma} {state.execute(f'PRAGMA {pragma}').fetchone()[0]}\n".encode())
            for line in state.iterdump():
                digest.update(f"{line}\n".encode())
    print(path.name, digest.hexdigest())
PY
}

# SQLite's own files beside the state databases.
state_companions() {
    (cd "$data" && find . -maxdepth 1 \( -name '*.db-wal' -o -name '*.db-shm' -o -name '*.db-journal' \) | LC_ALL=C sort)
}

# Fails when the step named $1 changed what the state records, or left SQLite
# files that were not there.
expect_state_unchanged() {
    [[ "$(state_listing)" == "$(cat "$work/released-state.txt")" ]] || {
        echo "run_live_released_upgrade: $1 changed the state" >&2
        exit 1
    }
    local added
    added=$(LC_ALL=C comm -13 "$work/released-companions.txt" <(state_companions))
    [[ -z "$added" ]] || {
        echo "run_live_released_upgrade: $1 left SQLite files in the data folder: $added" >&2
        exit 1
    }
}

# Sum of FIELD over the `Library synced` lines a sync logged to stderr.
synced_field() {
    local value
    value=$(kei_synced "$(cat "$work/$1.err")" "$2")
    if [[ -z "$value" ]]; then
        echo "run_live_released_upgrade: $1 logged no Library synced line with $2" >&2
        exit 1
    fi
    printf '%s' "$value"
}

echo "--- 1. $released_tag syncs into fresh state ---"
run_and_show released-sync "$released" sync --no-progress-bar --config "$released_config"
media_listing "$work/released-media.json"
released_files=$(python3 -c 'import json, sys; print(len(json.load(open(sys.argv[1]))))' "$work/released-media.json")
echo "released_files=$released_files"
if [[ "$released_files" -lt 1 ]]; then
    echo "run_live_released_upgrade: $released_tag saved no files; choose live dates with at least one photo" >&2
    exit 1
fi
state_companions >"$work/released-companions.txt"
state_listing >"$work/released-state.txt"
if [[ ! -s "$work/released-state.txt" ]]; then
    echo "run_live_released_upgrade: $released_tag left no state in its data folder" >&2
    exit 1
fi

if [[ -z "$released_config_version" ]]; then
    echo "--- 2. the candidate refuses the unversioned config before writing state ---"
    if run_and_show refused-config "$candidate" sync --dry-run --no-progress-bar --config "$released_config"; then
        echo "run_live_released_upgrade: the candidate accepted a config without config_version" >&2
        exit 1
    fi
    expect_state_unchanged "refusing the config"
fi

echo "--- 3. dry run of the upgrade ---"
run_and_show dry-run "$candidate" sync --dry-run --no-progress-bar --config "$candidate_config"
media_listing "$work/dry-run-media.json"
cmp -s "$work/released-media.json" "$work/dry-run-media.json" || {
    echo "run_live_released_upgrade: the dry run changed the download folder" >&2
    exit 1
}
expect_state_unchanged "the dry run"
dry_run_field() {
    python3 - "$work/dry-run.err" "$1" <<'PY'
import re
import sys

log, field = sys.argv[1:]
lines = [re.sub(r"\x1b\[[0-9;]*m", "", line) for line in open(log, encoding="utf-8", errors="replace")]
summary = [line for line in lines if "Dry run: no files or state were changed" in line]
if len(summary) != 1:
    sys.exit(f"expected one dry-run summary line, found {len(summary)}")
found = re.search(rf"\b{field}=(\d+)\b", summary[0])
if not found:
    sys.exit(f"the dry-run summary has no {field}")
print(found.group(1))
PY
}
would_download=$(dry_run_field would_download)
would_edits=$(dry_run_field edits)
echo "would_download=$would_download edits=$would_edits"
if [[ -z "$released_config_version" && "$would_edits" -lt 1 ]]; then
    echo "run_live_released_upgrade: the dry run counted no edits, so this run does not cover the first sync's edit downloads; choose live dates that include an edited photo" >&2
    exit 1
fi

echo "--- 4. first sync with the candidate ---"
run_and_show upgrade-sync "$candidate" sync --no-progress-bar --config "$candidate_config"
downloaded=$(synced_field upgrade-sync downloaded)
echo "downloaded=$downloaded"
if [[ "$downloaded" != "$would_download" ]]; then
    echo "run_live_released_upgrade: the dry run counted $would_download files, the sync downloaded $downloaded" >&2
    exit 1
fi
media_listing "$work/upgrade-media.json"
python3 - "$work/released-media.json" "$work/upgrade-media.json" <<'PY'
import json
import sys

before, after = (json.load(open(path)) for path in sys.argv[1:])
changed = [bytes.fromhex(path).decode(errors="replace") for path, row in before.items() if after.get(path) != row]
if changed:
    sys.exit(f"the upgrade changed or removed {len(changed)} files the released binary saved, such as {changed[:3]}")
print(f"kept={len(before)} new={len(after) - len(before)}")
PY

for repeat in 1 2; do
    echo "--- 5.$repeat repeat sync ---"
    run_and_show "repeat-$repeat" "$candidate" sync --no-progress-bar --config "$candidate_config"
    repeat_downloaded=$(synced_field "repeat-$repeat" downloaded)
    if [[ "$repeat_downloaded" != 0 ]]; then
        echo "run_live_released_upgrade: repeat sync $repeat downloaded $repeat_downloaded files" >&2
        exit 1
    fi
done
media_listing "$work/repeat-media.json"
cmp -s "$work/upgrade-media.json" "$work/repeat-media.json" || {
    echo "run_live_released_upgrade: a repeat sync changed the download folder" >&2
    exit 1
}

echo "--- 6. verify --checksums ---"
run_and_show verify "$candidate" verify --checksums --config "$candidate_config"

echo "released_upgrade_ok=1 tag=$released_tag kept=$released_files downloaded=$downloaded edits=$would_edits"
