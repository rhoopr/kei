#!/usr/bin/env bash
# Build every registered fuzz target and run each one over its corpus and
# checked-in seeds. A failing target does not stop the others; the script
# names every failed target at the end and fails. With FUZZ_REPLAY=1, run every saved input once and stop,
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

# LeakSanitizer matches the suppressions in fuzz/xmp_files_leaks.rs by
# function name, so it needs llvm-symbolizer to name the stack frames.
# Without it, leaks the suppressions cover fail the run.
if ! command -v llvm-symbolizer >/dev/null; then
    echo "llvm-symbolizer is not on PATH; install llvm so leak suppressions can match" >&2
    exit 1
fi

toolchain=+nightly-2026-05-15
cargo "$toolchain" fuzz build
targets="$(cargo "$toolchain" fuzz list)"
test -n "$targets"
failed=()
while IFS= read -r target; do
    mkdir -p "fuzz/corpus/$target"
    seeds=()
    if [[ -d "fuzz/seeds/$target" ]]; then seeds+=("fuzz/seeds/$target"); fi
    cargo "$toolchain" fuzz run "$target" "fuzz/corpus/$target" "${seeds[@]}" -- \
        "${budget[@]}" -timeout="$fuzz_timeout" || failed+=("$target")
done <<<"$targets"
if ((${#failed[@]})); then
    echo "Fuzz targets that failed: ${failed[*]}" >&2
    exit 1
fi
