#[test]
fn revision_cross_module_and_recursive_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let main_source = "fn caller() -> u64 { leaf.value() }\n\
                       fn a(x: u64) -> u64 { if x == 0 { 7 } else { b(x - 1) } }\n\
                       fn b(x: u64) -> u64 { if x == 0 { 7 } else { a(x - 1) } }\n\
                       fn sibling() -> u64 { 9 }\n\
                       pub fn main() -> Result[(), Exit] { if caller() + a(1) + sibling() == 23 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
    let roots = ["main", "caller", "a", "b", "sibling"]
        .map(|name| Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap()));
    let leaf = Identity::plain(DefPath::from_full("app@1/leaf/value").unwrap());
    let measure = |source: &str, leaf_value: u64| {
        let file = dir.path().join("leaf.hirsel");
        std::fs::write(&file, format!("pub fn value() -> u64 {{ {leaf_value} }}\n")).unwrap();
        let mut request = revision_request(source, None, dir.path());
        request.inputs.packages[0]
            .sources
            .push(hirsel_core_resolve::ModuleSource {
                package_path: None,
                foreign: None,
                captured: None,
                file,
                modules: vec!["leaf".into()],
                signatures: false,
            });
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let units = product
            .units(
                [roots[0].clone()],
                hirsel_core_driver::InstanceLimit::fixed(4096),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        let body_and_address = |root: &Identity| {
            let unit = modules.iter().find(|unit| unit.identity == root).unwrap();
            let body = hirsel_core_ir::normal::encode(unit.module, unit.function).hash();
            (body, units.address(root).unwrap())
        };
        let result = [
            body_and_address(&roots[0]),
            body_and_address(&roots[1]),
            body_and_address(&roots[2]),
            body_and_address(&roots[3]),
            body_and_address(&roots[4]),
            body_and_address(&leaf),
        ];
        for root in [&roots[2], &roots[3]] {
            let from_member = product
                .units(
                    [root.clone()],
                    hirsel_core_driver::InstanceLimit::fixed(4096),
                )
                .unwrap();
            assert_eq!(from_member.address(&roots[2]), Some(result[2].1));
            assert_eq!(from_member.address(&roots[3]), Some(result[3].1));
        }
        result
    };
    let before = measure(main_source, 7);
    let after_leaf = measure(main_source, 8);
    for i in [0, 1] {
        assert_eq!(before[i].0, after_leaf[i].0, "D3 caller body is local");
        assert_ne!(
            before[i].1, after_leaf[i].1,
            "D3 caller address follows the binding"
        );
    }
    assert_ne!(before[5].0, after_leaf[5].0);
    assert_ne!(before[5].1, after_leaf[5].1);
    assert_eq!(before[2..5], after_leaf[2..5]);
    let after_b = measure(
        &main_source.replace(
            "fn b(x: u64) -> u64 { if x == 0 { 7 }",
            "fn b(x: u64) -> u64 { if x == 0 { 8 }",
        ),
        7,
    );
    assert_eq!(before[2].0, after_b[2].0, "D4 a's body is local");
    assert_ne!(
        before[2].1, after_b[2].1,
        "D4 a follows its recursive group"
    );
    assert_ne!(before[3].0, after_b[3].0);
    assert_ne!(before[3].1, after_b[3].1);
    assert_eq!(before[4..], after_b[4..]);
}

#[test]
fn revision_s51_maker_changes_the_binding_and_survives_an_image() {
    let dir = tempfile::tempdir().unwrap();
    let case = revision_cases()
        .into_iter()
        .find(|case| case.name.starts_with("s51 "))
        .unwrap();
    let std = revision_std(Std::Tree, dir.path(), "base").unwrap();
    let edited = revision_std(case.std.1, dir.path(), "edit").unwrap();
    let product = |std: &Path, store: &Path| {
        let mut request = revision_request(case.a, Some(std), dir.path());
        request.store = store.to_owned();
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        product
    };
    let source = product(&std, &dir.path().join("source"));
    let edit = product(&edited, &dir.path().join("edited"));
    let image = prebuild_std(&dir.path().join("image"));
    let request = revision_request(case.a, Some(&std), dir.path());
    let (image_build, _) = prebuild_check(
        &image,
        &dir.path().join("installed-check"),
        vec![request.inputs.packages[0].clone()],
        Some("app@1/main/main"),
    );
    let main = Identity::plain(DefPath::from_full("app@1/main/main").unwrap());
    let entry = Identity::plain(DefPath::from_full("app@1/main/entry").unwrap());
    let maker = Identity::plain(DefPath::from_full("std@1/codec/of_u64").unwrap());
    let facts = |product: &CheckProduct| {
        let units = product
            .units(
                [main.clone()],
                hirsel_core_driver::InstanceLimit::fixed(65_536),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        [&main, &entry, &maker].map(|root| {
            let unit = modules.iter().find(|unit| unit.identity == root).unwrap();
            let body = hirsel_core_ir::normal::encode(unit.module, unit.function);
            let slots = body
                .slots
                .iter()
                .map(|slot| slot.identity(unit.module))
                .collect::<Vec<_>>();
            (body.hash(), units.address(root).unwrap(), slots)
        })
    };
    let before = facts(&source);
    let after = facts(&edit);
    assert!(
        before[1].2.contains(&maker),
        "D2 type-selected maker is a slot"
    );
    assert_eq!(before[1].0, after[1].0, "D2 caller body stays local");
    assert_ne!(before[2].0, after[2].0, "D2 selected maker body changed");
    assert_ne!(before[2].1, after[2].1, "D2 selected maker address changed");
    assert_ne!(
        before[1].1, after[1].1,
        "D2 caller address followed the maker"
    );
    assert_ne!(
        source.root, image_build.root,
        "A8 the pre-check root differs"
    );
    assert!(!image_build.definitions.contains_key(&maker.definition));
    assert!(
        image_has_body(image_build.image.as_ref().unwrap(), &maker.definition).unwrap(),
        "A8 the maker is supplied by the installed image"
    );
    assert_eq!(
        before,
        facts(&image_build),
        "A8 image and source body, slots, and address agree"
    );
}

#[test]
fn revision_retargeting_is_in_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let original = "fn f() -> i64 { 8 }\nfn g() -> i64 { 3 }\nfn diff() -> i64 { f() - g() }\n\
        pub fn main() -> Result[(), Exit] { if diff() > 0 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
    let diff = Identity::plain(DefPath::from_full("app@1/main/diff").unwrap());
    let check = |app: &str| {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                revision_request(app, None, dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let units = product
            .units(
                [diff.clone()],
                hirsel_core_driver::InstanceLimit::fixed(4096),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        let owner = modules.iter().find(|unit| *unit.identity == diff).unwrap();
        let body = hirsel_core_ir::normal::encode(owner.module, owner.function).hash();
        let leaves = modules
            .iter()
            .filter(|unit| unit.identity != &diff)
            .map(|unit| (unit.identity.clone(), units.address(unit.identity).unwrap()))
            .collect::<BTreeMap<_, _>>();
        let order = if app.contains("g() - f()") {
            ["g", "f"]
        } else {
            ["f", "g"]
        };
        let mut group = b"HIRGROUP\0\x02\x00\x01".to_vec();
        group.extend_from_slice(&body.0);
        group.push(2);
        for name in order {
            let leaf = Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap());
            group.push(1);
            group.extend_from_slice(&leaves[&leaf].0);
        }
        let group = ContentHash::of_parts(hirsel_core_ir::address::GROUP_HASH_DOMAIN, [&group[..]]);
        let mut member = [0; 36];
        member[..32].copy_from_slice(&group.0);
        let expected = ContentHash::of_parts("hirsel.code-address.v1", [&member[..]]);
        assert_eq!(
            units.address(&diff),
            Some(expected),
            "A9 group uses canonical slot order"
        );
        (body, units.address(&diff).unwrap(), leaves)
    };
    let (a, b) = (
        check(original),
        check(&original.replace("f() - g()", "g() - f()")),
    );
    assert_eq!(
        a.2, b.2,
        "D9 the same identities and leaf addresses are reached"
    );
    assert_ne!(a.0, b.0, "D9 the first use names a different slot");
    assert_ne!(a.1, b.1);
}

fn revision_warm_slot_order_is_current() {
    let dir = tempfile::tempdir().unwrap();
    let a = "fn z() -> u64 { 7 }\nfn a() -> u64 { 1 }\nfn p() -> u64 { z() - a() }\n\
             pub fn main() -> Result[(), Exit] { if p() == 6 { Ok(()) } else { Error(Exit(status: 1)) } }\n\
             pub fn alt() -> Result[(), Exit] { if p() == 7 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
    let b = a.replace("z() -> u64 { 7 }", "z() -> u64 { 8 }");
    let identity =
        |name: &str| Identity::plain(DefPath::from_full(&format!("app@1/main/{name}")).unwrap());
    let p = identity("p");
    let (z, leaf_a) = (identity("z"), identity("a"));
    let options = native_options(Backend::Cranelift, dir.path());
    let check = |source: &str, entry: &DefPath| {
        let mut request = revision_request(source, None, dir.path());
        request.entry = Some(entry.clone());
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(request, &mut Meter::new(false))
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        product
    };
    let main = identity("main").definition;
    let alt = identity("alt").definition;
    let first = check(a, &main);
    let built = first.build(&main, &options).unwrap();
    assert_eq!(
        Command::new(&built.executable).status().unwrap().code(),
        Some(0)
    );
    let old = first
        .units([p.clone()], hirsel_core_driver::InstanceLimit::fixed(4096))
        .unwrap()
        .address(&p)
        .unwrap();
    for (entry, is_expansion) in [(&alt, false), (&main, true)] {
        let current = check(&b, entry);
        let mut reached = current.reachable_objects(entry, &options).unwrap();
        let prior = reach_record(&reached).and_then(|r| r.prior.as_ref());
        let (body, slots) = if is_expansion {
            let row = materialized(&reached).table[&p];
            let row = prior.unwrap().entry(row as usize);
            (row.body, &row.slots)
        } else {
            let hit = &materialized(&reached).hits[&p];
            (hit.body, &hit.slots)
        };
        assert_eq!(
            slots,
            &[z.clone(), leaf_a.clone()],
            "A9 exact slot order from the warm record"
        );
        let bound = materialized(&reached)
            .addresses(reached.require().unwrap(), prior)
            .unwrap();
        // Hand framing for a singleton with External(z) then External(a).
        let mut bytes = b"HIRGROUP\0\x02\x00\x01".to_vec();
        bytes.extend_from_slice(&body.0);
        bytes.push(2);
        for target in [&z, &leaf_a] {
            bytes.push(1);
            bytes.extend_from_slice(&bound[target].0);
        }
        let group = ContentHash::of_parts(hirsel_core_ir::address::GROUP_HASH_DOMAIN, [&bytes[..]]);
        let mut member = [0; 36];
        member[..32].copy_from_slice(&group.0);
        let expected = ContentHash::of_parts("hirsel.code-address.v1", [&member[..]]);
        assert_eq!(
            bound[&p], expected,
            "A9 warm slots rebind in the current graph"
        );
        assert_ne!(
            bound[&p], old,
            "A9 callee edit invalidates the prior address"
        );
        let cold = current
            .units([p.clone()], hirsel_core_driver::InstanceLimit::fixed(4096))
            .unwrap();
        assert_eq!(cold.address(&p), Some(expected));
        let built = current
            .build_objects(entry, &mut reached, &options)
            .unwrap();
        assert_eq!(
            Command::new(&built.executable).status().unwrap().code(),
            Some(i32::from(is_expansion))
        );
    }
}

#[test]
fn revision_parser_and_source_keys_are_distinct_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = Identity::plain(DefPath::from_full("app@1/main/entry").unwrap());
    let measure = |case: &str, changed: &DefPath| {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                revision_request(case, None, dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let key = product.demand_body(changed).unwrap().record;
        let units = product
            .units(
                [root.clone()],
                hirsel_core_driver::InstanceLimit::fixed(4096),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        let (module, function) = hirsel_core_materialize::join(&modules, &root).unwrap();
        let address = units.address(&root).unwrap();
        (
            key,
            address,
            hirsel_core_eval::run(&module, function, &[], 4096).outcome,
        )
    };
    for case in revision_cases().into_iter().filter(|case| {
        ["s01 ", "c01 ", "c02 ", "c04 "]
            .into_iter()
            .any(|prefix| case.name.starts_with(prefix))
    }) {
        let changed = if case.name.starts_with("c02 ") {
            DefPath::from_full("app@1/main/helper").unwrap()
        } else {
            root.definition.clone()
        };
        let a = measure(case.a, &changed);
        let b = measure(case.b, &changed);
        assert_ne!(a.0, b.0, "{} varied the pre-check record", case.name);
        match case.expect {
            Revision::Equal => {
                assert_eq!(a.2, b.2, "{} equivalent execution", case.name);
                assert_eq!(
                    a.1, b.1,
                    "{} A3 source record is not the address",
                    case.name
                );
            }
            Revision::Differ => {
                assert_ne!(
                    a.2, b.2,
                    "{} independent D1 evaluator difference",
                    case.name
                );
                assert_ne!(
                    a.1, b.1,
                    "{} D1 different parse reaches different code",
                    case.name
                );
            }
        }
    }
}

#[test]
fn revision_opaque_identity_ignores_unreached_items() {
    let dir = tempfile::tempdir().unwrap();
    let main = Identity::plain(DefPath::from_full("app@1/main/main").unwrap());
    let measure = |source| {
        let product = Driver::new(hirsel_compiler_id::IDENTITY)
            .check(
                revision_request(source, None, dir.path()),
                &mut Meter::new(false),
            )
            .unwrap();
        assert!(
            product.accepted(),
            "{:?} {:?}",
            product.diagnostics,
            product.incomplete
        );
        let units = product
            .units(
                [main.clone()],
                hirsel_core_driver::InstanceLimit::fixed(4096),
            )
            .unwrap();
        let modules = units.modules().unwrap();
        let (module, function) = hirsel_core_materialize::join(&modules, &main).unwrap();
        let report = hirsel_core_eval::run(&module, function, &[], 4096);
        (product.root, units.address(&main).unwrap(), report.outcome)
    };
    for case in revision_cases()
        .into_iter()
        .filter(|case| case.name.starts_with("i1 ") || case.name.starts_with("i2 "))
    {
        let a = measure(case.a);
        let b = measure(case.b);
        assert_ne!(a.0, b.0, "{} changed the source", case.name);
        assert_eq!(a.2, b.2, "{} observed equal returns", case.name);
        assert_eq!(
            a.1, b.1,
            "{} I1 an opaque descriptor reads its own identity",
            case.name
        );
    }
}
