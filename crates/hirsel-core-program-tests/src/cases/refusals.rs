use super::{ModuleInput, NameIndex, line_col, refusal_match};
use hirsel_core_resolve::{ModuleId, Refusal};

pub(super) fn found(
    refusals: &[Refusal],
    modules: &[ModuleInput],
    index: &NameIndex,
    main: ModuleId,
) -> Vec<refusal_match::Found> {
    // A cause in the case's own file is its line:column; one in a library module
    // is that module, whose lines the case does not own.
    refusals
        .iter()
        .map(|r| refusal_match::Found {
            rule: r.rule.clone(),
            at: line_col(modules, &r.primary),
            message: r.message.clone(),
            causes: r
                .causal
                .iter()
                .map(|c| {
                    if c.site.module == main {
                        line_col(modules, &c.site)
                    } else {
                        let m = index.module_path(c.site.module);
                        format!("{}/{}", m.package.name, m.modules.join("/"))
                    }
                })
                .collect(),
            declared: r.declared.clone(),
            required: r.required.clone(),
            shape: hirsel_core_driver::diagnostics::example_shape(r),
        })
        .collect()
}

#[test]
fn derived_assertions_producer_cases() {
    for case in [
        "rules/OWN-4-derived-assertions",
        "rules/OWN-4-derived-assertions-refused",
        "decls/plain-declared",
        "body/inert-bound",
    ] {
        let failures = super::run_case(&super::root().join(format!("cases/{case}.hirsel")));
        assert!(failures.is_empty(), "{case}: {failures:?}");
    }
}

#[test]
fn lexical_value_shadowing_cases() {
    for case in ["lexical-value-shadowing", "lexical-value-shadowing-refused"] {
        let failures = super::run_case(&super::root().join(format!("cases/body/{case}.hirsel")));
        assert!(failures.is_empty(), "{case}: {failures:?}");
    }
}

#[test]
fn shaped_example_refuses_with_its_asserted_detail() {
    let failures = super::run_case(&super::root().join("cases/body/diag-missing-arm.hirsel"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn call_comparison_examples_assert_their_shapes() {
    for case in [
        "diag-call-comparison",
        "diag-call-signature",
        "diag-parameter-determined-twice",
        "indirect-refused",
        "arity",
    ] {
        let failures = super::run_case(&super::root().join(format!("cases/body/{case}.hirsel")));
        assert!(failures.is_empty(), "{case}: {failures:?}");
    }
}
