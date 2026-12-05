use super::*;

/// Each test of `tests/own*.rs`: its file, its name and the test.
const TESTS: &[(&str, &str, fn())] = &[
    (
        "own",
        "ownership_rejects_a_drop_repeated_on_its_failure_edge",
        own::ownership_rejects_a_drop_repeated_on_its_failure_edge,
    ),
    (
        "own",
        "ownership_follows_a_joined_pointer_along_its_edge",
        own::ownership_follows_a_joined_pointer_along_its_edge,
    ),
    (
        "own",
        "ownership_rejects_a_view_used_after_its_anchor_is_dropped",
        own::ownership_rejects_a_view_used_after_its_anchor_is_dropped,
    ),
    (
        "own",
        "ownership_drops_a_joined_place_only_where_the_join_is_bound",
        own::ownership_drops_a_joined_place_only_where_the_join_is_bound,
    ),
    (
        "own",
        "ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write",
        own::ownership_rejects_entry_backedge_stale_flag_nonstore_flag_and_partial_write,
    ),
    (
        "own",
        "ownership_rejects_dead_anchor_and_escaping_local_returns",
        own::ownership_rejects_dead_anchor_and_escaping_local_returns,
    ),
    (
        "own",
        "wf_module_with_budget_bounds_scratch_and_deadline",
        own::wf_module_with_budget_bounds_scratch_and_deadline,
    ),
    (
        "own",
        "memmove_requires_plain_operands_and_preserves_plain_sources",
        own::memmove_requires_plain_operands_and_preserves_plain_sources,
    ),
    (
        "own",
        "mutable_call_checks_the_places_carried_by_block_parameters",
        own::mutable_call_checks_the_places_carried_by_block_parameters,
    ),
    (
        "own",
        "storage_dead_leaves_a_dropped_place_dropped",
        own::storage_dead_leaves_a_dropped_place_dropped,
    ),
    (
        "own",
        "rewriting_an_anchor_ends_the_view_at_the_write",
        own::rewriting_an_anchor_ends_the_view_at_the_write,
    ),
    (
        "own",
        "a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join",
        own::a_parameter_that_may_be_a_slot_or_a_heap_pointer_is_a_join,
    ),
    (
        "own",
        "an_edge_into_the_entry_block_keeps_each_pointer_parameter",
        own::an_edge_into_the_entry_block_keeps_each_pointer_parameter,
    ),
    (
        "own",
        "a_join_keeps_its_places_through_pointer_and_through_another_join",
        own::a_join_keeps_its_places_through_pointer_and_through_another_join,
    ),
    (
        "own",
        "a_view_reached_through_a_join_ends_with_its_anchor",
        own::a_view_reached_through_a_join_ends_with_its_anchor,
    ),
    (
        "own_remade_join",
        "a_pointer_remade_from_a_join_keeps_the_joins_state",
        own_remade_join::a_pointer_remade_from_a_join_keeps_the_joins_state,
    ),
    (
        "own_remade_join",
        "ownership_drops_a_field_handed_on_through_a_second_join_alone",
        own_remade_join::ownership_drops_a_field_handed_on_through_a_second_join_alone,
    ),
    (
        "own_view",
        "ownership_refuses_to_drop_a_copy_of_a_view_payload",
        own_view::ownership_refuses_to_drop_a_copy_of_a_view_payload,
    ),
    (
        "own_view",
        "a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it",
        own_view::a_drop_through_a_join_follows_the_flag_of_the_join_moved_into_it,
    ),
    (
        "own_view",
        "a_drop_through_a_join_reads_what_the_join_is_bound_to",
        own_view::a_drop_through_a_join_reads_what_the_join_is_bound_to,
    ),
    (
        "own_windows",
        "mutable_call_compares_byte_windows_of_one_record",
        own_windows::mutable_call_compares_byte_windows_of_one_record,
    ),
    (
        "own_windows",
        "mutable_call_keeps_a_field_inside_its_byte_window",
        own_windows::mutable_call_keeps_a_field_inside_its_byte_window,
    ),
    (
        "own_windows",
        "mutable_call_follows_byte_windows_through_a_join",
        own_windows::mutable_call_follows_byte_windows_through_a_join,
    ),
    (
        "own_windows",
        "a_dangling_view_spoils_only_its_byte_window",
        own_windows::a_dangling_view_spoils_only_its_byte_window,
    ),
    (
        "own_windows",
        "mutable_call_tells_fields_of_one_homed_record_apart",
        own_windows::mutable_call_tells_fields_of_one_homed_record_apart,
    ),
    (
        "own_windows",
        "replacing_a_frame_view_ends_its_old_borrow",
        own_windows::replacing_a_frame_view_ends_its_old_borrow,
    ),
];

/// The `#[test]` functions of each own test file, read off its source.
const SOURCES: &[(&str, &str)] = &[
    ("own", include_str!("own.rs")),
    ("own_remade_join", include_str!("own_remade_join.rs")),
    ("own_view", include_str!("own_view.rs")),
    ("own_windows", include_str!("own_windows.rs")),
];

/// `ProgFixture.lean` is the projection of every body the own tests load: `TESTS` names
/// every `#[test]` of their files, each is run to collect what it loads, and a body two
/// loads share by name and text is written once.
#[test]
fn own_proof_fixture_matches_every_own_body() {
    let listed: Vec<(&str, &str)> = TESTS.iter().map(|&(file, test, _)| (file, test)).collect();
    let mut found = Vec::new();
    for &(file, text) in SOURCES {
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            if line == "#[test]" {
                let next = lines.next().unwrap_or_default();
                let name = next
                    .trim_start_matches("pub(super) fn ")
                    .split('(')
                    .next()
                    .unwrap();
                found.push((file, name));
            }
        }
    }
    assert_eq!(
        listed, found,
        "TESTS must list every own test, in file order"
    );
    // Each body by its test and load name, the name it is written under, and the body.
    let mut cases: Vec<(String, String, Module)> = Vec::new();
    for &(_, test, run) in TESTS {
        LOADED.with_borrow_mut(|loaded| *loaded = Some((test, Vec::new())));
        run();
        let bodies = LOADED.with_borrow_mut(|loaded| loaded.take().unwrap().1);
        for (name, module) in bodies {
            if cases.iter().any(|(n, _, m)| n == &name && m == &module) {
                continue;
            }
            let count = cases.iter().filter(|(n, _, _)| n == &name).count();
            let unique = if count == 0 {
                name.clone()
            } else {
                format!("{name}_{}", count + 1)
            };
            cases.push((name, unique, module));
        }
    }
    let cases: Vec<(String, Module)> = cases.into_iter().map(|(_, n, m)| (n, m)).collect();
    let actual = wf::own_flow::proof::prog_fixture(&cases);
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../proofs/core-ir/OwnSoundness/ProgFixture.lean"
    );
    let expected = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        actual == expected,
        "ProgFixture.lean must be what own_proof.rs writes:\n<<<FIXTURE\n{actual}FIXTURE>>>"
    );
}
