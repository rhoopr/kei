#!/usr/bin/env bash
# List the primary library once for a whole run and check the bounded live
# selection against it. Every later live phase, Rust and shell, seeds its
# state from this listing instead of listing the library itself.
#
# Required env (set by the orchestrator):
#   KEI_LIVE_LISTED_STATE_DIR  where the listing goes; the orchestrator
#                              removes it when the run ends

set -euo pipefail

repo_root=$(git rev-parse --show-toplevel 2>/dev/null) || {
    echo "build_live_listing: not in a git repo" >&2
    exit 1
}
cd "$repo_root"
: "${KEI_LIVE_LISTED_STATE_DIR:?build_live_listing: KEI_LIVE_LISTED_STATE_DIR must be set}"

PROJECT_DIR="$repo_root"
# shellcheck disable=SC1091
source "$repo_root/tests/shell/lib.sh"

kei_require_env
kei_require_release_binary
kei_preflight_selection
