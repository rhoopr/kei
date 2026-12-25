#!/usr/bin/env bash
# Phase 2.5 - Docker entrypoint PUID/PGID smoke.
#
# This is offline. It verifies the NAS-facing entrypoint behavior without
# touching iCloud: numeric PUID/PGID drop, volume chown, default root mode,
# and clear rejection for invalid env combinations.
#
# It also runs on rootless Docker, where a container's user and group IDs are
# not the host's: container root is the invoking user, and other IDs map to the
# user's subordinate range. Checks made inside a container are unchanged. Checks
# made on the host compare against the host IDs the container IDs map to, which
# on rootful Docker are the same IDs.

set -euo pipefail
# The fixtures need the usual permissions: a dropped user reads them through
# "other" bits whatever the caller's umask.
umask 022

repo_root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cd "$repo_root"

image="${KEI_DOCKER_IMAGE:-kei:dev}"
work="${TMPDIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/full-test/tmp}/docker-puid-smoke"
rm -rf "$work"
mkdir -p "$work/config" "$work/photos" "$work/sub-config" "$work/sub-photos" "$work/export-output"

test_puid="${KEI_DOCKER_TEST_PUID:-4321}"
test_pgid="${KEI_DOCKER_TEST_PGID:-4322}"

rootless=0
if grep -q 'name=rootless' < <(docker info --format '{{json .SecurityOptions}}' 2>/dev/null); then
    rootless=1
fi

# host_ids UID GID prints the host uid:gid that container UID:GID map to.
host_ids() {
    if [[ "$rootless" != 1 ]]; then
        printf '%s:%s' "$1" "$2"
        return
    fi
    local probe
    probe=$(mktemp -d "$work/id-probe.XXXXXX")
    docker run --rm -v "$probe:/p" "$image" sh -ec 'touch /p/f; chown "$1:$2" /p/f' sh "$1" "$2"
    stat -c %u:%g "$probe/f"
}

# The container IDs that own files as the invoking user, so cleanup can give
# the files back: the same IDs on rootful Docker, container root on rootless.
owner_ids="$(id -u):$(id -g)"
if [[ "$rootless" == 1 ]]; then
    owner_ids=0:0
    # A file whose group rootless Docker cannot map cannot be chowned in a
    # container. The caller's group may not be the one its Docker maps to
    # container root, so give the fixtures that group.
    chgrp -R "$(host_ids 0 0 | cut -d: -f2)" "$work"
fi

cleanup() {
    docker run --rm \
        -v "$work/config:/c" \
        -v "$work/photos:/p" \
        -v "$work/sub-config:/sc" \
        -v "$work/sub-photos:/sp" \
        -v "$work/export-output:/eo" \
        "$image" \
        chown -R "$owner_ids" /c /p /sc /sp /eo >/dev/null 2>&1 || true
    rm -rf "$work" 2>/dev/null || true
}
trap cleanup EXIT

echo "--- UID-only, GID-only, mixed and symlink ownership repair ---"
docker run --rm -v "$work/config:/config" -v "$work/photos:/photos" "$image" sh -ec '
    mkdir -p /config/nested /photos/nested
    touch "/config/nested/uid only" "/photos/nested/gid only" /photos/nested/mixed
    chown "0:$2" "/config/nested/uid only"
    chown "$1:0" "/photos/nested/gid only"
    chown 0:0 /photos/nested/mixed
    ln -s /etc/passwd /photos/nested/outside
' sh "$test_puid" "$test_pgid"

puid_run() {
    docker run --rm -e PUID="$test_puid" -e PGID="$test_pgid" \
        -v "$work/config:/config" -v "$work/photos:/photos" "$image" "$@"
}
# Expansion happens inside the container shell.
# shellcheck disable=SC2016
puid_run sh -ec '
    test "$(id -u):$(id -g)" = "$1:$2"
    for path in /config /config/nested "/config/nested/uid only" /photos /photos/nested "/photos/nested/gid only" /photos/nested/mixed /photos/nested/outside; do
        test "$(stat -c %u:%g "$path")" = "$1:$2"
    done
    test "$(stat -Lc %u:%g /photos/nested/outside)" = 0:0
    touch /config/created /photos/created
    test "$(stat -c %u:%g /photos/created)" = "$1:$2"
' sh "$test_puid" "$test_pgid"
# Expansion happens inside the container shell.
# shellcheck disable=SC2016
puid_run sh -ec 'test "$(id -u):$(id -g)" = "$1:$2"' sh "$test_puid" "$test_pgid"

echo "--- photo repair opt-out leaves all photo ownership intact ---"
docker run --rm -v "$work/photos:/photos" "$image" chown -hR 0:0 /photos
docker run --rm -e PUID="$test_puid" -e PGID="$test_pgid" -e KEI_CHOWN_PHOTOS=0 \
    -v "$work/config:/config" -v "$work/photos:/photos" "$image" sh -ec '
    test "$(id -u):$(id -g)" = "$1:$2"
    test "$(stat -c %u:%g /config)" = "$1:$2"
    test "$(stat -c %u:%g /photos)" = 0:0
    test "$(stat -c %u:%g /photos/nested/mixed)" = 0:0
' sh "$test_puid" "$test_pgid"

echo "--- read-only repair warns and still drops privileges ---"
readonly_out=$(docker run --rm -e PUID="$test_puid" -e PGID="$test_pgid" \
    -v "$work/photos:/photos:ro" "$image" id -u 2>&1)
grep -q 'warning: chown /photos failed' <<<"$readonly_out"
test "${readonly_out##*$'\n'}" = "$test_puid"

echo "--- explicit numeric root UID and non-root GID ---"
docker run --rm -e PUID=0 -e PGID="$test_pgid" "$image" sh -ec '
    test "$(id -u):$(id -g)" = "0:$1"
' sh "$test_pgid"

echo "--- allocator env default ---"
arena_out=$(docker run --rm \
    "$image" sh -c 'printf "%s" "${MALLOC_ARENA_MAX:-}"' 2>&1)
if [[ "$arena_out" != "2" ]]; then
    echo "run_docker_puid_smoke: expected MALLOC_ARENA_MAX=2, got '$arena_out'" >&2
    exit 1
fi

echo "--- default root mode ---"
root_out=$(docker run --rm \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" id -u 2>&1)
if [[ "$root_out" != "0" ]]; then
    echo "run_docker_puid_smoke: expected default uid 0, got $root_out" >&2
    exit 1
fi

echo "--- support export runs as PUID, keeps files and leaks nothing private ---"
export_config="$work/export-config"
export_photos="$work/export-photos"
export_output="$work/export-output"
mkdir -p "$export_config" "$export_photos" "$export_output"
# The export runs as the invoking user, so its bundle belongs to that user. On
# rootless Docker the invoking user is container root, which drops no
# privileges, so the export runs as the test IDs, which own the output folder.
export_uid=$(id -u)
export_gid=$(id -g)
if [[ "$rootless" == 1 ]]; then
    export_uid=$test_puid
    export_gid=$test_pgid
    docker run --rm -v "$export_output:/output" "$image" chown "$export_uid:$export_gid" /output
fi
cat >"$export_config/config.toml" <<'TOML'
config_version = 2
[auth]
username = "private-user@example.invalid"
password_command = "touch /output/private-command-ran"
[download]
directory = "/photos"
TOML
printf private-media >"$export_photos/private-photo.jpg"
docker run --rm --network none --read-only --tmpfs /tmp \
    -e PUID="$export_uid" -e PGID="$export_gid" -e KEI_DATA_DIR=/config \
    -v "$export_config:/config:ro" -v "$export_photos:/photos:ro" \
    -v "$export_output:/output" \
    "$image" --config /config/config.toml support-export --output /output/bundle.json
test -f "$export_output/bundle.json"
test ! -e "$export_output/private-command-ran"
test "$(stat -c %u:%g "$export_output/bundle.json")" = "$(host_ids "$export_uid" "$export_gid")"
test "$(stat -c %a "$export_output/bundle.json")" = 600
test "$(cat "$export_photos/private-photo.jpg")" = private-media
# The bundle is private to the user that wrote it. On rootless Docker that is a
# mapped user, so read it through a container, as container root.
bundle="$export_output/bundle.json"
if [[ "$rootless" == 1 ]]; then
    bundle="$work/bundle-read.json"
    docker run --rm -v "$export_output:/output:ro" "$image" cat /output/bundle.json >"$bundle"
fi
if grep -q 'private-' "$bundle"; then
    echo "support export leaked a private fixture value" >&2
    exit 1
fi
python3 - "$bundle" <<'PYTHON'
import json
import sys
with open(sys.argv[1], encoding="utf-8") as source:
    bundle = json.load(source)
assert bundle["schema_version"] == 3
assert bundle["configuration"]["status"] == "available"
PYTHON

echo "--- invalid PUID rejected ---"
bad_out=$(docker run --rm \
    -e PUID=notanumber \
    -e PGID="$test_pgid" \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" id 2>&1 || true)
printf '%s\n' "$bad_out"
grep -q "PUID/PGID must be numeric" <<<"$bad_out"

echo "--- invalid PGID and photo policy rejected ---"
for assignment in PGID=notanumber KEI_CHOWN_PHOTOS=invalid; do
    invalid_out=$(docker run --rm -e PUID="$test_puid" -e PGID="$test_pgid" -e "$assignment" "$image" id 2>&1 || true)
    grep -Eq 'must be numeric|must be 0 or 1' <<<"$invalid_out"
done

echo "--- partial PUID/PGID rejected ---"
partial_out=$(docker run --rm \
    -e PUID="$test_puid" \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" id 2>&1 || true)
printf '%s\n' "$partial_out"
grep -q "must be set together" <<<"$partial_out"

pgid_only_out=$(docker run --rm -e PGID="$test_pgid" "$image" id 2>&1 || true)
grep -q "must be set together" <<<"$pgid_only_out"

echo "--- removed sync variables without a config file: kei refuses and names them ---"
removed_status=0
removed_out=$(docker run --rm --network none \
    -e ICLOUD_USERNAME=docker-puid@example.invalid \
    -e KEI_DOWNLOAD_DIR=/legacy/photos \
    -e KEI_ALBUM="Legacy Album" \
    "$image" sync --dry-run 2>&1) || removed_status=$?
printf '%s\n' "$removed_out"
test "$removed_status" = 1
grep -q "KEI_DOWNLOAD_DIR, KEI_ALBUM" <<<"$removed_out"
grep -q "docs/v0.20-migration.md" <<<"$removed_out"

echo "--- kei subcommand under dropped uid ---"
sub_out=$(docker run --rm \
    -e ICLOUD_USERNAME=docker-puid@example.invalid \
    -e KEI_DATA_DIR=/config \
    -e PUID="$test_puid" \
    -e PGID="$test_pgid" \
    -v "$work/sub-config:/config" \
    -v "$work/sub-photos:/photos" \
    "$image" status --downloaded 2>&1)
printf '%s\n' "$sub_out" | tail -5
grep -q "No state database found" <<<"$sub_out"

sub_owner=$(stat -c %u "$work/sub-config" 2>/dev/null || echo "")
expected_sub_owner=$(host_ids "$test_puid" "$test_pgid" | cut -d: -f1)
if [[ "$sub_owner" != "$expected_sub_owner" ]]; then
    echo "run_docker_puid_smoke: expected /config owner $expected_sub_owner (container $test_puid), got $sub_owner" >&2
    exit 1
fi

echo "docker PUID smoke passed"
