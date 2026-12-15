#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd "$(dirname "$0")" && pwd)"
source "$script_dir/lib.sh"

run_scenario_test lib sync_core::tests::cycle::an_interrupted_listing_resumes_from_its_last_saved_page
run_scenario_test lib sync_core::tests::cycle::a_rejected_position_relists_without_downloading_again
run_scenario_test lib sync_core::state::tests::contract_position_commits_with_observations
run_scenario_test lib sync_core::tests::replacement::confirmed_damage_is_replaced_by_the_next_sync_only_while_unchanged
run_scenario_test lib sync_core::tests::replacement::contract_temp_file_delete_requires_durable_ownership_a_replacement_published_before_a_crash_settles_its_displaced_copy
run_scenario_test lib sync_core::tests::metadata_pass::temp_files::contract_metadata_completes_after_restart_kei_bytes_published_before_a_simulated_crash_are_not_taken_for_an_edit
run_scenario_test lib sync_core::tests::download_folder::contract_download_folder_must_hold_saved_copies
run_scenario_test lib sync_core::tests::changed_folder::contract_download_folder_must_hold_saved_copies
run_scenario_test lib fs_util::tests::new_folders_are_synced_into_their_parents
