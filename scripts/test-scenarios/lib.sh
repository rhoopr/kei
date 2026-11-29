#!/usr/bin/env bash

run_scenario_test() {
    local target="$1"
    local filter="$2"
    local cargo_bin="${CARGO:-cargo}"
    local -a target_args
    if [[ -z "$filter" ]]; then
        echo "scenario runner: empty filter for target=$target" >&2
        return 2
    fi

    case "$target" in
        lib)
            target_args=(--lib)
            ;;
        test:*)
            target_args=(--test "${target#test:}")
            ;;
        *)
            echo "scenario runner: unsupported target '$target'" >&2
            return 2
            ;;
    esac

    if [[ -n "${scenario_catalog_dir:-}" ]]; then
        # check.sh owns this private cache for one catalog-only validation run.
        local catalog="$scenario_catalog_dir/${target//:/_}"
        if [[ ! -f "$catalog" ]]; then
            if ! "$cargo_bin" test "${target_args[@]}" -- --list >"$catalog"; then
                echo "scenario runner: could not list target=$target" >&2
                return 1
            fi
        fi
        if ! awk -v filter="$filter" '/: test$/ { name=substr($0, 1, length($0)-6); if (index(name, filter)) found=1 } END { exit !found }' "$catalog"; then
            echo "scenario runner: no tests matched target=$target filter=$filter" >&2
            return 2
        fi
        return 0
    fi
    local scripts_dir
    scripts_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
    "$scripts_dir/require-tests.sh" "$cargo_bin" test "${target_args[@]}" "$filter"
}
