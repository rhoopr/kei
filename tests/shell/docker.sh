#!/usr/bin/env bash
# Docker live integration tests.
#
# Exercises actual sync inside the kei container against live iCloud:
# volume mounts, healthcheck, watch-mode cycles + graceful SIGTERM,
# password-file auth, status flags inside the container.
#
# Requires KEI_DOCKER_IMAGE (default kei:latest) to be built locally
# (`just docker build`) or pulled.
#
# Usage: ./tests/shell/docker.sh

set -o pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck disable=SC1091
source "$SCRIPT_DIR/lib.sh"

kei_require_env
kei_require_release_binary
kei_preflight_selection || exit 1

IMAGE="$(kei_docker_image)"
USER_SLUG="$(kei_user_slug)"
kei_check_init

kei_suite_banner "DOCKER LIVE INTEGRATION"
echo "Image:    $IMAGE"
echo "Username: $ICLOUD_USERNAME"
echo ""

# ── Setup: copy the pre-authenticated session into a fresh config dir ───
DOCKER_CONFIG=$(mktemp -d "$(kei_tmp_base)/kei-docker-config-XXXXX")
DOCKER_PHOTOS=$(mktemp -d "$(kei_tmp_base)/kei-docker-photos-XXXXX")
docker_cleanup() {
    local exit_code=$?
    # Root-owned files can be left behind on bind mounts; hand ownership
    # back before removing scratch dirs so EXIT cleanup never flips the
    # suite result with Permission denied. On rootless Docker the invoking
    # user is container root, and its own IDs would map to other host users.
    local owner_ids
    owner_ids="$(id -u):$(id -g)"
    if grep -q 'name=rootless' < <(docker info --format '{{json .SecurityOptions}}' 2>/dev/null); then
        owner_ids=0:0
    fi
    docker run --rm -v "$DOCKER_CONFIG:/c" -v "$DOCKER_PHOTOS:/p" "$IMAGE" \
        chown -R "$owner_ids" /c /p >/dev/null 2>&1 || true
    chmod -R u+rwX "$DOCKER_CONFIG" "$DOCKER_PHOTOS" >/dev/null 2>&1 || true
    rm -rf "$DOCKER_CONFIG" "$DOCKER_PHOTOS" >/dev/null 2>&1 || true
    kei_drop_listed_state >/dev/null 2>&1 || true
    return "$exit_code"
}
trap docker_cleanup EXIT

kei_copy_session_without_state "$DOCKER_CONFIG"
# Start from the listed catalog so the container reads only recent changes.
kei_seed_listed_state "$DOCKER_CONFIG" || exit 1

# Lists every entry below the download folder with its size and modification
# time, so a check can show a run left the folder exactly as it was.
photos_snapshot() {
    python3 - "$DOCKER_PHOTOS" <<'PY'
import os
import sys

root = sys.argv[1]
for parent, dirs, files in os.walk(root):
    dirs.sort()
    for name in sorted(dirs + files):
        path = os.path.join(parent, name)
        info = os.lstat(path)
        if os.path.isdir(path):
            print(os.path.relpath(path, root), "dir")
        else:
            print(os.path.relpath(path, root), info.st_size, info.st_mtime_ns)
PY
}

sync_config="$(kei_write_sync_config "$DOCKER_CONFIG" "/photos")"
cp "$sync_config" "$DOCKER_CONFIG/config.toml"
{
    cat "$sync_config"
    echo ""
    echo "[watch]"
    echo "interval = 60"
} >"$DOCKER_CONFIG/watch-config.toml"

echo "--- 1. Docker sync (bounded primary library) ---"
docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e ICLOUD_PASSWORD \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    -v "$DOCKER_PHOTOS:/photos" \
    "$IMAGE" sync \
    --config /config/config.toml \
    --no-progress-bar \
    2>& \
    1
kei_check "sync exits successfully"

echo ""
echo "--- 2. Files downloaded ---"
FILE_COUNT=$(find "$DOCKER_PHOTOS" -type f 2>/dev/null | wc -l | tr -d ' ')
echo "  Files: $FILE_COUNT"
find "$DOCKER_PHOTOS" -type f 2>/dev/null | sort | while read -r f; do
    size=$(stat -f%z "$f" 2>/dev/null || stat -c%s "$f" 2>/dev/null)
    echo "    $f ($size bytes)"
done
[ "$FILE_COUNT" -ge 1 ]
kei_check "at least 1 file downloaded"

echo ""
echo "--- 3. All files non-empty ---"
EMPTY=0
while IFS= read -r -d '' f; do
    size=$(stat -f%z "$f" 2>/dev/null || stat -c%s "$f" 2>/dev/null)
    [ "$size" -eq 0 ] && EMPTY=$((EMPTY + 1))
done < <(find "$DOCKER_PHOTOS" -type f -print0 2>/dev/null)
[ "$EMPTY" -eq 0 ]
kei_check "no empty files (found $EMPTY empty)"

echo ""
echo "--- 4. health.json ---"
if [ -f "$DOCKER_CONFIG/health.json" ]; then
    cat "$DOCKER_CONFIG/health.json"
    echo ""
    CF=$(python3 -c "import json; d=json.load(open('$DOCKER_CONFIG/health.json')); print(d.get('consecutive_failures', -1))" 2>/dev/null)
    [ "$CF" = "0" ]
    kei_check "health.json consecutive_failures == 0"
else
    kei_check "health.json exists" 1
fi

echo ""
echo "--- 5. State database ---"
if [ -f "$DOCKER_CONFIG/${USER_SLUG}.sync.db" ]; then
    ASSET_COUNT=$(sqlite3 -readonly "$DOCKER_CONFIG/${USER_SLUG}.sync.db" "SELECT COUNT(*) FROM files WHERE state = 'done'" 2>/dev/null)
    echo "  Saved copies in DB: $ASSET_COUNT"
    [ "${ASSET_COUNT:-0}" -eq "$FILE_COUNT" ]
    kei_check "state DB records every downloaded file"
else
    kei_check "state database exists" 1
fi

echo ""
echo "--- 6. Idempotent re-sync (no new downloads) ---"
RESYNC_OUT=$(docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e ICLOUD_PASSWORD \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    -v "$DOCKER_PHOTOS:/photos" \
    "$IMAGE" sync \
    --config /config/config.toml \
    --no-progress-bar \
    --log-level info \
    2>&1)
RESYNC_EC=$?
echo "$RESYNC_OUT"
[ "$RESYNC_EC" -eq 0 ] && [ "$(kei_synced "$RESYNC_OUT" downloaded)" = "0" ]
kei_check "re-sync downloads 0 files"

echo ""
echo "--- 7. Dry run ---"
# The state records the copies test 1 saved in this folder, so the dry run
# must see it; an empty folder in its place looks unmounted and stops the run.
DRY_BEFORE=$(photos_snapshot)
DRY_OUT=$(docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e ICLOUD_PASSWORD \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    -v "$DOCKER_PHOTOS:/photos" \
    "$IMAGE" sync \
    --config /config/config.toml \
    --no-progress-bar \
    --dry-run \
    2>&1)
DRY_EC=$?
echo "$DRY_OUT" | tail -10
[ "$DRY_EC" -eq 0 ] && grep -q "Dry run: no files or state were changed" <<<"$DRY_OUT"
kei_check "dry run exits 0 and reports no changes (exit $DRY_EC)"
[ "$(photos_snapshot)" = "$DRY_BEFORE" ]
kei_check "dry run leaves the download folder unchanged"

echo ""
echo "--- 8. Password backend in container ---"
BACKEND=$(docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    "$IMAGE" password backend)
BACKEND_EC=$?
echo "  Backend: $BACKEND"
case "$BACKEND_EC:$BACKEND" in 0:keyring | 0:encrypted-file | 0:none) true ;; *) false ;; esac
kei_check "password backend names a credential backend (exit $BACKEND_EC)"

echo ""
echo "--- 9. List albums in container ---"
docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    "$IMAGE" list albums \
    2>&1 | grep -F "Library:" >/dev/null
kei_check "list-albums shows library output"

echo ""
echo "--- 10. Watch mode cycles + graceful SIGTERM ---"
WATCH_NAME="kei-docker-watch-$$"
docker run -d --name "$WATCH_NAME" \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e ICLOUD_PASSWORD \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    -v "$DOCKER_PHOTOS:/photos" \
    "$IMAGE" sync \
    --config /config/watch-config.toml \
    --no-progress-bar \
    --log-level info >/dev/null

# The image's health check runs every 60 seconds, so this covers two probes.
sleep 130
WATCH_HEALTH=$(docker inspect --format '{{.State.Health.Status}}' "$WATCH_NAME" 2>/dev/null)
docker stop --time 30 "$WATCH_NAME" >/dev/null 2>&1
LOGS=$(docker logs "$WATCH_NAME" 2>&1)
EXIT_CODE=$(docker inspect --format '{{.State.ExitCode}}' "$WATCH_NAME" 2>/dev/null)
docker rm "$WATCH_NAME" >/dev/null 2>&1

CYCLES=$(echo "$LOGS" | grep -c "Waiting before next cycle")
echo "  Watch cycles observed: $CYCLES"
echo "  Container exit code:   $EXIT_CODE"
[ "$CYCLES" -ge 2 ]
kei_check "watch drove >= 2 cycles (got $CYCLES)"
# 0 = normal, 130 = SIGINT, 143 = SIGTERM after handler.
case "$EXIT_CODE" in 0 | 130 | 143) true ;; *) false ;; esac
kei_check "container exited cleanly on SIGTERM (exit $EXIT_CODE)"
# A cycle that stops, such as on a folder that looks unmounted, still waits
# for the next one, so the cycle count alone does not show the cycles worked.
WATCH_CF=$(python3 -c "import json; print(json.load(open('$DOCKER_CONFIG/health.json')).get('consecutive_failures', -1))" 2>/dev/null)
[ "$WATCH_CF" = "0" ]
kei_check "watch cycles succeeded (consecutive_failures $WATCH_CF)"

echo ""
echo "--- 11. HEALTHCHECK probe ---"
# What Docker recorded from the image's own HEALTHCHECK while test 10 ran.
[ "$WATCH_HEALTH" = "healthy" ]
kei_check "watch container is healthy (status $WATCH_HEALTH)"

echo ""
echo "--- 12. Password-file (Docker secrets style) ---"
SECRETS_DIR=$(mktemp -d "$(kei_tmp_base)/kei-docker-secrets-XXXXX")
printf '%s' "$ICLOUD_PASSWORD" >"$SECRETS_DIR/icloud_password"
chmod 400 "$SECRETS_DIR/icloud_password"
PWFILE_OUT=$(docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    -v "$DOCKER_PHOTOS:/photos" \
    -v "$SECRETS_DIR:/run/secrets:ro" \
    "$IMAGE" sync \
    --config /config/config.toml \
    --password-file /run/secrets/icloud_password \
    --no-progress-bar \
    --dry-run \
    2>&1)
PWFILE_EC=$?
echo "$PWFILE_OUT" | tail -10
[ "$PWFILE_EC" -eq 0 ] && grep -q "Dry run: no files or state were changed" <<<"$PWFILE_OUT"
kei_check "password-file auth works in container (exit $PWFILE_EC)"
# That run may reuse the saved session and never open the file. A config
# folder without a session needs it, so a wrong path must stop kei.
mkdir "$SECRETS_DIR/config"
cp "$DOCKER_CONFIG/config.toml" "$SECRETS_DIR/config/"
NOFILE_OUT=$(docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e KEI_DATA_DIR=/config \
    -v "$SECRETS_DIR/config:/config" \
    -v "$DOCKER_PHOTOS:/photos" \
    "$IMAGE" sync \
    --config /config/config.toml \
    --password-file /run/secrets/missing_password \
    --no-progress-bar \
    --dry-run \
    2>&1)
NOFILE_EC=$?
echo "$NOFILE_OUT" | tail -10
[ "$NOFILE_EC" -ne 0 ] && grep -q "Could not read password file" <<<"$NOFILE_OUT"
kei_check "a missing password file stops a run without a session (exit $NOFILE_EC)"
rm -rf "$SECRETS_DIR"

echo ""
echo "--- 13. Offline Docker ownership and routing contracts ---"
KEI_DOCKER_IMAGE="$IMAGE" "$PROJECT_DIR/scripts/full-test/run_docker_puid_smoke.sh"
kei_check "offline Docker ownership and routing contracts" "$?"

echo ""
echo "--- 14. kei status --pending --failed --downloaded combined ---"
COMBINED_OUT=$(docker run --rm \
    -e ICLOUD_USERNAME="$ICLOUD_USERNAME" \
    -e KEI_DATA_DIR=/config \
    -v "$DOCKER_CONFIG:/config" \
    "$IMAGE" status \
    --pending --failed --downloaded \
    2>&1)
COMBINED_EC=$?
grep -q "Saved copies:" <<<"$COMBINED_OUT"
HAS_DOWNLOADED=$?
kei_check "--pending --failed --downloaded combined exits 0" "$COMBINED_EC"
kei_check "combined flags render Downloaded section" "$HAS_DOWNLOADED"

kei_check_summary "DOCKER RESULTS"
