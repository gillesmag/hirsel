use super::{root, run_case};

#[test]
fn explicit_generic_calls_evaluate_and_refuse() {
    let mut failures = run_case(&root().join("cases/body/explicit-generic-calls.hirsel"));
    failures.extend(run_case(
        &root().join("cases/body/diag-call-type-arguments.hirsel"),
    ));
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn literal_aggregate_call_inference() {
    let failures: Vec<_> = [
        "generic-instances",
        "call-undetermined",
        "inference-callee-path",
        "inference-aggregate-tuple",
        "inference-aggregate-record",
        "inference-aggregate-array",
        "list-literal-refused",
        "clone-scalar",
    ]
    .into_iter()
    .flat_map(|case| {
        run_case(&root().join(format!("cases/body/{case}.hirsel")))
            .into_iter()
            .map(move |failure| format!("{case}: {failure}"))
    })
    .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn option_view_presence() {
    let failures = run_case(&root().join("cases/body/option-view-presence.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn match_result_inference_preserves_pattern_loans() {
    let failures = run_case(&root().join("cases/body/match-probe-pattern-loan.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
