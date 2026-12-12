#!/usr/bin/env bash
# Local-only release qualification. Hosted CI owns offline/platform validation.
set -euo pipefail
repo_root=$(git rev-parse --show-toplevel)
cd "$repo_root"
# Live provider checks sign in with real credentials. Require an explicit opt-in
# before any phase, rather than treating the recipe name as authorization.
[[ "${KEI_RELEASE_LOCAL_AUTHORIZED:-0}" == 1 ]] || {
    echo "local release checks run live provider tests with real credentials; set KEI_RELEASE_LOCAL_AUTHORIZED=1 to authorize them" >&2
    exit 64
}
[[ -z "$(git status --porcelain=v1 --untracked-files=all)" ]] || {
    echo "local release qualification requires a clean exact-commit checkout" >&2
    exit 1
}
export KEI_FULL_TEST_RUNS_DIR="${KEI_FULL_TEST_RUNS_DIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/local-release/test-runs}"
export KEI_FULLTEST_LOG_DIR="${KEI_FULLTEST_LOG_DIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/local-release/logs}"
export KEI_TEST_SCRATCH_DIR="${KEI_TEST_SCRATCH_DIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/local-release/shell}"
export TMPDIR="${KEI_FULL_TEST_TMPDIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/local-release/tmp}"
export TMP="$TMPDIR" TEMP="$TMPDIR"
mkdir -p "$TMPDIR" "$KEI_TEST_SCRATCH_DIR" "$KEI_FULLTEST_LOG_DIR"
scripts/full-test/begin_run.sh
# One listing of the library serves every live phase; it holds session
# material, so it goes when the run ends.
export KEI_LIVE_LISTED_STATE_DIR="$KEI_TEST_SCRATCH_DIR/listed-state-run"
# The listing is kept between runs without its session files and caught up
# from its saved position. Set KEI_LIVE_LISTING_CACHE_DIR= to list from the start.
export KEI_LIVE_LISTING_CACHE_DIR="${KEI_LIVE_LISTING_CACHE_DIR-${KEI_TEST_ROOT:-$HOME/kei-testing}/live-listing-cache}"
rm -rf "$KEI_LIVE_LISTED_STATE_DIR"
trap 'rm -f "$KEI_FULL_TEST_RUNS_DIR/.run-marker"; rm -rf "$KEI_LIVE_LISTED_STATE_DIR"' EXIT
if [[ -f .env ]]; then
    set -a
    # shellcheck disable=SC1091
    source .env
    set +a
fi
# Release qualification always selects the photos taken in the last 14 days. The
# date is fixed once, here, so every phase of the run selects the same photos, and it
# replaces any window set in the environment or .env. It is this computer's local date,
# the time zone kei compares capture dates in.
KEI_LIVE_SKIP_CREATED_BEFORE=$(python3 -c 'import datetime; print(datetime.datetime.now(datetime.UTC).astimezone().date() - datetime.timedelta(days=14))')
export KEI_LIVE_SKIP_CREATED_BEFORE
unset KEI_LIVE_SKIP_CREATED_AFTER
echo "Live checks use photos taken on or after $KEI_LIVE_SKIP_CREATED_BEFORE (the last 14 days)"
scripts/full-test/check_prereqs.sh
[[ ! -e "$KEI_FULL_TEST_RUNS_DIR/.live-skipped" ]] || {
    echo "local release prerequisites are unavailable; no qualification recorded" >&2
    exit 1
}
export ICLOUD_TEST_COOKIE_DIR="$repo_root/.test-cookies"
export KEI_DOCKER_IMAGE="${KEI_DOCKER_IMAGE:-kei:local-release}"
phase() { scripts/full-test/time_phase.sh "$@"; }
# These builds supply executables for live checks; no offline suite is replayed.
phase build_release -- cargo build --locked --release
phase build_live_container -- docker build -t "$KEI_DOCKER_IMAGE" .
phase --live live_listing -- scripts/full-test/build_live_listing.sh
phase --live live_provider -- just test live
scripts/full-test/run_shell_suites.sh
scripts/full-test/run_live_smokes.sh
phase --live live_import_rehearsal -- scripts/full-test/run_live_import_rehearsal.sh
# Upgrades a bounded selection that the pinned stable release saved from the
# real library; it lists the library from the start, as an upgrade does.
phase --live live_released_upgrade -- scripts/full-test/run_live_released_upgrade.sh
if [[ -n "${KEI_FULL_TEST_CROSS_ZONE_ALBUM:-}" ]]; then
    phase --live live_cross_zone_album -- scripts/full-test/run_cross_zone_album_hydration.sh
fi
python3 scripts/ci/local_release.py finalize --repo rhoopr/kei --sha "$(git rev-parse HEAD)" --report "$KEI_FULL_TEST_RUNS_DIR/qualified.json"
