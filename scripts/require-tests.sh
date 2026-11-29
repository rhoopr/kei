#!/usr/bin/env bash
# Run a cargo test command and fail when it ran no test.
#
# `cargo test FILTER` exits 0 when FILTER matches nothing, so a renamed or
# deleted test silently turns a check into a no-op. The scripted selections
# named in tests/README.md go through this wrapper.
#
# Usage: scripts/require-tests.sh cargo test [ARGS...]
# Exit status: the command's own status when it fails, 2 when it passed
# without running any test (all matches ignored counts as none ran).
set -euo pipefail

if [[ $# -eq 0 ]]; then
    echo "require-tests: no command given" >&2
    exit 2
fi

output=$(mktemp "${TMPDIR:-/tmp}/kei-require-tests-XXXXXX")
trap 'rm -f "$output"' EXIT

set +e
# libtest prints `test result:` on stdout; stderr stays on stderr.
"$@" | tee "$output"
status=${PIPESTATUS[0]}
set -e
if [[ $status -ne 0 ]]; then
    exit "$status"
fi

# Sum passed and failed tests over every `test result:` line (one per test
# binary, plus doctests). Ignored and filtered-out tests did not run.
ran=$(awk '/^test result: / {
        for (i = 1; i <= NF; i++) {
            if ($(i + 1) ~ /^passed;?$/ || $(i + 1) ~ /^failed;?$/) total += $i
        }
    }
    END { print total + 0 }' "$output")
if [[ $ran -eq 0 ]]; then
    printf 'require-tests: no tests ran for:' >&2
    printf ' %q' "$@" >&2
    printf '\n' >&2
    exit 2
fi
