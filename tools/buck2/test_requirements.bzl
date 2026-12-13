"""Semantic CPU requirements of the surviving test harnesses."""

# These laws run the bare driver as a subprocess, whose context trust walk reaches `/` as a
# real operator's does, so they need an operator-owned fixture root and loopback isolation.
# In-process laws need neither: their walk stops at their own scratch root
# (crates/hirsel-cli-launcher/src/operator_cli/test_root.rs), so they run on the pool.
OPERATOR_COMMAND_ROOT_TEST_CASES = [
    "operator_cli::laws::slice1_resolve_identify_read",
    "operator_cli::laws::slice1_ready_age_survives_backward_wall_step",
    "operator_cli::laws::slice1_builtin_certs_group_parity_across_ps_status_and_logs",
    "operator_cli::slice2_law::attested_submission_filters_grants_and_new_group_requires_trusted_flag",
    "operator_cli::slice2_law::op_get_await_decision_flattens_plan_drops_uncomputed_and_keeps_u32_numeric",
]

LAUNCHER_OPERATOR_ROOT_TEST_CASES = [
    "launcher::cli::tests::operator_quota_survives_catalog_restart",
    "launcher::spawn::tests::socket_activation_works_without_operator_listen_and_refuses_unlistened",
    "sealed_laws::secret_status_manifest_reconciliation",
]

CLI_OPERATOR_ROOT_TEST_CASES = [
    "native::tests::foreign_deploy_and_recording_registration_refuse_before_payloads",
    "native::tests::exec_test_and_deploy_require_the_exact_profile_approval",
]

OPERATOR_ROOT_TEST_CASES = (
    OPERATOR_COMMAND_ROOT_TEST_CASES + LAUNCHER_OPERATOR_ROOT_TEST_CASES + CLI_OPERATOR_ROOT_TEST_CASES
)

# The profiler exercises perf_event_open on a child of the test process.
HOST_TEST_BINARIES = ["hirsel-prof-unittest"]

# Split ordinary compiled test names. Dedicated cases keep their owners.
PARALLEL_TEST_SHARDS = {
    "hirsel-cranelift-test-core_native": 4,
    "hirsel-core-program-tests-test-cranelift_source": 4,
    "hirsel-core-program-tests-test-cranelift_source_aarch64": 4,
    "hirsel-core-program-tests-test-llvm_source": 4,
    "hirsel-core-program-tests-unittest": 4,
}

# File ring laws, and the shared-receive laws that compare io_uring with
# epoll, need native io_uring. The runtime laws also require a filesystem
# that supports durable O_DIRECT.
FILE_RING_TEST_CASES = {
    "hirsel-rt-reactor-unittest": [
        "reactor::uring::file::tests::idle_file_ring_drive_reports_blocked_cq_overflow",
        "reactor::uring::file::tests::idle_file_ring_drop_flushes_cq_overflow",
    ] + ["reactor::tests::shared_tests::" + case + "_on_each_backend" for case in [
        "a_busy_socket_does_not_starve_a_quiet_one",
        "a_lent_half_reports_its_progress_and_one_wake",
        "a_removed_socket_returns_its_buffers",
        "an_exhausted_buffer_ring_loses_and_reorders_nothing",
        "bounded_short_read_before_eof_delivers_end",
        "shared_detach_done_or_eof_returns_terminal_and_preserves_residual",
        "shared_detach_under_load_preserves_every_byte_and_rejoins",
    ]],
    "hirsel-core-rt-unittest": [
        "host::host::linux::file_tests::file_issuer_writes_and_reaps",
        "host::host::linux::file_tests::tied_write_close_releases_flock_immediately",
    ],
}

# These laws create delegated systemd user scopes or measure their io.pressure.
USER_SCOPE_TEST_CASES = {
    "hirsel-cli-package-unittest": [
        "registry_publish::laws::local_git::publish_local_git_proves_the_exact_closure_and_cold_install_needs_no_git",
    ],
    "hirsel-compiler-unittest": [
        "tests::check_library_reply::check_library_worker_reply_matches_strict_reader",
        "tests::g22_check_library_boundary",
        "tests::staged_input::staged_receiver_checks_real_worker_facts_and_terminal_framing",
        "tests::worker_result_tests::file_limit_guest_cache_preserves_worker_output_cap",
        "tests::worker_result_tests::guest_compiles_against_the_pinned_export",
        "tests::worker_result_tests::guest_evaluate_worker_is_confined_to_its_inputs",
        "tests::worker_result_tests::source_reads_run_confined_in_the_engine_free_worker",
    ],
    "hirsel-core-rt-test-compiler_input": ["library_input_queue_custody_and_hcl2"],
    "hirsel-rt-reactor-unittest": ["reactor::tests::iowait_tests::an_idle_reactor_blocked_in_a_cq_wait_is_not_iowait"],
}

# Cases a script gate runs with inputs the suite does not carry, by the gate
# that owns them. Ordinary shards exclude them; the gate script runs each by
# its exact name (tools/check_test_runners.py checks it names the case).
GATE_TEST_CASES = {
    "hirsel-core-driver-unittest": {
        # deploy/front and the installed Place toolchain (tools/tests/front_gate.py).
        "front_reload_fixture::front_hup_law::hup_reloads_the_compiled_front_and_coalesces_wakes": "core-deploy-front",
    },
}

# Only the listed laws need an installed compiler. Keep the full Place
# installation for the installed std ownership check.
DRIVER_IMAGE_CASES = [
    "native::tests::package_l55_check_library_checks_the_head_over_its_dependencies_images",
    "native::tests::package_l57_an_installed_toolchain_reads_its_shipped_images",
    "native::tests::package_l58_non_test_requests_compose_shipped_package_images",
    "native::tests::tenant_assembly_memory_phases",
]
PLACE_INSTALL_CASES = {
    "hirsel-driver-tests-test-native_laws": {
        "native::tests::installed_packed_std_owners_match_recipe": "//:place-test-install",
    } | {case: "//:driver-image-install" for case in DRIVER_IMAGE_CASES},
}

# Both library selections exercise the same recipe-edit latency gate on
# shard 1. Give the other cases exact owners without the cold Serve builds.
PACK_SUITE = "hirsel-pack-test-pack_export_abi"
PACK_RECIPE_FILES = ["HIRSEL_MIXED_CRANELIFT_CALLERS"] + [
    "HIRSEL_RECIPE_{}_{}".format(arm, part)
    for arm in ["INSTALLED", "SOURCE"]
    for part in ["PREPARE", "0", "1", "2"]
]
_BUILD = ["HIRSEL_PACK_TEST_TOOLCHAIN", "HIRSEL_PLACE_TEST_PACKAGES"]
_PLACE = ["HIRSEL_MIXED_CRANELIFT_PLACE", "HIRSEL_PREPARED_INSTALL"]
PACK_CASE_FILES = {
    "loader_client::bounded_call_faults_preserve_committed_memory": ["HIRSEL_COMPILER_WORKER"],
    "loader_client::loader_resolution_requires_the_package_grant": ["HIRSEL_COMPILER_WORKER"],
    "mixed_place::recipe_edits::stored_place_objects_are_fresh_emissions": _BUILD + [
        "HIRSEL_SERIAL_CRANELIFT_0", "HIRSEL_SERIAL_CRANELIFT_1", "HIRSEL_SERIAL_LLVM_0",
    ],
    "mixed_place::density::cold_class_children_through_place_route": _PLACE + ["HIRSEL_PACK_TEST_TOOLCHAIN", "HIRSEL_TEST_SUPERVISOR"],
    "mixed_place::density::dormant_dispatch_places": _BUILD,
    "mixed_place::density::dormant_handoff_places": _BUILD,
    "mixed_place::live_directory::prestage_reuses_only_live_routes_at_the_same_allowance": _PLACE,
    "mixed_place::mixed_place_registration_uses_its_activation_budget": ["HIRSEL_PREPARED_INSTALL"] + [
        "HIRSEL_MIXED_{}_{}".format(backend, kind)
        for backend in ["CRANELIFT", "LLVM"]
        for kind in ["PLACE", "CALLERS", "STARTER", "EXE"]
    ],
    "mixed_place::packed_starter_switches_its_resident_generation": ["HIRSEL_MIXED_CRANELIFT_STARTER", "HIRSEL_PREPARED_INSTALL"],
    "mixed_place::own_process_place_refuses_a_factory_of_another_registration": _BUILD,
    "mixed_place::closed_generic_registration_keys": _BUILD,
    "loader_client::rejected_edit_keeps_the_live_generation": ["HIRSEL_PACK_TEST_TOOLCHAIN", "HIRSEL_COMPILER_WORKER"],
    "evaluator_calls_a_bound_entry": [],
    "law_1_overlapping_views_and_direct_result_place_on_both_backends": [],
    "llvm_float_packets_return_scalar_words_from_packed_exports": [],
    "mixed_place::sibling_liveness::a_computing_execution_leaves_its_pool_siblings_served": [],
    "parity_law::law_2_by_value_mutation_partial_result_finalizer_and_bound_parity_on_both_backends": [],
    "recursive_box_clone_and_drop_in_loaded_module": [],
    "returned_code_owns_the_callback_after_factory_retirement": [],
    "slot_laws::closed_numeric_adapter_checks_width_before_invocation": [],
    "slot_laws::law_3_same_carrier_wrong_signature_and_waits_mismatch_leave_slab_unchanged_on_both_backends": [],
    "slot_laws::law_4_slot_activate_dispatch_and_pinning_on_both_backends": [],
}

# Give these laws their own action on the pool.
POOL_TEST_CASES = {
    PACK_SUITE: list(PACK_CASE_FILES.keys()),
    "hirsel-cli-launcher-unittest": [
        "launcher::pack_host::open_place_law::packed_open_place_serves_with_llvm_partitioned_module",
        "launcher::pack_host::open_place_law::packed_open_place_serves_with_store_authority_only",
        "launcher::pack_host::retirement_law::packed_retirement_reserves_headroom_before_runner_stage",
        "launcher::s1_assembly_laws::s1_launcher_single_executor_and_assembly_cache_law",
        "launcher::source_laws::publish_bounds_laws::cold_fleet_place_assembles_under_two_gib",
    ],
    "hirsel-driver-tests-test-native_laws": list(PLACE_INSTALL_CASES["hirsel-driver-tests-test-native_laws"].keys()) + [
        "native::tests::store_recovery::allocation_sweep",
    ],
    "hirsel-core-rt-unittest": ["units::check::tests::" + case for case in [
        "busy_slot_deadline",
        "conn_flat_slot_reuse",
        "conn_helper_forward",
        "conn_release_race",
        "conn_seal_in_flight",
        "conn_slot_reuse",
        "conn_wait_serve",
        "connection_spin_yields_to_work",
        "injector_starved",
        "nobody_in_poller",
        "outside_end_wakes_waiter",
        "park_waits",
        "requeue_without_notification",
        "returnable_receive",
        "returnable_stack_reuse",
        "returnable_transfer",
        "stale_sleep_bound",
    ]],
}

PERF_TEST_CASES = {
    "hirsel-driver-tests-test-native_laws": [
        "native::tests::profiler_attributes_a_hot_and_a_cold_definition_on_both_backends",
        "native::tests::profiler_attach_uses_snapshot_before_sampling_existing_mappings",
        "native::tests::profiler_attaches_to_release_with_only_its_debug_bundle",
        "native::tests::profiler_keeps_interleaved_fibers_and_source_lines_on_both_backends",
        "native::tests::profiler_labels_foreign_callback_as_host_stack",
        "native::tests::profiler_resolves_a_slab_programs_hot_definition_launched_and_attached",
    ],
}

# L42 uses strace inside Linux user and network namespaces.
NAMESPACE_TEST_CASES = {
    "hirsel-cli-unittest": [
        "native::tests::package_l42_frozen_makes_no_connection",
    ],
}

# These laws exercise native Exec child spawning, subreaping, and dumpability
# checks on the host without bwrap loopback isolation.
NATIVE_EXEC_TEST_CASES = [
    "provider_tests::exec_supervisor_preserves_inputs_and_only_reaps_its_children",
    "provider_tests::exec_helper_releases_groups_on_caller_death",
    "provider_tests::exec_provider_tests::exec_provider_runs_in_place_and_uses_directional_pipes",
    "provider_tests::exec_provider_tests::exec_provider_refuses_post_launch_modification_replacement_and_symlink_swap",
    "provider_tests::exec_provider_tests::exec_provider_runs_system_shells_and_origin_tools",
    "provider_tests::exec_provider_tests::exec_install_tests::exec_installed_helper_runs_after_the_installation_moves",
    "native::tests::exec_unix_recording_replays_without_host_resources",
    "native::tests::exec_child_records_its_own_replayable_output",
]

# Dev builds launch a Place with a real Dir. The process must use openat2
# even when the fixture's input and content stores come from the pool.
DEV_TEST_CASES = ["native::tests::dev_laws::" + case for case in [
    "commit_law::dev_save_pack_commit_budget",
    "checkpoint_law::package_dev_checkpoint_restore_round_trip",
    "dedicated_first_build_skips_packed_publication",
    "diff_law::package_dev_store_diff_last_and_out_of_window_refusal",
    "loopback_law::exec_law::deployed_place_with_exec_grant_describes_serves_in_dev_and_generates_sdk_ts",
    "loopback_law::package_dev_loopback_serves_a_streamed_store",
    "place_starter::dev_compiles_guest_after_dependency_edit",
    "place_starter::dev_serves_new_mapped_asset_after_edit",
    "place_starter::generated_place_serves_authenticated_rows",
    "place_starter::nested_exec_dies_with_its_caller",
    "place_starter::packed_dev_keeps_the_selected_store_on_a_body_edit",
    "place_starter::workspace_serves_edits_and_restarts",
    "package_dev_public_identity_vectors",
    "package_dev_releases_held_runs",
    "package_dev_s1_excludes_conflicting_store_supervisors",
    "package_dev_s1_persistence_and_fencing",
    "package_dev_s1_recovers_after_store_install",
    "package_dev_s1_recovers_before_state_publication_and_after_refused_edits",
    "package_dev_s1_recovers_before_store_install",
    "package_dev_s1_store_ownership",
    "package_dev_takes_grants_from_program",
    "package_dev_wait_reports_failed_edit_and_serving_predecessor",
    "place_starter::public_relay_serves_sequential_writes",
    "place_starter::old_sdk_places_entries_after_contract_update",
    "package_dev_watch_reports_progress_until_first_release_serves",
    "place_starter::public_proxy_recovers_a_slot_after_refusal",
    "zero_drop::dev_channel_css_error_overlay_loopback_token_and_no_reload",
    "zero_drop::dev_leaf_edit_and_signature_change_zero_drop_laws",
]]

def host_case_target(suite, requirement, case):
    """A host-routed case's leaf: `<suite>-<requirement>.<case path with :: as .>`.

    Named by its case, not its list position, so a label (and a known-reds entry) keeps
    naming the same body when cases are added ahead of it.
    """
    return "{}-{}.{}".format(suite, requirement, case.replace("::", "."))

# These bodies use the real Linux OS Dir provider. Compile on the pool, execute
# only on the invoking host; each body executes the shared fail-loud precondition.
# The key is the owning test suite. core-driver-native is the native-integration
# projection of the driver harness, so its ignored native::tests bodies have no
# second shards under hirsel-core-driver-unittest.
OPENAT2_TEST_CASES = {
    # The native closure trace must open SQLite's WAL through the real Linux VFS.
    "core-driver-static-pie": [
        "tool_inputs::tests::static_pie::closure_review::audited_closures_match_traced_launch",
    ],
    "core-driver-backend-native": [
        "startup::prog3_startup_refusals_llvm",
        "startup::prog3_startup_refusals_cranelift",
        "startup::installed_dir_moves_with_its_image_cranelift",
        "entries::prog3_prog6_llvm_source_entries_link_run_and_reuse",
        "entries::prog3_prog6_cranelift_source_entries_link_run_and_reuse",
        "host_ops::host_operations_llvm",
        "host_ops::host_operations_cranelift",
        "entries::dir_cranelift_entry",
        "entries::dir_llvm_entry",
    ],
    "core-driver-record-native": [
        "replay::run_tape_replays_fifo_after_eventless_receive",
        "units::steps::steps_helper_residual_replays",
        "units::steps::steps_shared_turns_replay",
        "units::kinds::u5_held_lists_replay",
        "units::kinds::u5_shared_and_socket_arrivals_replay",
        "units::kinds::u5_waiting_sends_and_settlements_replay",
        "units::kinds::standalone_helper_replays_served_udp_admission",
        "units::refunds::u5_survivors_and_refunds_replay",
        "units::kinds::u5_capabilities_replay_where_they_arrive",
        "units::kinds::u5_items_with_sequences_replay_by_case",
        "units::clients::u5_clients_cross_and_drop_in_another_unit",
        "units::capacity::replay_admits_history_beyond_the_unit_sizing_hint",
        "units::imports::tls8_import_verdict_and_custody_replay",
        "units::helpers::u5_key_shares_cross_and_agree",
        "units::helpers::u5_secrets_cross_in_items_entries_and_results",
        "units::helpers::u5_items_replay_from_their_takes",
        "units::helpers::u5_failed_and_cancelled_helper_ends_replay",
        "units::helpers::u4_root_replays_its_helper_takes",
        "units::entries::missing_cross_function_diverges_at_take_and_entry",
        "units::entries::spawn_entries_start_each_helper_as_its_spawn_does",
        "units::variants::rl9_variants_cross_by_case",
        "units::variants::rl9_key_objects_cross_as_snapshots",
        "units::variants::rl9_helper_key_object_survives_by_name",
        "units::variants::rl9_variant_capabilities_cross",
        "units::sockets::rl9_accepted_socket_crosses",
        "units::handles::rl9_helper_secret_charges_survive_by_designation",
        "units::handles::rl9_secret_crosses_with_its_designation",
        "units::handles::rl9_list_elements_cross",
        "units::handles::rl9_array_elements_cross",
        "units::handles::rl9_nested_shared_crosses",
        "units::handles::rl9_result_crosses_with_its_handles",
        "units::handles::rl9_env_and_cred_cross_in_an_item_and_an_entry",
        "units::handles::rl9_net_crosses_in_an_item_and_an_entry",
        "units::roots::rl9_capability_crosses_in_an_item",
        "units::roots::rl9_waiting_send_is_accepted",
        "units::roots::rl9_shared_survives_its_helper",
        "units::roots::rl9_shared_crosses_into_a_helper",
        "units::roots::rl9_sent_items_match_their_takes",
        "units::roots::rl7_helpers_record_their_own_streams",
        "replay::tape_run_replays_cranelift",
        "replay::tape_run_replays_llvm",
        "replay::run_tape_replays_stdin_and_env_without_host_sources",
        "replay::recording_schedule_replays_across_engines",
        "replay::run_tape_replays_process_stop",
        "replay::rl2_divergence_ends_replay_at_position",
    ],
    # The aarch64 guest recorder needs openat2 through QEMU and the host kernel.
    "hirsel-core-program-tests-test-cranelift_source_aarch64": ["wasm_laws"],
    "hirsel-core-rt-unittest": [
        "entry_tests::c_entry_constructor_fills_main_order_with_u64_handles_and_copies_argv",
        "host_file_tests::native_host_file_exit_paths_close_once_and_open_admits_nothing",
        "host_file_tests::run_stop_skips_host_file_cleanup_and_kernel_releases_the_descriptor",
        "host_ops_tests::every_host_op_routes_to_the_host_and_records_delivery",
        "provider_tests::files_deliver_committed_prefixes_and_all_open_modes",
        "host_file_tests::slot_ring_open_stat_and_close_need_no_helper",
        "host_file_tests::slot_ring_writes_report_progress_and_preserve_positioned_cursor",
        "host_file_tests::slot_ring_reads_preserve_prefix_cursor_and_errors",
        "host_file_tests::slot_ring_rename_mkdir_and_remove_need_no_helper",
        "host_file_tests::rename_dir_enforces_all_invariants",
        "host_file_tests::slot_ring_rename_dir_needs_no_helper",
        "host_file_tests::units_on_every_slot_share_one_provider_handle_table",
        "provider_tests::rule_provider_tests::cap7_temporary_dir_never_widens_its_parent_authority",
        "provider_tests::guarded_root_routes_real_os_calls_through_the_separate_host_stack",
        "provider_tests::locks_are_exclusive_idempotent_and_end_at_close",
        "host::host::linux::file_tests::provider_drop_releases_flock_with_a_live_duplicate",
        "host::operator_listener_tests::operator_listener_is_private",
        "provider_tests::paths_cannot_escape_grants_and_tree_drop_never_follows_links",
        "provider_tests::unix_endpoints_retain_authority_and_datagrams_commit_exactly_one_packet",
        "unix_join_tests::unix_stream_halves_never_rejoin",
        "unix_race_tests::unix_connect_cannot_be_redirected_by_a_racing_rename",
        "host_ops_tests::sleep_until_cancellation_is_cancelled_at_the_native_wait_boundary",
        "host_ops_tests::live_sleep_until_waits_on_host_clock_and_advances_wall",
        "host_ops_tests::already_reached_sleep_until_returns_at_once",
        "provider_tests::temp_basename_matches_the_completed_carrier_and_invalid_prefixes_do_not_create",
        "provider_tests::temp_collisions_retry_inside_issue_and_exhaustion_preserves_the_carrier",
        "provider_tests::rename_follows_each_sentence_of_core_md",
        "provider_s0_tests::s0_os_callbacks_by_identity_match_the_pointer_calls",
        "exec_slots_tests::exec_starts_a_child_while_the_program_holds_more_than_open_max_descriptors",
        "tape::run::tests::panic_trace::recorded_panic_names_the_replay_truncation",
        "tape::tests::sync::every_s1_kind_recorded_on_the_os_replays_with_no_host",
        "tape::tests::sync::rename_dir_records_and_replays",
        "tape::tests::filesystem_observations_survive_removing_the_recorded_directory",
        "host::host::linux::file_tests::device_reader_reports_support_and_reads_unaligned_eof",
    ] + [case for case in NATIVE_EXEC_TEST_CASES if case.startswith("provider_tests::")],
    "hirsel-test-runner-unittest": [
        "test_run::tests::two_dir_grants_pass_relative_and_inherited_directories",
    ],
    "hirsel-cli-launcher-unittest": LAUNCHER_OPERATOR_ROOT_TEST_CASES + [
        "launcher::source_laws::publication_laws::restored_publication_keeps_its_member_and_refuses_private_hashes",
    ],
    "hirsel-cli-operator-unittest": OPERATOR_COMMAND_ROOT_TEST_CASES,
    "hirsel-cli-unittest": DEV_TEST_CASES + CLI_OPERATOR_ROOT_TEST_CASES + [
        "native::tests::exec_child_records_its_own_replayable_output",
    ],
    "hirsel-driver-tests-test-native_laws": [
        "native::tests::installed_exec_moves_with_its_bundle",
        "native::tests::profiler_replay_memory_peaks_match_the_runtime_metrics",
        "native::tests::profiler_replays_an_explicit_inputs_entry_and_checks_its_identity",
        "native::tests::exec_unix_recording_replays_without_host_resources",
    ],
    "hirsel-core-driver-unittest": [
        "secret_prompt_fixture::a_line_becomes_a_secret_and_is_not_echoed",
        "secret_prompt_fixture::b_terminating_signals_restore_the_modes",
        "secret_prompt_fixture::c_the_stop_relay_keeps_the_first_signal",
        "secret_prompt_fixture::cli_prompts_follow_the_terminal_contract",
        "secret_prompt_fixture::d_a_timeout_restores_the_modes",
        "secret_prompt_fixture::f_the_recording_holds_no_secret",
        "secret_prompt_fixture::g_not_a_terminal_reads_nothing",
        "secret_prompt_fixture::h_nothing_reaches_a_read_queued_behind",
        "secret_prompt_fixture::supervised::e_sigttou_during_restore_does_not_stop_the_run",
        "secret_prompt_fixture::supervised::e2_a_background_read_changes_nothing",
        "terminal_fixture::terminal_bits_follow_each_granted_descriptor",
        "terminal_fixture::terminal_size_follows_each_granted_descriptor",
        "terminal_fixture::terminal_size_replays_from_the_tape_and_a_pipe_records_none",
    ],
    "cli-native": [
        "native::tests::desk_replays_retained_http_release",
        "native::tests::telemetry_replay_regenerates_live_records",
        "native::tests::telemetry_export_preserves_journal_and_checkpoint_bytes",
    ] + DEV_TEST_CASES + ["native::tests::exec_child_records_its_own_replayable_output"],
    "core-driver-native": [
        "native::tests::rl9_narrowed_exec_crosses",
        "native::tests::xdg_directory_is_resolved_created_and_granted",
        "native::tests::xdg_shaped_relative_path_is_a_path",
        "native::tests::xdg_directory_follows_symlinks_and_refuses_a_dangling_one",
        "native::tests::each_plan_input_builds_a_fresh_stores_executable",
        "native::tests::place_words_are_plain_arguments_to_a_program",
        "native::tests::run_tape_replays_granted_terminal_bits",
        "native::tests::run_tape_records_scram_outcome_without_key_material",
        "native::tests::cr2_replay_without_the_endpoint",
        "native::tests::tls_serve_laws::tl3_server_authority_before_effect",
        "native::tests::tls_serve_laws::tl18_sni_selects_the_chain",
        "native::tests::https_serve_laws::https_ingress_verifies_the_run_ca_by_san",
        "native::tests::tls_serve_laws::tl19_wrong_key_or_chain_refused",
        "native::tests::tls_serve_laws::tl20_the_key_never_leaves_the_provider",
        "native::tests::tls_serve_laws::tl21_a_server_half_authorizes_no_secret",
        "native::tests::tls_serve_laws::tl22_server_alpn",
        "native::tests::tls_serve_laws::tl23_decline_and_version",
        "native::tests::tls_serve_laws::tl24_no_server_key_in_a_recording",
        "native::tests::cr4_sts_web_identity",
        "native::tests::tape_code_revision_is_the_entry_revision",
        "native::tests::tape_http_replays_both_native_engines",
        "native::tests::rl3_replays_tls_offline",
        "native::tests::a_program_over_a_separate_std_records_what_it_records_whole",
        "native::tests::rl4_rl5_replays_tls_without_secret_sources",
        "native::tests::simd_versions_preserve_run_tape_and_revision",
        "native::tests::rl1_recording_changes_nothing",
        "native::tests::u4d_helper_streams_replay_as_units",
        "native::tests::u5_replays_at_another_worker_count",
        "native::tests::rl8_take_positions_natively",
        "native::tests::test_replay_flag_records_and_replays",
        "native::tests::contained_tests_record_and_replay",
        "native::tests::package_cred_grants_are_per_test_and_replay_uses_the_tape",
        "native::tests::served_scram_replays_with_the_same_send_calls",
        "native::tests::host_ready_wait_replays_exactly",
        "native::tests::recording_cli_replays",
        "native::tests::parallel_test_cli_preserves_rows_and_isolates_shared_directory",
        "native::tests::recording_switch_preserves_native_observations",
        "native::tests::profiler_replay_memory_peaks_match_the_runtime_metrics",
        "native::tests::profiler_replays_an_explicit_inputs_entry_and_checks_its_identity",
        "native::tests::build_identity::grant_binding_order",
        "native::tests::build_identity::test_binaries_take_no_place",
        "native::tests::cli_replays_resolution_without_resolver",
        "native::tests::cli_replays_public_reach",
    ] + ["native::tests::exec_unix_recording_replays_without_host_resources"] + [
    ],
}
