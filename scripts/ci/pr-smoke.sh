#!/usr/bin/env bash
# Fixed Linux sync-safety suite. Libtest unions the filters and runs overlaps once.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.."

# Some tests/branch_static.rs tests run `just`.
if ! command -v just >/dev/null; then
    echo "PR smoke needs just. Install it (for example \`cargo install just --locked\`) and run this script again." >&2
    exit 1
fi

groups=(
    ::contract_
    sync_core::tests::
    sync_core::state::tests::
    sync_core::plan::
    download::file::
    download::metadata_pass::
    icloud::photos::asset::
    download::paths::
    commands::import::
    selection::tests::
    fs_util::
)
sentinels=(
    download::file::publication::tests::contract_file_publish_no_overwrite_destination_already_exists
    sync_core::tests::an_interrupted_listing_resumes_from_its_last_saved_page
    download::file::transfer::tests::attempt_download_happy_path_writes_and_renames
)

# The real kei binary killed at named points, then run again (tests/kill_recovery.rs).
kill_tests=(
    contract_restart_resumes_owed_work_killed_mid_download_leaves_no_partial_copy
    contract_restart_resumes_owed_work_killed_after_publication_keeps_and_records_the_file
    contract_metadata_completes_after_restart_killed_after_a_metadata_receipt
    contract_metadata_completes_after_restart_killed_after_an_embedded_publish
    contract_restart_resumes_owed_work_killed_between_listing_pages
)

log="$(mktemp)"
trap 'rm -f "$log"' EXIT

cargo test --locked --lib --all-features -- "${groups[@]}" --test-threads=2 \
    --skip sync_core::tests::copies_stress \
    --skip sync_core::tests::bench_ \
    --skip sync_core::tests::storage_faults:: \
    --format pretty --color never --show-output >"$log" 2>&1 || {
    tail -200 "$log" >&2
    exit 1
}
grep -E '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' "$log"
passed="$(grep -E '^test [^ ]+ \.\.\. ok$' "$log")"
for group in "${groups[@]}"; do
    if ! grep -Fq -- "$group" <<<"$passed"; then
        echo "PR sync suite: no passing test for $group" >&2
        exit 1
    fi
done
for name in "${sentinels[@]}"; do
    grep -Fxq "test $name ... ok" <<<"$passed" || {
        echo "PR sync suite: missing $name" >&2
        exit 1
    }
done
if grep -Eq 'skipping .*loopback bind is not permitted' "$log"; then
    echo "PR smoke failed: a required test skipped because loopback bind is unavailable" >&2
    exit 1
fi

cargo test --locked --all-features --test kill_recovery -- _killed_ --test-threads=2 \
    --format pretty --color never >"$log" 2>&1 || {
    tail -200 "$log" >&2
    exit 1
}
grep -E '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' "$log"
for name in "${kill_tests[@]}"; do
    grep -Fxq "test $name ... ok" "$log" || {
        echo "PR kill recovery: missing $name" >&2
        exit 1
    }
done

# Tests that read docs and repository files (DOC_TESTS in routing.py). Routing
# sends edits to those docs here (DOC_TEST_INPUTS).
cargo test --locked --all-features --test branch_static -- --test-threads=2 \
    --format pretty --color never >"$log" 2>&1 || {
    tail -200 "$log" >&2
    exit 1
}
grep -E '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' "$log"
cargo test --locked --all-features --test behavioral -- validation:: --test-threads=2 \
    --format pretty --color never >"$log" 2>&1 || {
    tail -200 "$log" >&2
    exit 1
}
grep -E '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' "$log"
grep -Fxq "test validation::maintenance_refresh_example_accepts_complete_sweep ... ok" "$log" || {
    echo "PR doc tests: missing validation::maintenance_refresh_example_accepts_complete_sweep" >&2
    exit 1
}
cargo test --locked --all-features --test media_fixtures -- --test-threads=2 \
    --format pretty --color never >"$log" 2>&1 || {
    tail -200 "$log" >&2
    exit 1
}
grep -E '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' "$log"

echo "PR smoke passed"
