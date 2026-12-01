//! LANG-16 loop bounds over a case's packages.

#[test]
fn stated_loops_cover_own_and_test_sources_only() {
    let case = crate::repo().join("core/front/cases/rules/LANG-16-stated-loops.hirsel");
    let failures = crate::cases::run_case(&case);
    assert!(failures.is_empty(), "{failures:#?}");
}
