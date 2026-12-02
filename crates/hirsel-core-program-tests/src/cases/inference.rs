use super::{root, run_case};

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
