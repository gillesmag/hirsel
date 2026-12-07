use super::{root, run_case};

#[test]
fn capture_families_and_refusals() {
    let body = root().join("cases/body");
    let mut failures = run_case(&body.join("callable-capture-families.hirsel"));
    failures.extend(run_case(
        &body.join("closures-own-communication-refused.hirsel"),
    ));
    failures.extend(run_case(&root().join("cases/decls/callable-kinds.hirsel")));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn dynamic_plain_callable_fits() {
    let mut failures = vec![];
    for name in [
        "callable-dynamic-plain-fit",
        "callable-dynamic-plain-mut-own-refused",
        "callable-dynamic-plain-mut-scoped-refused",
    ] {
        failures.extend(run_case(
            &root().join("cases/body").join(format!("{name}.hirsel")),
        ));
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn scoped_callable_return_contracts() {
    let mut failures = vec![];
    for name in [
        "callable-returned-environment-refused",
        "callable-returned-call-refused",
        "callable-returned-alias-refused",
        "callable-returned-descriptor-refused",
        "callable-returned-descriptors",
        "callable-outer-environment",
    ] {
        failures.extend(run_case(
            &root().join("cases/body").join(format!("{name}.hirsel")),
        ));
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn scoped_callable_environment_placement() {
    let mut failures = vec![];
    for name in [
        "callable-scoped-placement",
        "callable-written-anchor",
        "callable-written-anchor-refused",
        "callable-scoped-mode-gap",
        "callable-mut-captured-reset-gap",
        "callable-captured-replaced-refused",
        "closures-zero-sized-mut",
    ] {
        failures.extend(run_case(
            &root().join("cases/body").join(format!("{name}.hirsel")),
        ));
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn captured_callbacks_use_current_descriptors() {
    let mut failures = run_case(&root().join("cases/body/callable-captured-current.hirsel"));
    failures.extend(run_case(
        &root().join("cases/body/callable-captured-replaced-refused.hirsel"),
    ));
    failures.extend(run_case(
        &root().join("cases/body/callable-local-nested-mode-refused.hirsel"),
    ));
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn written_anchor_activation_refusals() {
    let path = root().join("cases/body/callable-written-anchor-activation-refused.hirsel");
    assert_eq!(run_case(&path), Vec::<String>::new());
}

#[test]
fn ignored_parameters() {
    let failures = run_case(&root().join("cases/body/ignored-parameters.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn reserved_parameter_names() {
    let failures = run_case(&root().join("cases/body/reserved-parameter-names.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn scoped_result_mapping_boundary() {
    let failures = run_case(&root().join("cases/body/own-19-txrows-result-mapping.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
