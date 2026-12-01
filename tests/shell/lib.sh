# shellcheck shell=bash
# Shared helpers for kei's shell-native test scripts.
#
# Source this file after setting PROJECT_DIR (usually
# `PROJECT_DIR=$(cd "$(dirname "$0")/../.." && pwd)` in the caller).
# Loads .env for credentials and exposes helpers the three shell suites
# share: release-binary resolution, session preflight, scratch-dir
# allocation, a PASS/FAIL counter, and scoped lock cleanup.
#
# Environment variables (all optional unless noted):
#   ICLOUD_USERNAME             (required) Apple ID email
#   ICLOUD_PASSWORD             (required) Apple ID password
#   ICLOUD_TEST_COOKIE_DIR      pre-authenticated session dir (default: $PROJECT_DIR/.test-cookies)
#   KEI_DOCKER_IMAGE            docker image to test (default: kei:latest)
#   KEI_TEST_ROOT               root for everything these suites write (default: ~/kei-testing)
#   KEI_TEST_SCRATCH_DIR        base dir for per-suite scratch (default: $KEI_TEST_ROOT/shell-tests)

: "${PROJECT_DIR:?PROJECT_DIR must be set by the caller}"

# Load .env for credentials if the caller hasn't already.
if [ -z "${ICLOUD_USERNAME:-}" ] && [ -f "$PROJECT_DIR/.env" ]; then
    # shellcheck disable=SC1091
    source "$PROJECT_DIR/.env"
fi

kei_require_env() {
    kei_live_fixed_date >/dev/null || exit 1
    if [ -z "${ICLOUD_USERNAME:-}" ] || [ -z "${ICLOUD_PASSWORD:-}" ]; then
        echo "ABORT: ICLOUD_USERNAME and ICLOUD_PASSWORD must be set (via .env or environment)."
        exit 1
    fi
    # kei reads both from the environment, so the password never appears in
    # a command line.
    export ICLOUD_USERNAME ICLOUD_PASSWORD
}

# Match the exact account namespace. These suites generate com-realm configs;
# the optional realm argument also supports isolated codec checks.
kei_user_slug() {
    python3 - "${1:-com}" <<'PY'
import hashlib
import os
import sys

digest = hashlib.sha256(b"configured-account-v1")
for value in [sys.argv[1], os.environ["ICLOUD_USERNAME"]]:
    encoded = value.encode("utf-8")
    digest.update(str(len(encoded)).encode("ascii") + b":" + encoded)
print("account-v1-" + digest.hexdigest(), end="")
PY
}

kei_cookie_dir() {
    if [ -n "${ICLOUD_TEST_COOKIE_DIR:-}" ]; then
        case "$ICLOUD_TEST_COOKIE_DIR" in
            \~/*) printf '%s/%s' "$HOME" "${ICLOUD_TEST_COOKIE_DIR#\~/}" ;;
            *) printf '%s' "$ICLOUD_TEST_COOKIE_DIR" ;;
        esac
    else
        printf '%s/.test-cookies' "$PROJECT_DIR"
    fi
}

kei_copy_session_without_state() {
    local dest="${1:?destination dir required}"
    local cookies
    cookies="$(kei_cookie_dir)"
    mkdir -p "$dest"
    cp "$cookies/"* "$dest/" 2>/dev/null || true
    cp "$cookies/".* "$dest/" 2>/dev/null || true
    rm -f "$dest/"*.lock "$dest/.lock" "$dest/"*.db "$dest/"*.db-wal "$dest/"*.db-shm \
        "$dest/"*.db-journal "$dest/health.json" 2>/dev/null || true
}

# The account's sync state in the session dir that kei_cookie_dir names.
kei_db_path() {
    printf '%s/%s.sync.db' "$(kei_cookie_dir)" "$(kei_user_slug)"
}

# A catalog of the whole primary library with nothing selected, built once by
# kei_preflight_selection. A first sync lists the library from the start
# (about six minutes on a 40k-record account); seeding a data dir from this
# state makes its first sync read only the changes since.
#
# The release orchestrators set KEI_LIVE_LISTED_STATE_DIR so every live phase
# of one run, Rust and shell, shares one listing and one selection check.
# Without it, each script builds its own and removes it with
# kei_drop_listed_state.
kei_listed_state_dir() {
    if [ -n "${KEI_LIVE_LISTED_STATE_DIR:-}" ]; then
        printf '%s' "$KEI_LIVE_LISTED_STATE_DIR"
    else
        printf '%s/listed-state-%s' "$(kei_scratch_base)" "$$"
    fi
}

# Remove this script's own listing. A shared listing belongs to the run that
# set KEI_LIVE_LISTED_STATE_DIR, which removes it.
kei_drop_listed_state() {
    if [ -z "${KEI_LIVE_LISTED_STATE_DIR:-}" ]; then
        rm -rf "$(kei_listed_state_dir)"
    fi
}

# Copy the listed state into DEST, which must hold no state yet. Its download
# folder is forgotten, so the first sync records DEST's own folder.
kei_seed_listed_state() {
    local dest="${1:?destination dir required}"
    local source
    source="$(kei_listed_state_dir)/$(kei_user_slug).sync.db"
    if [ ! -f "$source" ]; then
        echo "ABORT: no listed state; run kei_preflight_selection first" >&2
        return 1
    fi
    python3 - "$source" "$dest/$(kei_user_slug).sync.db" <<'PY'
import sqlite3
import sys

source, target = sys.argv[1:]
with sqlite3.connect(f"file:{source}?mode=ro", uri=True) as src, sqlite3.connect(target) as dst:
    src.backup(dst)
    dst.execute("DELETE FROM kv WHERE key = 'download_directory'")
PY
}

kei_live_filters() {
    local bounds
    bounds=$(kei_live_date_filters) || return 1
    cat "$PROJECT_DIR/tests/data/live-selection.toml"
    printf '%s\n' "$bounds"
}

kei_live_date_filters() {
    local bound
    bound=$(kei_live_fixed_date) || return 1
    printf 'skip_created_before = "%s"\n' "$bound"
    if [[ ${KEI_LIVE_SKIP_CREATED_AFTER+x} ]]; then
        printf 'skip_created_after = "%s"\n' "$KEI_LIVE_SKIP_CREATED_AFTER"
    fi
}

kei_live_fixed_date() {
    python3 - "${KEI_LIVE_SKIP_CREATED_BEFORE:-}" "${KEI_LIVE_SKIP_CREATED_AFTER-}" "${KEI_LIVE_SKIP_CREATED_AFTER+x}" <<'PY'
import datetime
import sys
before, after, has_after = sys.argv[1:]
for key, value in [("BEFORE", before)] + ([("AFTER", after)] if has_after else []):
    try:
        assert len(value) == 10 and datetime.date.fromisoformat(value).isoformat() == value
    except (AssertionError, ValueError):
        sys.exit(f"Set KEI_LIVE_SKIP_CREATED_{key} to an explicit fixed YYYY-MM-DD before live tests")
if has_after and before > after:
    sys.exit("live fixed lower date must not be after the upper date")
print(before)
PY
}

# A listing kept between runs, so a run catches up from its saved position
# instead of listing the whole library from the start, which takes minutes on
# a large library. The release orchestrators set
# KEI_LIVE_LISTING_CACHE_DIR; unset or empty lists from the start every time.
#
# Only the account's state database is kept, never the session files beside
# it. It is named for the account, so another Apple ID never reads it.
kei_listing_cache_file() {
    [ -n "${KEI_LIVE_LISTING_CACHE_DIR:-}" ] || return 0
    printf '%s/%s.sync.db' "$KEI_LIVE_LISTING_CACHE_DIR" "$(kei_user_slug)"
}

# The state schema the checked-out build writes. The release binary is built
# from this checkout, so its source is the authority.
kei_state_schema_version() {
    sed -n 's/^pub(crate) const SCHEMA_VERSION: i64 = \([0-9][0-9]*\);$/\1/p' \
        "$PROJECT_DIR/src/sync_core/state.rs"
}

# Whether a kept listing can be caught up by this build: same schema version
# and a database that passes SQLite's quick check.
kei_listing_cache_usable() {
    local cache="$1" schema
    schema=$(kei_state_schema_version)
    if [ -z "$schema" ]; then
        echo "Live listing: cannot read SCHEMA_VERSION from src/sync_core/state.rs; not using the kept listing" >&2
        return 1
    fi
    python3 - "$cache" "$schema" <<'PY'
import sqlite3
import sys

cache, schema = sys.argv[1], int(sys.argv[2])
try:
    with sqlite3.connect(f"file:{cache}?mode=ro", uri=True) as conn:
        version = conn.execute("PRAGMA user_version").fetchone()[0]
        healthy = conn.execute("PRAGMA quick_check").fetchone()[0] == "ok"
except sqlite3.Error as error:
    sys.exit(f"Live listing: the kept listing is unreadable ({error}); listing from the start")
if version != schema:
    sys.exit(f"Live listing: the kept listing has schema {version}, this build writes {schema}; listing from the start")
if not healthy:
    sys.exit("Live listing: the kept listing failed SQLite's quick check; listing from the start")
PY
}

# Copy SOURCE's state database to TARGET with SQLite's backup API, which reads
# a consistent copy even while a write-ahead log is beside it.
kei_copy_state_db() {
    python3 - "$1" "$2" <<'PY'
import sqlite3
import sys

source, target = sys.argv[1:]
with sqlite3.connect(f"file:{source}?mode=ro", uri=True) as src, sqlite3.connect(target) as dst:
    src.backup(dst)
PY
}

# Keep DATA's listing for the next run: write a private copy beside the kept
# one, then rename it into place, so a reader never sees half a database.
kei_keep_listing() {
    local data="$1" cache="$2" partial
    partial="$cache.partial-$$"
    rm -f "$partial"
    if ! (umask 077 && kei_copy_state_db "$data/$(kei_user_slug).sync.db" "$partial"); then
        rm -f "$partial"
        echo "Live listing: could not keep the listing for the next run" >&2
        return 0
    fi
    chmod 600 "$partial"
    mv -f "$partial" "$cache"
}

# Sync with a selection that matches no photo, so kei records the whole
# primary library and downloads nothing. With a kept listing it reads only the
# changes since that listing; without one, or when the kept one cannot be
# caught up, it lists from the start. A good listing is kept for next time.
kei_list_library() (
    local data="$1" slug cache cache_dir media config
    slug=$(kei_user_slug)
    cache=$(kei_listing_cache_file)
    media="$data/media"
    if [ -n "$cache" ]; then
        cache_dir=$(dirname "$cache")
        # A new directory is private; an existing one keeps its mode, since
        # the kept file is private on its own.
        if ! (umask 077 && mkdir -p "$cache_dir"); then
            return 1
        fi
        # One run at a time reads and replaces the kept listing. A listing
        # takes minutes, so an hour's wait means the other run is stuck.
        exec 8>"$cache_dir/.lock"
        if ! flock -w 3600 8; then
            echo "Live listing: another run has held $cache_dir/.lock for an hour" >&2
            return 1
        fi
        # A copy an interrupted run left half written is never used.
        rm -f -- "$cache".partial-*
        # The planning fingerprint covers the download folder, so every
        # listing that is kept uses the same one. Nothing is downloaded to it.
        media="$cache_dir/media"
    fi
    config="$data/listing.toml"
    {
        echo "config_version = 2"
        echo "[download]"
        printf 'directory = %s\n' "$(kei_toml_string "$media")"
        echo "[filters]"
        echo 'albums = ["none"]'
        echo "unfiled = true"
        echo 'libraries = ["primary"]'
        echo 'skip_created_before = "2999-01-01"'
        echo 'skip_created_after = "2999-01-01"'
    } >"$config"
    if [ -n "$cache" ] && [ -f "$cache" ] && kei_listing_cache_usable "$cache"; then
        local age now
        now=$(date +%s)
        age=$(((now - $(stat -c %Y "$cache")) / 3600))
        if kei_copy_state_db "$cache" "$data/$slug.sync.db" &&
            KEI_DATA_DIR="$data" "$(kei_release_bin)" sync --config "$config" --no-progress-bar >"$data/listing.log" 2>&1; then
            echo "Live listing: caught up the listing kept ${age}h ago" >&2
            kei_keep_listing "$data" "$cache"
            return 0
        fi
        # Listing from the start would only press a rate-limited iCloud
        # harder. Keep the kept listing for the next run and stop here.
        if grep -Eq '503 Service (Temporarily )?Unavailable' "$data/listing.log" 2>/dev/null; then
            echo "Live listing: iCloud answered 503 while catching up; the kept listing stays for the next run" >&2
            return 1
        fi
        echo "Live listing: the kept listing could not be caught up; listing from the start" >&2
        tail -5 "$data/listing.log" >&2 2>/dev/null || true
        # The kept listing is replaced only once a listing from the start
        # succeeds, so a failure that also stops that listing loses nothing.
        rm -f "$data/$slug.sync.db" "$data/$slug.sync.db-wal" "$data/$slug.sync.db-shm"
    fi
    if ! KEI_DATA_DIR="$data" "$(kei_release_bin)" sync --config "$config" --no-progress-bar >"$data/listing.log" 2>&1; then
        return 1
    fi
    echo "Live listing: listed the library from the start" >&2
    if [ -n "$cache" ]; then
        kei_keep_listing "$data" "$cache"
    fi
)

# List the whole primary library once into kei_listed_state_dir, selecting
# nothing, then fail before account-dependent suites if the bounded selection
# is empty. Downloads nothing. Writes no shared state, apart from the kept
# listing when KEI_LIVE_LISTING_CACHE_DIR is set (see kei_list_library).
#
# A passed check is recorded beside the listing (selection.toml holds the
# filters it checked), so later callers with the same selection skip the
# second sync. Suites that add their own filter fragments always check.
kei_preflight_selection() (
    kei_live_fixed_date >/dev/null || exit 1
    local listed partial work config output count selection
    listed="$(kei_listed_state_dir)"
    selection=$(kei_live_filters) || exit 1
    if [ ! -f "$listed/$(kei_user_slug).sync.db" ]; then
        # Build beside the final path and move it into place, so an
        # interrupted listing never looks finished to the next caller.
        partial="$listed.partial-$$"
        rm -rf "$listed" "$partial"
        kei_copy_session_without_state "$partial"
        if ! kei_list_library "$partial"; then
            echo "ABORT: listing the primary library failed" >&2
            tail -20 "$partial/listing.log" >&2
            rm -rf "$partial"
            exit 1
        fi
        mv "$partial" "$listed"
    fi
    if [ -z "${KEI_SYNC_DOWNLOAD_TOML:-}${KEI_SYNC_FILTERS_TOML:-}${KEI_SYNC_PHOTOS_TOML:-}" ] &&
        [ -f "$listed/selection.toml" ] && [ -f "$listed/eligible-count" ] &&
        [ "$(cat "$listed/selection.toml")" = "$selection" ]; then
        echo "Live selection: primary library, albums=none, unfiled=true; eligible filenames=$(cat "$listed/eligible-count") (checked earlier this run)" >&2
        exit 0
    fi
    work=$(mktemp -d "$(kei_tmp_base)/kei-live-selection-XXXXXX") || exit 1
    trap 'rm -rf "$work"' EXIT
    kei_copy_session_without_state "$work/data"
    kei_seed_listed_state "$work/data" || exit 1
    config=$(kei_write_sync_config "$work/data" "$work/media")
    if ! output=$(KEI_DATA_DIR="$work/data" "$(kei_release_bin)" sync --config "$config" --only-print-filenames --no-progress-bar); then
        echo "ABORT: bounded primary-library selection failed" >&2
        exit 1
    fi
    count=$(printf '%s\n' "$output" | awk 'NF { count++ } END { print count+0 }')
    echo "Live selection: primary library, albums=none, unfiled=true; eligible filenames=$count" >&2
    if [ "$count" -eq 0 ]; then
        echo "ABORT: empty bounded live selection. Select a fixed date range containing at least one eligible asset. Selection:" >&2
        kei_live_filters >&2
        exit 1
    fi
    if [ -z "${KEI_SYNC_DOWNLOAD_TOML:-}${KEI_SYNC_FILTERS_TOML:-}${KEI_SYNC_PHOTOS_TOML:-}" ]; then
        # The count first: selection.toml marks the check as passed.
        printf '%s\n' "$count" >"$listed/eligible-count"
        printf '%s\n' "$selection" >"$listed/selection.toml"
    fi
)

# Value of FIELD summed over the `Library synced` lines in sync OUTPUT, such
# as `downloaded` or `pages`. Prints nothing when no line has the field.
kei_synced() {
    local output="$1" field="$2"
    # shellcheck disable=SC2001
    sed 's/\x1b\[[0-9;]*m//g' <<<"$output" | awk -v field="$field" '
        /Library synced/ {
            for (i = 1; i <= NF; i++) {
                if (index($i, field "=") == 1) {
                    total += substr($i, length(field) + 2)
                    seen = 1
                }
            }
        }
        END { if (seen) print total }'
}

kei_toml_string() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    printf '"%s"' "$s"
}

kei_append_toml_fragment() {
    local fragment="$1"
    if [ -z "$fragment" ]; then
        return
    fi
    printf '%s' "$fragment"
    case "$fragment" in
        *$'\n') ;;
        *) echo ;;
    esac
}

kei_write_sync_config() {
    kei_live_fixed_date >/dev/null || return 1
    local data_dir="${1:?data dir required}"
    local download_dir="${2:?download dir required}"
    local download_extra="${KEI_SYNC_DOWNLOAD_TOML:-}"
    local filters_extra="${KEI_SYNC_FILTERS_TOML:-}"
    local photos_extra="${KEI_SYNC_PHOTOS_TOML:-}"
    local config="$data_dir/.kei-shell-sync-$$.toml"
    mkdir -p "$data_dir"
    {
        echo "config_version = 2"
        echo "[download]"
        printf 'directory = %s\n' "$(kei_toml_string "$download_dir")"
        kei_append_toml_fragment "$download_extra"
        kei_live_filters
        kei_append_toml_fragment "$filters_extra"
        if [ -n "$photos_extra" ]; then
            echo "[photos]"
            kei_append_toml_fragment "$photos_extra"
        fi
    } >"$config"
    printf '%s' "$config"
}

kei_docker_image() {
    printf '%s' "${KEI_DOCKER_IMAGE:-kei:latest}"
}

# Root for everything the live harness writes: run records, logs, scratch
# state and downloads. Outside the repo checkout, and outside /tmp, which is
# often a small tmpfs that live downloads and Docker mounts can fill.
kei_test_root() {
    printf '%s' "${KEI_TEST_ROOT:-$HOME/kei-testing}"
}

# Parent for mktemp work dirs: TMPDIR when the orchestrator set one, else
# under kei_test_root.
kei_tmp_base() {
    local dir="${TMPDIR:-$(kei_test_root)/tmp}"
    mkdir -p "$dir"
    printf '%s' "$dir"
}

# Base dir for per-suite scratch output, so parallel suite invocations don't
# collide through repo-local paths.
kei_scratch_base() {
    if [ -n "${KEI_TEST_SCRATCH_DIR:-}" ]; then
        printf '%s' "$KEI_TEST_SCRATCH_DIR"
    else
        printf '%s/shell-tests' "$(kei_test_root)"
    fi
}

# Allocate a suite-specific scratch directory. Usage:
#   DIR=$(kei_scratch_dir concurrency/resume)
#   # ... use $DIR ...
#   rm -rf "$DIR"
kei_scratch_dir() {
    local suite="${1:?kei_scratch_dir: suite name required}"
    local dir
    dir="$(kei_scratch_base)/$suite-$$"
    mkdir -p "$dir"
    printf '%s' "$dir"
}

kei_release_bin() {
    printf '%s/release/kei' "$("$PROJECT_DIR/scripts/full-test/cargo_target_dir.sh")"
}

# Build if missing or older than Cargo.toml/Cargo.lock. The stat short-
# circuit skips cargo's own freshness check (a warm but noop cargo call
# is ~300-500ms) on the common up-to-date path.
kei_require_release_binary() {
    kei_live_fixed_date >/dev/null || return 1
    local bin
    bin="$(kei_release_bin)"
    local needs_build=0
    if [ ! -x "$bin" ]; then
        needs_build=1
    elif [ "$PROJECT_DIR/Cargo.toml" -nt "$bin" ] || [ "$PROJECT_DIR/Cargo.lock" -nt "$bin" ]; then
        needs_build=1
    fi
    if [ "$needs_build" -eq 1 ]; then
        echo "Building release binary (required by shell suites)..."
        (cd "$PROJECT_DIR" && cargo build --release) || {
            echo "ABORT: cargo build --release failed"
            exit 1
        }
    fi
}

# Validate the pre-authenticated session. Increments the PASS counter on
# success so callers don't reach into `_KEI_PASS`; exits the script on a
# bad session so we don't cascade 12 subsequent sync failures.
kei_preflight_session() {
    kei_live_fixed_date >/dev/null || exit 1
    local bin cookies out
    bin="$(kei_release_bin)"
    cookies="$(kei_cookie_dir)"
    out=$(KEI_DATA_DIR="$cookies" "$bin" login \
        --password "$ICLOUD_PASSWORD" 2>&1)
    if echo "$out" | grep -q "Authentication completed\|Session OK\|already authenticated"; then
        kei_check "session valid" 0
        kei_preflight_selection || exit 1
        return 0
    fi
    echo "  ABORT: session invalid or rate-limited"
    echo "$out" | tail -3
    echo "  Re-authenticate: KEI_DATA_DIR=$cookies cargo run --release -- login"
    exit 1
}

# sqlite3 against the state DB. `kei_db_query` returns the first column
# of each row on stdout; `kei_db_exec` runs a mutating statement and
# discards output. Neither creates an empty unowned database before first sync.
kei_sql_string() {
    local value="$1"
    value="${value//\'/\'\'}"
    printf "'%s'" "$value"
}

kei_db_query() {
    local path
    path="$(kei_db_path)" || return 1
    [ -f "$path" ] || return 1
    sqlite3 -readonly "$path" "$1" 2>/dev/null
}

kei_db_exec() {
    local path
    path="$(kei_db_path)" || return 1
    [ -f "$path" ] || return 1
    sqlite3 "$path" "$1" 2>/dev/null
}

kei_check_init() {
    _KEI_PASS=0
    _KEI_FAIL=0
    _KEI_SKIP=0
}

# Usage: kei_check "<label>" [<result>]
# Result defaults to $? so `foo && bar; kei_check "baz"` works. Capturing
# $? must be the FIRST statement in the function: any prior assignment
# (e.g. `local label="$1"`) succeeds and clobbers $? to 0, which would
# silently turn every implicit-$? assertion into PASS.
kei_check() {
    local result=$?
    local label="$1"
    if [ "$#" -ge 2 ]; then
        result="$2"
    fi
    if [ "$result" -eq 0 ]; then
        echo "  PASS: $label"
        _KEI_PASS=$((_KEI_PASS + 1))
    else
        echo "  FAIL: $label"
        _KEI_FAIL=$((_KEI_FAIL + 1))
    fi
}

kei_skip() {
    echo "  SKIP: $1"
    _KEI_SKIP=$((_KEI_SKIP + 1))
}

# Usage: kei_check_summary "<title>"; exit $?
kei_check_summary() {
    local title="${1:-RESULTS}"
    echo ""
    echo "=================================================="
    if [ "$_KEI_SKIP" -gt 0 ]; then
        echo "  $title: $_KEI_PASS pass, $_KEI_FAIL fail, $_KEI_SKIP skip"
    else
        echo "  $title: $_KEI_PASS pass, $_KEI_FAIL fail"
    fi
    echo "=================================================="
    [ "$_KEI_FAIL" -eq 0 ]
}

# Format elapsed time as `Xm YYs`. Usage: start=$(date +%s); ...; kei_elapsed "$start"
kei_elapsed() {
    local start="$1"
    local now
    now=$(date +%s)
    local delta=$((now - start))
    printf '%dm %02ds' $((delta / 60)) $((delta % 60))
}

# Install an EXIT trap that removes this PID's scratch dirs. Crashed
# runs would otherwise accumulate `<base>/<suite>-<pid>` directories
# under the scratch base across a day of development.
kei_install_scratch_cleanup() {
    local base
    base="$(kei_scratch_base)"
    # shellcheck disable=SC2064
    trap "rm -rf \"$base\"/*-$$" EXIT
}

kei_suite_banner() {
    local title="${1:?kei_suite_banner: title required}"
    echo "=================================================="
    echo "  $title"
    echo "  $(date '+%Y-%m-%d %H:%M:%S')"
    echo "=================================================="
}
