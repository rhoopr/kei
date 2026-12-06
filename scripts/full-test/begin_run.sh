#!/usr/bin/env bash
# Initialize state for a fresh local release run (`just release-local`).
#
# - If another run is in progress (run-marker fresh, staging file
#   non-empty), refuse to start. Avoids corrupting the staging file.
# - If the marker is stale (> 1h old) or the staging file has entries
#   from a previous, crashed run, clear them.
# - Touch the run-marker and record the start commit and worktree state,
#   which `local_release.py finalize` reads.
#
# Stdout: the run id (timestamp). Phases use it for log paths.
# Exit codes: 0 ok, 65 concurrent run detected.

set -euo pipefail

runs_dir="${KEI_FULL_TEST_RUNS_DIR:-${KEI_TEST_ROOT:-$HOME/kei-testing}/full-test/test-runs}"
mkdir -p "$runs_dir"
current="$runs_dir/.current.jsonl"
marker="$runs_dir/.run-marker"
start_file="$runs_dir/.run-started-at"
start_head_file="$runs_dir/.run-start-head"
start_worktree_file="$runs_dir/.run-start-worktree-clean"
rate_flag="$runs_dir/.rate-limited"
skip_flag="$runs_dir/.live-skipped"
lockfile="$runs_dir/.lock"

now=$(date +%s)
run_id=$(date +%Y%m%dT%H%M%S)

(
    flock 9

    # Concurrency check: a fresh marker means another run is in progress, even
    # before the first phase has appended to staging.
    if [[ -f "$marker" ]]; then
        marker_age=$((now - $(stat -c '%Y' "$marker" 2>/dev/null || echo 0)))
        if [[ $marker_age -lt 3600 ]]; then
            echo "ERROR: another local release run appears to be in progress" >&2
            echo "  marker:  $marker (age ${marker_age}s)" >&2
            if [[ -s "$current" ]]; then
                echo "  staging: $current ($(wc -l <"$current") records)" >&2
            else
                echo "  staging: $current (no records yet)" >&2
            fi
            echo "If this is wrong (previous run crashed), remove the marker:" >&2
            echo "  rm $marker" >&2
            exit 65
        fi
    fi

    # Clear stale staging from a crashed previous run.
    if [[ -s "$current" ]]; then
        echo "begin_run: clearing stale staging file ($(wc -l <"$current") records)" >&2
        : >"$current"
    fi

    # Clear per-run flag files left over from a prior run. These are
    # decision inputs for downstream live phases; a stale flag would
    # silently skip everything.
    rm -f "$rate_flag" "$skip_flag"

    # Establish marker and stable run-start metadata while still holding the
    # lock, so the run's evidence names the commit it started on.
    date -u +%s >"$marker"
    date +%Y-%m-%dT%H:%M:%S >"$start_file"
    git rev-parse HEAD >"$start_head_file"
    if [[ -z "$(git status --porcelain=v1 --untracked-files=all)" ]]; then
        echo true >"$start_worktree_file"
    else
        echo false >"$start_worktree_file"
    fi
) 9>"$lockfile"

echo "$run_id"
