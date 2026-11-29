use super::request;
use hirsel_core_driver::{Driver, Meter};
use hirsel_core_ids::DefPath;

#[test]
fn reachable_build_ignores_unreached_bodies_and_declarations_after_disk_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn helper() -> u8 { 7u8 }\nfn answer() -> u8 { helper() }\nfn unused[T](take x: T) -> T { x }\ntype Broken = Missing\n";
    let entry = DefPath::from_full("app@1/main/answer").unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        !product.accepted(),
        "whole-package check still rejects the input"
    );
    let reachable = product.reachable(&entry, 64).unwrap();
    assert!(reachable.accepted(), "{:?}", reachable.instances);
    assert_eq!(reachable.instances.as_ref().unwrap().len(), 2);
    assert_eq!(reachable.bodies, 2);
    assert!(reachable.first_stops.is_empty());
    let cached = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(cached.rechecked.is_empty());
    assert!(!cached.accepted());
    assert!(cached.reachable(&entry, 64).unwrap().accepted());
}

/// Bug: a resource refusal stored with the product, so a build under a larger instance limit
/// is still refused from the store (or a smaller limit is served an earlier acceptance).
/// The instance limit belongs to the build, not to the stored product: the same stored
/// product is refused at limit 1 (at the second instance's definition, with the amount
/// and the limit) and accepted at 64.
#[test]
fn instance_limit_refusal_is_per_build_and_never_served_from_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn helper() -> u8 { 7u8 }\nfn answer() -> u8 { helper() }\n";
    let entry = DefPath::from_full("app@1/main/answer").unwrap();
    let first = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(first.resources.is_empty());
    let tight = first.reachable(&entry, 1).unwrap();
    assert!(!tight.accepted());
    assert!(tight.incomplete.is_empty() && tight.first_stops.is_empty());
    let [resource] = tight.resources.as_slice() else {
        panic!("{:?}", tight.resources)
    };
    let at = resource.primary.span;
    assert_eq!(&source[at.start as usize..at.end as usize], "helper");
    assert!(
        resource
            .message
            .contains("needs instance 2 past the limit of 1")
    );
    let stored = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(stored.rechecked.is_empty());
    assert!(stored.resources.is_empty());
    assert!(stored.reachable(&entry, 64).unwrap().accepted());
    assert!(!stored.reachable(&entry, 1).unwrap().resources.is_empty());
}

#[test]
fn reachable_census_follows_names_beyond_an_incomplete_entry() {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn answer() -> u8 { let _ = b\"bytes\"; unfinished() }\nfn unfinished() -> u8 { let _ = b\"bytes\"; 7u8 }\n";
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    let reachable = product
        .reachable(&DefPath::from_full("app@1/main/answer").unwrap(), 64)
        .unwrap();
    assert!(!reachable.accepted());
    assert_eq!(reachable.bodies, 2);
    assert_eq!(reachable.first_stops.len(), 2);
    assert_eq!(reachable.census().values().sum::<usize>(), 2);
}
