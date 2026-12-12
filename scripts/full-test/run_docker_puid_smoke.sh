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
if docker info --format '{{json .SecurityOptions}}' 2>/dev/null | grep -q 'name=rootless'; then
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
echo "$readonly_out" | grep -q 'warning: chown /photos failed'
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

echo "--- support export drops privileges without traversal or repair ---"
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
cat >"$work/forbidden-repair" <<'SH'
#!/bin/sh
echo forbidden-volume-initialization >&2
exit 93
SH
chmod 755 "$work/forbidden-repair"
export_run() {
    docker run --rm --network none --read-only --tmpfs /tmp \
        -e PUID="$export_uid" -e PGID="$export_gid" -e KEI_DATA_DIR=/config \
        -v "$export_config:/config:ro" -v "$export_photos:/photos:ro" \
        -v "$export_output:/output" \
        -v "$work/forbidden-repair:/usr/bin/find:ro" \
        -v "$work/forbidden-repair:/usr/bin/chown:ro" \
        "$image" "$@"
}
assert_no_export_repair() {
    if grep -Eq 'forbidden-volume-initialization|warning: chown' <<<"$1"; then
        echo "support export attempted volume traversal or repair" >&2
        exit 1
    fi
}
export_out=$(export_run --config /config/config.toml support-export --output /output/bundle.json 2>&1)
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
assert bundle["schema_version"] == 2
assert bundle["configuration"]["status"] == "available"
PYTHON
assert_no_export_repair "$export_out"
explicit_out=$(export_run /usr/local/bin/kei --config /config/config.toml support-export --output /output/explicit.json 2>&1)
test -f "$export_output/explicit.json"
assert_no_export_repair "$explicit_out"
for mode in missing-output help-flag help-command; do
    case "$mode" in
        missing-output) args=(support-export --output) ;;
        help-flag) args=(support-export --help) ;;
        help-command) args=(help support-export) ;;
    esac
    export_help=$(export_run "${args[@]}" 2>&1 || true)
    assert_no_export_repair "$export_help"
done
# This control proves the injected executable catches normal traversal.
normal_out=$(export_run --config /config/config.toml status 2>&1 || true)
grep -q 'warning: chown /config failed' <<<"$normal_out"

echo "--- invalid PUID rejected ---"
bad_out=$(docker run --rm \
    -e PUID=notanumber \
    -e PGID="$test_pgid" \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" id 2>&1 || true)
printf '%s\n' "$bad_out"
echo "$bad_out" | grep -q "PUID/PGID must be numeric"

echo "--- invalid PGID and photo policy rejected ---"
for assignment in PGID=notanumber KEI_CHOWN_PHOTOS=invalid; do
    invalid_out=$(docker run --rm -e PUID="$test_puid" -e PGID="$test_pgid" -e "$assignment" "$image" id 2>&1 || true)
    echo "$invalid_out" | grep -Eq 'must be numeric|must be 0 or 1'
done

echo "--- partial PUID/PGID rejected ---"
partial_out=$(docker run --rm \
    -e PUID="$test_puid" \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" id 2>&1 || true)
printf '%s\n' "$partial_out"
echo "$partial_out" | grep -q "must be set together"

pgid_only_out=$(docker run --rm -e PGID="$test_pgid" "$image" id 2>&1 || true)
echo "$pgid_only_out" | grep -q "must be set together"

echo "--- v0.20 Docker preflight: removed env config requires /config/config.toml ---"
prefail_out=$(docker run --rm \
    -e KEI_DOWNLOAD_DIR=/legacy/photos \
    -e KEI_ALBUM="Legacy Album" \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" sync --dry-run 2>&1 || true)
printf '%s\n' "$prefail_out"
echo "$prefail_out" | grep -q "no /config/config.toml was found, and sync settings now go in that file"
echo "$prefail_out" | grep -q "KEI_DOWNLOAD_DIR"
echo "$prefail_out" | grep -q "docs/v0.20-migration.md"

echo "--- v0.20 Docker preflight: --version bypasses removed env config check ---"
preflight_version_out=$(docker run --rm \
    -e KEI_DOWNLOAD_DIR=/legacy/photos \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" --version 2>&1)
printf '%s\n' "$preflight_version_out"
echo "$preflight_version_out" | grep -q "^kei "

echo "--- v0.20 Docker preflight: explicit non-default --config bypasses check ---"
custom_cfg_dir="$work/custom-config"
mkdir -p "$custom_cfg_dir"
cat >"$custom_cfg_dir/custom.toml" <<'TOML'
config_version = 2
[auth]
username = "docker-preflight@example.invalid"
TOML
preflight_custom_out=$(docker run --rm \
    -e KEI_DOWNLOAD_DIR=/legacy/photos \
    -v "$custom_cfg_dir:/tmp/cfg" \
    --entrypoint /usr/local/bin/entrypoint.sh \
    "$image" config show --config /tmp/cfg/custom.toml 2>&1)
printf '%s\n' "$preflight_custom_out"
echo "$preflight_custom_out" | grep -q "docker-preflight@example.invalid"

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
echo "$sub_out" | grep -q "No state database found"

sub_owner=$(stat -c %u "$work/sub-config" 2>/dev/null || echo "")
expected_sub_owner=$(host_ids "$test_puid" "$test_pgid" | cut -d: -f1)
if [[ "$sub_owner" != "$expected_sub_owner" ]]; then
    echo "run_docker_puid_smoke: expected /config owner $expected_sub_owner (container $test_puid), got $sub_owner" >&2
    exit 1
fi

echo "docker PUID smoke passed"
