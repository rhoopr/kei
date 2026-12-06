#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "$0")" && pwd)"
source "$script_dir/lib.sh"

run_scenario_test test:branch_static local_runner
run_scenario_test test:branch_static review_scope_reports_exact_diff_and_workspace
run_scenario_test test:branch_static scenario_runner_rejects_filters_that_match_no_tests
