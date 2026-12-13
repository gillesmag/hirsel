// The debug map laws of revision_native.rs.

/// Check `app` in `dir`, build it and make its debug bundle: the built
/// revision, the module of `entry` that is assembled into its object with
/// the module hash its object key takes, and the bundle.
fn debug_side(
    app: &str,
    dir: &Path,
    (backend, optimize, root_limit): Config,
) -> (
    ContentHash,
    (Module, ContentHash),
    hirsel_core_ir::debug_bundle::DebugBundle,
) {
    use hirsel_core_ir::debug_bundle::DebugBundle;
    let product = record_check(app, &core_sources(), dir, "store");
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let options = configured(native_options(backend, dir), |configured_options| {
        configured_options.codegen = hirsel_core_ids::CodegenProfile::native_default(optimize);
        configured_options.root_limit = root_limit;
    });
    let built = product.build(&entry, &options).unwrap();
    let reached = product
        .reachable(&entry, hirsel_core_driver::InstanceLimit::fixed(256))
        .unwrap();
    let identity = Identity::plain(DefPath::from_full("app@1/main/entry").unwrap());
    let instance = materialized(&reached).get(&identity);
    let sources = product
        .native_sources(&instance.anchored_items().unwrap())
        .unwrap();
    let (_, assembled) = instance.prepare_assembly(&sources.positions()).unwrap();
    // What a development object key hashes of the module, and so what names
    // the object's `__hirsel_debug_` symbol in the executable.
    let keyed = instance.hashed_ir(&mut Vec::new()).unwrap().1;
    let bundle = product
        .debug_bundle(&entry, options.instance_limit, &options.target)
        .unwrap();
    let bytes = bundle.encode().unwrap();
    assert_eq!(DebugBundle::revision_of(&bytes), Ok(built.revision));
    let read = DebugBundle::decode(&bytes, hirsel_compiler_id::IDENTITY.0).unwrap();
    (built.revision, (assembled, keyed), read)
}

#[test]
#[ignore = "explicit native integration target"]
fn debug_map_reaches_no_revision_or_object() {
    use hirsel_core_ir::debug_bundle::DebugRows;

    let case = revision_cases()
        .into_iter()
        .find(|case| case.name == "c01 local rename")
        .unwrap();
    for config in [CRANELIFT, (Backend::Llvm, true, 1_048_576)] {
        let dir = tempfile::tempdir().unwrap();
        let [a, b] = [(case.a, "a"), (case.b, "b")].map(|(app, side)| {
            let at = dir.path().join(side);
            std::fs::create_dir_all(&at).unwrap();
            let (revision, assembled, bundle) = debug_side(app, &at, config);
            let names: BTreeSet<String> = bundle
                .map
                .functions
                .iter()
                .flatten()
                .flat_map(|function| &function.bindings)
                .map(|binding| binding.name.clone())
                .collect();
            (revision, assembled, names)
        });
        let backend = config.0;
        assert!(
            a.2.contains("n") && !a.2.contains("z") && b.2.contains("z") && !b.2.contains("n"),
            "{backend:?}: each debug map names its own local: {:?} {:?}",
            a.2,
            b.2
        );
        assert_eq!(a.0, b.0, "{backend:?}: a local's name is no revision input");
        assert!(
            a.1.0 == b.1.0,
            "{backend:?}: a local's name reaches no assembled module"
        );
        assert_eq!(
            DebugRows::of(&a.1.0),
            DebugRows::of(&b.1.0),
            "{backend:?}: the differing debug rows stay beside CoreIR"
        );
        assert_eq!(
            a.1.1, b.1.1,
            "{backend:?}: a local's name reaches no object key or debug symbol"
        );
    }
}

#[test]
#[ignore = "explicit native integration target"]
fn debug_bundle_names_statements_and_bindings() {
    use hirsel_core_ir::debug_bundle::DebugLocation;
    use hirsel_core_ir::debug_bundle::Point;
    use hirsel_core_ir::{Anchor, Inst};
    const APP: &str = "fn pad() -> u64 { 1 }\n\
        fn entry(x: u64) -> u64 {\n    let a = x + 1u64;\n    let b = a * 2u64;\n    a + b\n}\n\
        pub fn main() -> Result[(), Exit] { if pad() == 1 && entry(1) == 6 { Ok(()) } else { Error(Exit(status: 1)) } }\n";
    let dir = tempfile::tempdir().unwrap();
    let (_, _, bundle) = debug_side(APP, dir.path(), CRANELIFT);
    let text = |anchor: Anchor| {
        let source = &bundle.sources.items[&bundle.module.items[anchor.item.index()]];
        let base = source.file_offset as usize;
        bundle.sources.files[source.file as usize].text
            [base + anchor.start as usize..base + anchor.end as usize]
            .trim_end_matches(';')
            .to_owned()
    };
    let function = bundle
        .module
        .functions
        .iter()
        .position(|f| {
            f.body.is_some()
                && bundle.module.instances[f.instance.index()]
                    .definition
                    .0
                    .name
                    == "entry"
        })
        .unwrap();
    let body = bundle.module.functions[function].body.as_ref().unwrap();
    let map = bundle.map.functions[function].as_ref().unwrap();
    // Every statement of `entry`, and none of `pad` or `main`.
    let statements: BTreeSet<String> = map
        .statements
        .iter()
        .map(|row| text(row.statement))
        .collect();
    assert_eq!(
        statements,
        ["let a = x + 1u64", "let b = a * 2u64", "a + b"]
            .map(str::to_owned)
            .into()
    );
    let operands = |inst: &Inst| match *inst {
        Inst::Binary {
            result,
            left,
            right,
            ..
        }
        | Inst::IntArith {
            result,
            left,
            right,
            ..
        } => Some((result, left, right)),
        _ => None,
    };
    let x = body.blocks[0].params.get(&body.pools.values).unwrap()[0];
    let defines = |left| {
        body.insts
            .iter()
            .enumerate()
            .filter_map(move |(i, inst)| operands(inst).filter(|o| o.1 == left).map(|o| (i, o)))
    };
    // `a` is the one result computed from `x`; `b` is the result computed
    // from `a` that the other use of `a` reads on its right.
    let (a_at, (a, ..)) = defines(x).next().unwrap();
    let (sum_at, (_, _, b)) = defines(a)
        .find(|&(_, (.., right))| defines(a).any(|(_, (result, ..))| result == right))
        .unwrap();
    let (b_at, _) = defines(a).find(|&(_, (result, ..))| result == b).unwrap();
    let rows: Vec<_> = map
        .bindings
        .iter()
        .map(|row| {
            (
                row.name.as_str(),
                row.ty.as_str(),
                text(row.declared),
                row.location,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [("x", "x: u64", x), ("a", "a", a), ("b", "b", b)].map(|(name, declared, value)| (
            name,
            "u64",
            declared.to_owned(),
            Some(DebugLocation::Value(value))
        ))
    );
    let bound = |name: &str, at: usize| {
        let row = map.bindings.iter().find(|row| row.name == name).unwrap();
        row.live
            .iter()
            .any(|&(start, end)| (start as usize..end as usize).contains(&at))
    };
    // A name is bound after its `let`, to the end of the block.
    assert_eq!(
        [a_at, b_at, sum_at].map(|at| ["x", "a", "b"].map(|name| bound(name, at))),
        [
            [true, false, false],
            [true, true, false],
            [true, true, true]
        ]
    );
    // The statement that starts at each of those instructions' rows.
    let statement_at = |at: usize| {
        map.statements
            .iter()
            .filter(|row| matches!(row.at, Point::Inst(i) if i as usize <= at))
            .max_by_key(|row| match row.at {
                Point::Inst(i) => i,
                Point::Terminator(_) => 0,
            })
            .map(|row| text(row.statement))
    };
    assert_eq!(
        [a_at, b_at, sum_at].map(statement_at),
        ["let a = x + 1u64", "let b = a * 2u64", "a + b"].map(|s| Some(s.to_owned()))
    );
}

#[test]
fn lexical_shadow_bundle_selects_declarations_after_rebuild() {
    use hirsel_core_ir::Anchor;
    use hirsel_core_ir::debug_bundle::DebugBundle;
    let dir = tempfile::tempdir().unwrap();
    let mut driver = Driver::new(hirsel_compiler_id::IDENTITY);
    for padding in ["", "   "] {
        let app = format!(
            "fn entry(x: u64) -> u64 {{ let y = {{ {padding}let x = x + 1u64; x * 2u64 }}; {{ let x = (); let _ = x }}; x + y }}"
        );
        let product = driver
            .check(source_request(&app, dir.path()), &mut Meter::new(false))
            .unwrap();
        let entry = DefPath::from_full("app@1/main/entry").unwrap();
        let bundle = product
            .debug_bundle(&entry, 64, "x86_64-unknown-linux-gnu")
            .unwrap();
        let bundle =
            DebugBundle::decode(&bundle.encode().unwrap(), hirsel_compiler_id::IDENTITY.0).unwrap();
        let map = bundle.map.functions[bundle.function.index()]
            .as_ref()
            .unwrap();
        let xs: Vec<_> = map.bindings.iter().filter(|b| b.name == "x").collect();
        let [outer, inner, unlocated] = xs.as_slice() else {
            panic!("{xs:?}")
        };
        assert_ne!(outer.declared, inner.declared);
        assert!(outer.location.is_some() && inner.location.is_some());
        assert_ne!(outer.location, inner.location);
        assert!(unlocated.location.is_none());
        for (prefix, expected) in [
            ("x + 1", outer),
            ("x * 2", inner),
            ("x }", unlocated),
            ("x + y", outer),
        ] {
            let start = app.find(prefix).unwrap() as u32;
            let site = Anchor {
                item: outer.declared.item,
                start,
                end: start + 1,
            };
            assert_eq!(
                map.binding_at("x", site).unwrap().declared,
                expected.declared
            );
        }
    }
}

// A capture build (docs/capture-build.md) rewrites every body after the
// revision is taken, and its switch appends one tag to an object key. The bug
// this catches: the capture pass or its option reaching a revision, or the
// option entering the key encoding of a build that does not set it, which
// would change every ordinary object key. Oracles: the ordinary build's
// revision, and the ordinary build's key encoding.
#[test]
#[ignore = "explicit native integration target"]
fn capture_reaches_no_revision_or_ordinary_key() {
    use object::{Object, ObjectSymbol};
    let app = revision_cases()
        .into_iter()
        .find(|case| case.name == "c01 local rename")
        .unwrap()
        .a;
    let config = (Backend::Llvm, true, 1_048_576);
    let dir = tempfile::tempdir().unwrap();
    let at = |side: &str| {
        let at = dir.path().join(side);
        std::fs::create_dir_all(&at).unwrap();
        at
    };
    let ordinary = revision_build(app, None, &at("ordinary"), config, Switch::None);
    let recording = revision_build(app, None, &at("recording"), config, Switch::Observed);
    assert_eq!(recording, ordinary, "a recording build's revision");
    // A capture image links only against the capture runtime, so its build is
    // followed as far as its objects: the revision its link would carry is
    // the address of the reach those objects were emitted from.
    let at = at("capture");
    let product = Driver::new(hirsel_compiler_id::IDENTITY)
        .check(revision_request(app, None, &at), &mut Meter::new(false))
        .unwrap();
    assert!(product.accepted(), "{:?}", product.diagnostics);
    let entry = DefPath::from_full("app@1/main/main").unwrap();
    let plain = configured(native_options(config.0, &at), |configured_options| {
        configured_options.codegen = hirsel_core_ids::CodegenProfile::native_default(config.1);
        configured_options.root_limit = config.2;
    });
    let capture = configured(plain.clone(), |configured_options| {
        configured_options.capture = true;
    });
    let objects = product.emit_reachable(&entry, &capture).unwrap();
    // The rewrite ran: an object calls the capture runtime, which none defines.
    let entered = objects.iter().any(|o| {
        let bytes = o.read();
        object::File::parse(&bytes[..])
            .unwrap()
            .symbols()
            .any(|s| s.is_undefined() && s.name() == Ok(hirsel_core_ir::capture::ENTER))
    });
    assert!(entered, "the capture build's objects were rewritten");
    let address = product
        .reachable_recipe(&entry, &capture)
        .unwrap()
        .address(&entry)
        .unwrap();
    assert_eq!(address, ordinary.0, "a capture build's revision");
    // The switch's whole contribution to a key is its appended tag.
    let runtime = ContentHash::of_bytes(b"runtime");
    let mut tagged = environment(&plain, runtime).unwrap();
    tagged.extend(encode(&hirsel_core_ir::capture::KEY_TAG).unwrap());
    assert_eq!(environment(&capture, runtime).unwrap(), tagged);
}
