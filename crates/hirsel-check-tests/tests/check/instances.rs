use super::request;
use hirsel_core_driver::{Driver, InstanceStop, Meter, collect_instances};
use hirsel_core_eval as eval;
use hirsel_core_ids::DefPath;

#[test]
fn instance_collection_is_finite_deduplicated_and_order_independent() {
    use hirsel_core_ids::ContentHash;
    use hirsel_core_ir::Identity;
    let definition = |name: &str| DefPath::from_full(&format!("app@1/main/{name}")).unwrap();
    let key = |name: &str| Identity::plain(definition(name));
    let a = key("a");
    let b = key("b");
    let leaf = key("leaf");
    let edges = |k: &Identity| {
        Ok(if *k == a || *k == b {
            vec![leaf.clone(), leaf.clone()]
        } else {
            vec![]
        })
    };
    assert_eq!(
        collect_instances(
            [a.clone(), b.clone()],
            hirsel_core_driver::InstanceLimit::fixed(3),
            edges
        )
        .unwrap(),
        collect_instances(
            [b.clone(), a.clone()],
            hirsel_core_driver::InstanceLimit::fixed(3),
            edges
        )
        .unwrap()
    );
    let root = Identity {
        definition: definition("growing"),
        dictionaries: vec![],
        closures: vec![ContentHash([0; 32])],
    };
    let stop = collect_instances([root], hirsel_core_driver::InstanceLimit::fixed(8), |key| {
        let mut next = key.clone();
        next.closures[0] = ContentHash::of_parts("list", [&key.closures[0].0[..]]);
        Ok(vec![next])
    })
    .unwrap_err();
    assert!(matches!(
        stop,
        InstanceStop::Resource {
            limit: hirsel_core_driver::InstanceLimit {
                count: 8,
                setting: None
            },
            ..
        }
    ));
}

#[test]
fn incomplete_source_is_not_an_emittable_instance() {
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(
            request("fn root() -> u64 { let _ = b\"bytes\"; 42 }\n", dir.path()),
            &mut Meter::new(false),
        )
        .unwrap();
    assert!(!product.incomplete.is_empty());
    let key = hirsel_core_ir::Identity::plain(DefPath::from_full("app@1/main/root").unwrap());
    assert!(matches!(
        product.instances([key], hirsel_core_driver::InstanceLimit::fixed(8)),
        Err(InstanceStop::Incomplete { .. })
    ));
}

#[test]
fn indirect_instances_follow_the_values_function_references() {
    let dir = tempfile::tempdir().unwrap();
    let product = Driver::new(hirsel_compiler_id::IDENTITY).check(request(
        "fn leaf(x: u64) -> u64 { x + 1 }\nfn apply(cb: fn(u64) -> u64, x: u64) -> u64 { cb(x) }\nfn root() -> u64 { let cb: fn(u64) -> u64 = leaf; apply(cb, 41) }\n",
        dir.path()), &mut Meter::new(false)).unwrap();
    assert!(product.accepted());
    let root = hirsel_core_ir::Identity::plain(DefPath::from_full("app@1/main/root").unwrap());
    let instances = product
        .instances([root], hirsel_core_driver::InstanceLimit::fixed(8))
        .unwrap();
    assert_eq!(
        instances
            .iter()
            .map(|i| i.definition.0.name.as_str())
            .collect::<Vec<_>>(),
        ["apply", "leaf", "root"]
    );
}

/// Separate definition units must preserve generic calls and function values.
/// The oracle is 20 + 21 + 1. Two definitions claiming the same code variant
/// while returning different values are a link conflict.
#[test]
fn joined_units_preserve_calls_and_refuse_conflicting_variants() {
    use hirsel_core_ir::{Identity, Inst};
    use hirsel_core_materialize::{Unit, join};
    let dir = tempfile::tempdir().unwrap();
    let source = "type Pair { x: u64, y: u64 }\nfn id[T](take x: T) -> T { x }\nfn later() -> u64 { let p = id(Pair(x: 20, y: 21)); p.x + p.y }\nfn answer() -> u64 { let f = fn() -> u64 { later() }; id(f()) + 1 }\n";
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(request(source, dir.path()), &mut Meter::new(false))
        .unwrap();
    assert!(
        product.accepted(),
        "{:?} {:?}",
        product.diagnostics,
        product.incomplete
    );
    let identity = Identity::plain(DefPath::from_full("app@1/main/answer").unwrap());
    let units = product
        .units(
            [identity.clone()],
            hirsel_core_driver::InstanceLimit::fixed(65_536),
        )
        .unwrap();
    let modules = units.modules().unwrap();
    let (joined, entry) = join(&modules, &identity).unwrap();
    hirsel_core_ir::wf::module(&joined).unwrap();
    assert_eq!(
        eval::run(&joined, entry, &[], 1_000_000).outcome,
        eval::Outcome::Returned(vec![42])
    );
    let root = modules.iter().find(|u| *u.identity == identity).unwrap();
    let mut a = root.module.clone();
    a.code_variants.insert(root.function, identity.digest());
    let mut b = a.clone();
    let body = b.functions[root.function.index()].body.as_mut().unwrap();
    let constant = body
        .insts
        .iter_mut()
        .find_map(|i| match i {
            Inst::Const { bits, .. } if *bits == 1 => Some(bits),
            _ => None,
        })
        .unwrap();
    *constant = 2;
    let conflict = [
        Unit {
            module: &a,
            ..*root
        },
        Unit {
            module: &b,
            ..*root
        },
    ];
    assert!(
        join(&conflict, &identity)
            .unwrap_err()
            .contains("conflicting code identity")
    );
}
