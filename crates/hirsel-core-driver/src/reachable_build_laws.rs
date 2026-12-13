//! A build's reachable set over refused, incomplete and declaration-only
//! callees: what it refuses, censuses and reports first.
use super::*;

#[test]
fn reachable_build_refuses_and_censuses_the_incomplete_callee() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn answer() -> u8 { unfinished() }\nfn unfinished() -> u8 { let _ = b\"bytes\"; 7u8 }\nfn unused[T](take x: T) -> T { x }\n";
    let entry = DefPath::from_full("app@1/main/answer").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let reachable = product.reachable(&entry, Limit::fixed(64)).unwrap();
    assert!(!reachable.accepted());
    let stopped = reachable.require().unwrap_err().to_string();
    assert!(stopped.contains("unfinished"), "{stopped}");
    assert!(
        reachable
            .first_stops
            .iter()
            .any(|s| s.definition == "app@1/main/unfinished")
    );
    assert!(
        !reachable
            .first_stops
            .iter()
            .any(|s| s.definition == "app@1/main/unused")
    );
    assert_eq!(reachable.census().values().sum::<usize>(), 1);
}

/// Bug: a caller whose body stops at a callee with a refused signature has no
/// native product of its own, and the build reported that internal stop (the
/// caller sorts first) in place of the callee's refusal and its location.
#[test]
fn reachable_build_reports_the_refusal_ahead_of_the_instance_stop_it_causes() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn answer() -> u8 { zeta(7u8) }\nfn zeta(x: Missing) -> u8 { 7u8 }\n";
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let reachable = product
        .reachable(
            &DefPath::from_full("app@1/main/answer").unwrap(),
            Limit::fixed(64),
        )
        .unwrap();
    let stopped = reachable.require().unwrap_err().to_string();
    assert!(
        stopped.starts_with("check: app@1/main/zeta: app@1/main:2:12-19: LANG-7 "),
        "{stopped}"
    );
}

#[test]
fn reachable_build_keeps_refusals_in_named_signature_declarations() {
    // The declaration's refusal is kept wherever the declaration sits in its file.
    for source in [
        "type Broken = Missing\nfn inspect(x: Broken) -> u8 { 7u8 }\nfn answer() -> u8 { inspect(7u8) }\n",
        "fn inspect(x: Broken) -> u8 { 7u8 }\nfn answer() -> u8 { inspect(7u8) }\ntype Broken = Missing\n",
    ] {
        reachable_build_keeps_the_declaration_refusal(source);
    }
}
fn reachable_build_keeps_the_declaration_refusal(source: &str) {
    let dir = tempfile::tempdir().unwrap();
    let entry = DefPath::from_full("app@1/main/answer").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let reachable = product.reachable(&entry, Limit::fixed(64)).unwrap();
    assert!(!reachable.accepted());
    assert!(!reachable.diagnostics.is_empty());
    assert!(reachable.declares(&DefPath::from_full("app@1/main/Broken").unwrap()));
    assert!(
        reachable
            .first_stops
            .iter()
            .any(|s| s.definition == "app@1/main/Broken")
    );
}

#[test]
fn reachable_census_retains_a_named_function_without_a_native_body() {
    let dir = tempfile::tempdir().unwrap();
    let mut req = request("fn answer() -> u8 { external() }\n", dir.path());
    let library = dir.path().join("core.hirsel");
    std::fs::write(&library, "pub fn external() -> u8\n").unwrap();
    add_core_signature(&mut req, library, "core");
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(req, &mut Meter::new(false))
        .unwrap();
    let reachable = product
        .reachable(
            &DefPath::from_full("app@1/main/answer").unwrap(),
            Limit::fixed(64),
        )
        .unwrap();
    assert!(!reachable.accepted());
    assert!(
        reachable
            .first_stops
            .iter()
            .any(|s| s.definition == "core@1/core/external"
                && s.construct.contains("only a declaration is available"))
    );
    let error = reachable.require().unwrap_err().to_string();
    assert!(error.contains("core@1/core:1:"), "{error}");
    assert!(error.contains("only a declaration is available"), "{error}");
}
