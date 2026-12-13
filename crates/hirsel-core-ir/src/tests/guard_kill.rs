use super::*;
use crate::wf::guard_kill::{Site, recording, replay};
use std::collections::BTreeMap;

const CORPUS: &[fn()] = &[
    hostile::wf_refuses_each_hostile_module_by_the_rule_it_breaks,
    hostile::constants_out_of_range_are_refused,
    slot_markers_follow_liveness_round_loops_joins_and_failure_edges,
    closed_type_identity_has_one_row_and_keeps_its_package,
    every_sample_is_well_formed,
    shared_slots::shared_slots_keep_every_use_inside_its_storage,
    shared_slots::sharing_preserves_conditional_initialization,
    well_formedness_rejects_producer_mistakes,
    instance_identity_separates_closures_and_dictionaries,
    an_own_rows_finalizer_may_not_fail,
    residue_joins_private_inputs_and_keeps_open_entries_unrestricted,
    wf_pointer_root_refuses_cycles_and_charges_depth_budget,
    injected_native_entry_failure_reaches_direct_callers,
    mechanical_drop_proof_stops_at_handles_and_finalizers,
    residue_admits_byte_step_into_vector_places,
    capture::capture_frame_homes_what_is_live_across_each_site,
    frame::frame_refunds_consume_only_the_admitted_charge,
    frame::returnable_calls_use_the_partition_type_numbers,
    frame::frame_obligations_require_refund_edges_for_nested_drop_failures,
    metering::metering_requires_a_step_on_each_source_loop_path,
    metering::metering_requires_a_step_before_recursive_descent,
    metering::repeat::metering_checks_the_bound_and_precharge_of_a_scalar_repeat,
    metering::sum_to_requires_its_user_loop_charge,
    metering::repeat::strict_accepts_a_byte_fill_bounded_by_the_prepaid_ssa_count,
    metering::repeat::aggregate_repeat_pays_for_the_logical_size_of_each_copied_element,
    metering::repeat::a_dynamic_fill_is_paid_by_a_saturating_charge_on_its_count,
    metering::repeat::a_checked_end_bounds_a_fill_paid_for_its_count,
    metering::repeat::a_zero_sized_repeat_is_an_unpaid_cycle_until_its_instance_drops_it,
    metering::a_clear_consumes_one_successful_copy_precharge,
    metering::strict_checks_mutual_calls_across_function_bodies,
    metering::strict_checks_sha_block_bytes_even_in_a_stepped_body,
    metering::slot_cursor_needs_a_paid_bound_and_positive_nonwrapping_progress,
    metering::failure_drain_uses_the_initialized_allocation_and_its_paid_count,
    metering::prepaid_phases_share_one_nonwrapping_cursor,
    metering::fused_room_binds_the_copy_to_one_fill,
    metering::residue_projects_the_native_row_of_an_option_view,
    provenance::lent_frame_capacity_is_bounded_by_the_frame_slot,
    provenance::lent_frame_carrier_index_cannot_pass_the_slot,
    provenance::derived_address_keeps_the_byte_step_access_width,
    provenance::descriptor_byte_steps_are_refused,
    provenance::computed_static_byte_steps_are_refused,
    provenance::stores_through_a_static_carrier_are_refused,
    provenance::stores_through_a_slice_of_a_static_carrier_are_refused,
    provenance::stores_through_a_maybe_static_carrier_are_refused,
    provenance::length_read_before_a_shortening_store_does_not_bound_the_index,
    provenance::length_read_before_grow_does_not_bound_the_index,
    provenance::nested_carrier_length_fact_does_not_cross_row_indices,
    provenance::indexed_record_sibling_carriers_do_not_share_length_facts,
    provenance::loop_rebound_row_index_forgets_element_must_facts,
    provenance::a_map_writes_its_groups_only_through_its_own_carrier,
    provenance::writer_region_control_state_has_no_address,
    provenance::writer_region_forwarding_preserves_the_loan_and_type,
    writer_region::a_published_text_window_only_lends_read_access_to_its_bytes,
    own_modes::a_plain_copy_of_owning_bytes_is_refused,
    own_modes::a_scoped_row_escapes_no_frame,
    own_modes::a_pointer_parameter_states_its_mode,
    own_modes::a_mut_carrier_has_one_holder,
    own_modes::region_buffer_and_anchor_guards,
];

const SOURCES: &[(&str, &str)] = &[
    ("wf.rs", include_str!("../wf.rs")),
    ("wf/carrier.rs", include_str!("../wf/carrier.rs")),
    ("wf/alloc_size.rs", include_str!("../wf/alloc_size.rs")),
    ("wf/available.rs", include_str!("../wf/available.rs")),
    ("wf/closed.rs", include_str!("../wf/closed.rs")),
    ("wf/columns.rs", include_str!("../wf/columns.rs")),
    ("wf/constant.rs", include_str!("../wf/constant.rs")),
    ("wf/descriptor.rs", include_str!("../wf/descriptor.rs")),
    ("wf/entry.rs", include_str!("../wf/entry.rs")),
    ("wf/error.rs", include_str!("../wf/error.rs")),
    ("wf/facts.rs", include_str!("../wf/facts.rs")),
    (
        "wf/facts/analysis.rs",
        include_str!("../wf/facts/analysis.rs"),
    ),
    ("wf/facts/check.rs", include_str!("../wf/facts/check.rs")),
    (
        "wf/facts/helpers.rs",
        include_str!("../wf/facts/helpers.rs"),
    ),
    ("wf/facts/lemmas.rs", include_str!("../wf/facts/lemmas.rs")),
    (
        "wf/facts/readonly.rs",
        include_str!("../wf/facts/readonly.rs"),
    ),
    ("wf/frame.rs", include_str!("../wf/frame.rs")),
    ("wf/ledger.rs", include_str!("../wf/ledger.rs")),
    ("wf/metering.rs", include_str!("../wf/metering.rs")),
    (
        "wf/metering/bulk.rs",
        include_str!("../wf/metering/bulk.rs"),
    ),
    (
        "wf/metering/cursor.rs",
        include_str!("../wf/metering/cursor.rs"),
    ),
    (
        "wf/metering/cursor/drain.rs",
        include_str!("../wf/metering/cursor/drain.rs"),
    ),
    (
        "wf/metering/cursor/phases.rs",
        include_str!("../wf/metering/cursor/phases.rs"),
    ),
    (
        "wf/metering/repeat.rs",
        include_str!("../wf/metering/repeat.rs"),
    ),
    (
        "wf/metering/scopes.rs",
        include_str!("../wf/metering/scopes.rs"),
    ),
    ("wf/own.rs", include_str!("../wf/own.rs")),
    ("wf/own/acts.rs", include_str!("../wf/own/acts.rs")),
    ("wf/own/drops.rs", include_str!("../wf/own/drops.rs")),
    ("wf/own/modes.rs", include_str!("../wf/own/modes.rs")),
    (
        "wf/own/stale/act.rs",
        include_str!("../wf/own/stale/act.rs"),
    ),
    (
        "wf/own/stale/capture_words.rs",
        include_str!("../wf/own/stale/capture_words.rs"),
    ),
    (
        "wf/own/stale/input_regions.rs",
        include_str!("../wf/own/stale/input_regions.rs"),
    ),
    ("wf/own_flow.rs", include_str!("../wf/own_flow.rs")),
    ("wf/own_names.rs", include_str!("../wf/own_names.rs")),
    (
        "wf/own_names/anchors.rs",
        include_str!("../wf/own_names/anchors.rs"),
    ),
    (
        "wf/own_names/origins.rs",
        include_str!("../wf/own_names/origins.rs"),
    ),
    (
        "wf/own_names/rows.rs",
        include_str!("../wf/own_names/rows.rs"),
    ),
    ("wf/own_proof.rs", include_str!("../wf/own_proof.rs")),
    ("wf/places.rs", include_str!("../wf/places.rs")),
    (
        "wf/private_kernel.rs",
        include_str!("../wf/private_kernel.rs"),
    ),
    ("wf/raised.rs", include_str!("../wf/raised.rs")),
    ("wf/roots.rs", include_str!("../wf/roots.rs")),
    ("wf/signatures.rs", include_str!("../wf/signatures.rs")),
    ("wf/simd.rs", include_str!("../wf/simd.rs")),
    ("wf/writers.rs", include_str!("../wf/writers.rs")),
    ("wf/written.rs", include_str!("../wf/written.rs")),
];

fn sites(source: &str) -> BTreeMap<(u32, u32), String> {
    let mut sites = BTreeMap::new();
    for (i, line) in source.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for (at, call) in line
            .match_indices("need(")
            .chain(line.match_indices("refuse("))
        {
            let before = line[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                || line[..at].ends_with("fn ")
            {
                continue;
            }
            let offset = source.lines().take(i).map(|l| l.len() + 1).sum::<usize>() + at;
            let message = source[offset + call.len()..]
                .split('"')
                .nth(1)
                .unwrap_or_default();
            let column = line[..at].chars().count() + 1;
            sites.insert((i as u32 + 1, column as u32), message.to_string());
        }
    }
    sites
}

fn source(site: Site) -> Option<&'static str> {
    let file = site.file().replace('\\', "/");
    SOURCES
        .iter()
        .map(|&(path, _)| path)
        .find(|path| file.ends_with(&format!("src/{path}")))
}

#[test]
fn every_wf_guard_refuses_a_body_no_other_guard_refuses() {
    let recorded = recording(|| {
        let own = own_proof::TESTS.iter().map(|&(_, _, test)| test);
        CORPUS.iter().copied().chain(own).for_each(|test| test());
    });
    let sites: BTreeMap<_, _> = SOURCES
        .iter()
        .flat_map(|&(path, text)| {
            sites(text)
                .into_iter()
                .map(move |((line, column), message)| ((path, line, column), message))
        })
        .collect();
    let mut reached: BTreeMap<(&str, u32, u32), (Site, Vec<usize>)> = BTreeMap::new();
    let mut outcomes = Vec::with_capacity(recorded.len());
    for (i, module) in recorded.iter().enumerate() {
        let (outcome, fired) = replay(module, None);
        for site in fired {
            let path = source(site).unwrap_or_else(|| panic!("{site} refused outside wf"));
            let key = (path, site.line(), site.column());
            assert!(
                sites.contains_key(&key),
                "{site} refused but is no need( or refuse( call the scan found"
            );
            let (_, at) = reached.entry(key).or_insert((site, Vec::new()));
            if at.last() != Some(&i) {
                at.push(i);
            }
        }
        outcomes.push(outcome);
    }
    let (mut unreached, mut redundant) = (Vec::new(), Vec::new());
    for (&(path, line, column), message) in &sites {
        let Some(&(site, ref modules)) = reached.get(&(path, line, column)) else {
            unreached.push(format!("{path}:{line}: {message}"));
            continue;
        };
        let killed = modules
            .iter()
            .any(|&i| replay(&recorded[i], Some(site)).0 != outcomes[i]);
        if !killed {
            redundant.push(format!("{path}:{line}: {message}"));
        }
    }
    assert!(
        unreached.is_empty() && redundant.is_empty(),
        "{} of {} guards over {} bodies: no body reaches {}:\n{}\nsilencing changes no outcome for {}:\n{}",
        unreached.len() + redundant.len(),
        sites.len(),
        recorded.len(),
        unreached.len(),
        unreached.join("\n"),
        redundant.len(),
        redundant.join("\n"),
    );
}
