#[test]
fn numeric_float_controls() {
    let failures = run_case(&root().join("cases/body/numeric-float.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn float_contract() {
    let failures = run_case(&root().join("cases/body/float-unary.hirsel"));
    assert!(failures.is_empty(), "{failures:#?}");
}
