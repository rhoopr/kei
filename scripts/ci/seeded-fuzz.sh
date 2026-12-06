#!/usr/bin/env bash
# Build every registered fuzz target and run each one over its corpus and
# checked-in seeds. With FUZZ_REPLAY=1, run every saved input once and stop,
# without searching for new inputs: release qualification replays nightly's
# corpus this way.
set -euo pipefail

fuzz_max_total_time="${FUZZ_MAX_TOTAL_TIME:-120}"
fuzz_timeout="${FUZZ_TIMEOUT:-10}"
if [[ "${FUZZ_REPLAY:-0}" == 1 ]]; then
    budget=(-runs=0)
else
    budget=(-max_total_time="$fuzz_max_total_time")
fi

toolchain=+nightly-2026-05-15
cargo "$toolchain" fuzz build
targets="$(cargo "$toolchain" fuzz list)"
test -n "$targets"
while IFS= read -r target; do
    mkdir -p "fuzz/corpus/$target"
    seeds=()
    if [[ -d "fuzz/seeds/$target" ]]; then seeds+=("fuzz/seeds/$target"); fi
    cargo "$toolchain" fuzz run "$target" "fuzz/corpus/$target" "${seeds[@]}" -- \
        "${budget[@]}" -timeout="$fuzz_timeout"
done <<<"$targets"
