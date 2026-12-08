use super::*;

fn push_len_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&u32::try_from(s.len()).unwrap().to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn push_str_list(out: &mut Vec<u8>, list: &[&str]) {
    out.extend_from_slice(&u32::try_from(list.len()).unwrap().to_le_bytes());
    for s in list {
        push_len_str(out, s);
    }
}

fn encode_graph_node(
    spelling: &str,
    closure: Option<ContentHash>,
    args: &[&str],
    params: &[&str],
    results: &[&str],
    fields: &[&str],
) -> Vec<u8> {
    let mut node = Vec::new();
    push_len_str(&mut node, spelling);
    match closure {
        Some(h) => {
            node.push(1);
            node.extend_from_slice(&h.0);
        }
        None => node.push(0),
    }
    push_str_list(&mut node, args);
    push_str_list(&mut node, params);
    push_str_list(&mut node, results);
    push_str_list(&mut node, fields);
    node
}

fn encode_graph(mut nodes: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    nodes.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut out = Vec::new();
    out.extend_from_slice(&u32::try_from(nodes.len()).unwrap().to_le_bytes());
    for (_, bytes) in nodes {
        out.extend_from_slice(&bytes);
    }
    out
}

#[test]
fn fixed_recursive_and_export_vectors_match_spec_framing_and_survive_renumbering() {
    let source = concat!(
        "type Tree { visit: fn(Tree) }\n",
        "type Unrelated { number: u64 }\n",
        "type Left { n: u64 }\n",
        "type Right { n: u64 }\n",
        "fn api_take(take x: u64) {}\n",
        "fn api_view(x: u64) -> u64 { x }\n",
        "fn api_left(x: Left) -> u64 { x.n }\n",
        "fn api_right(x: Right) -> u64 { x.n }\n",
        "fn api_sync() -> u64 { 0 }\n",
        "fn api_waits() -> u64 waits { 0 }\n",
        "fn api_region(r: Region) -> Text in r { core.finish(result.unwrap(core.build_in(r, bytes 64, scoped fn(mut d: Dest[Text]) -> Result[Child[Text], BuildError] { core.emit(mut d, \"\") }))) }\n",
        "fn rows(tree: Tree, padding: Unrelated, left: Left, right: Right) {}\n",
    );
    let (index, modules) = crate::tests::program_inputs(source);
    let p = Program::declare(&index, &modules);
    assert!(
        p.refusals.is_empty() && p.gaps.is_empty(),
        "{:?} {:?}",
        p.refusals,
        p.gaps
    );
    let find_fn = |name: &str| p.fns.iter().find(|fd| fd.path.0.name == name).unwrap();
    let api_take = find_fn("api_take");
    let api_view = find_fn("api_view");
    let api_left = find_fn("api_left");
    let api_right = find_fn("api_right");
    let api_sync = find_fn("api_sync");
    let api_waits = find_fn("api_waits");
    let api_region = find_fn("api_region");
    let rows = find_fn("rows");

    // Independent spec-derived oracle for scalar/unit constants (PACK-16).
    let c_u64 = ContentHash::of_parts(
        hirsel_core_ir::static_data::SCALAR_CLOSURE_DOMAIN,
        [b"u64".as_slice()],
    );
    let c_unit = ContentHash::of_parts(
        hirsel_core_ir::static_data::SCALAR_CLOSURE_DOMAIN,
        [b"()".as_slice()],
    );

    let expected_held_u64 = {
        let g = encode_graph(vec![(
            "u64",
            encode_graph_node("u64", Some(c_u64), &[], &[], &[], &[]),
        )]);
        ContentHash::of_parts("hirsel.held-type.v1", [b"u64".as_slice(), &c_u64.0, &g])
    };
    let expected_held_unit = {
        let g = encode_graph(vec![(
            "()",
            encode_graph_node("()", Some(c_unit), &[], &[], &[], &[]),
        )]);
        ContentHash::of_parts("hirsel.held-type.v1", [b"()".as_slice(), &c_unit.0, &g])
    };
    // Adapter signature bytes for `fn(take u64)->()`:
    // params=[Value(U64)] => 01 00 00 09, results=[] => 00, dest=None => 00, never=false => 00.
    let expected_sig_u64_to_unit = ContentHash::of_parts(
        "hirsel.code-signature.v3",
        [&[0x01, 0x00, 0x00, 0x09, 0x00, 0x00, 0x00][..]],
    );
    let expected_api_take = ContentHash::of_parts(
        "hirsel.pack-export.v1",
        [
            b"fn(take u64)->()".as_slice(),
            &expected_held_u64.0,
            &expected_held_unit.0,
            &expected_sig_u64_to_unit.0,
        ],
    );

    let mut region_hashes = Vec::new();
    let mut view_hashes = Vec::new();
    for preallocate in [false, true] {
        let mut e = Emitter::new();
        let mut t = Local::new(&p.types);
        if preallocate {
            e.type_row(&p, &mut t, rows.params[1].ty).unwrap();
        }
        let tree_row = e.type_row(&p, &mut t, rows.params[0].ty).unwrap();
        let c_tree = e.module.closure(tree_row).hash;
        let expected_tree = {
            let g = encode_graph(vec![
                (
                    "()",
                    encode_graph_node("()", Some(c_unit), &[], &[], &[], &[]),
                ),
                (
                    "app@1/main/Tree",
                    encode_graph_node(
                        "app@1/main/Tree",
                        Some(c_tree),
                        &[],
                        &[],
                        &[],
                        &["fn(app@1/main/Tree)->()"],
                    ),
                ),
                (
                    "fn(app@1/main/Tree)->()",
                    encode_graph_node(
                        "fn(app@1/main/Tree)->()",
                        None,
                        &[],
                        &["app@1/main/Tree"],
                        &["()"],
                        &[],
                    ),
                ),
            ]);
            ContentHash::of_parts(
                "hirsel.held-type.v1",
                [b"app@1/main/Tree".as_slice(), &c_tree.0, &g],
            )
        };
        let got_tree = e.held_type_hash(&p, &mut t, rows.params[0].ty).unwrap();
        assert_eq!(got_tree, expected_tree);
        assert_eq!(
            got_tree.to_string(),
            "dcd26fde00913199fdb0828ae31b68eebcff269220d3ef55d724b2f074a62146"
        );

        let got_api_take = e.pack_export_hash(&p, &mut t, api_take.callable).unwrap();
        assert_eq!(got_api_take, expected_api_take);
        assert_eq!(
            got_api_take.to_string(),
            "153ff93627fb547f6fa1aa0f28d81468da18166f06dd6161607bae7184eee7d1"
        );

        // Scalar view parameter lowers to Param::Value(u64), and scalar result uses dest.
        let got_api_view = e.pack_export_hash(&p, &mut t, api_view.callable).unwrap();
        view_hashes.push(got_api_view);
        assert_ne!(got_api_view, got_api_take);

        // Same-layout distinct nominal types produce distinct PACK-16 and PACK-14 digests.
        let h_left = e.held_type_hash(&p, &mut t, rows.params[2].ty).unwrap();
        let h_right = e.held_type_hash(&p, &mut t, rows.params[3].ty).unwrap();
        assert_ne!(h_left, h_right);
        assert_ne!(
            e.pack_export_hash(&p, &mut t, api_left.callable).unwrap(),
            e.pack_export_hash(&p, &mut t, api_right.callable).unwrap(),
        );

        // `waits` flag changes the PACK-14 export digest.
        assert_ne!(
            e.pack_export_hash(&p, &mut t, api_sync.callable).unwrap(),
            e.pack_export_hash(&p, &mut t, api_waits.callable).unwrap(),
        );

        // Region-anchored exports produce stable PACK-14 digests across row renumbering.
        region_hashes.push(e.pack_export_hash(&p, &mut t, api_region.callable).unwrap());
    }
    assert_eq!(view_hashes[0], view_hashes[1]);
    assert_eq!(region_hashes[0], region_hashes[1]);
}

#[test]
fn nested_callback_variant_order_changes_the_pack_witness() {
    fn hashes(declaration: &str) -> (ContentHash, ContentHash, ContentHash) {
        let source = format!(
            "type Event = {declaration}\ntype Holder {{ cb: fn(Event) -> u64 }}\nfn api(cb: fn(Event) -> u64) -> u64 {{ 0 }}\nfn direct(event: Event, holder: Holder) {{}}"
        );
        let (index, modules) = crate::tests::program_inputs(&source);
        let p = Program::declare(&index, &modules);
        assert!(index.diagnostics.is_empty(), "{:?}", index.diagnostics);
        assert!(
            p.refusals.is_empty() && p.gaps.is_empty(),
            "{:?} {:?}",
            p.refusals,
            p.gaps
        );
        let api = p.fns.iter().find(|fd| fd.path.0.name == "api").unwrap();
        let direct = p.fns.iter().find(|fd| fd.path.0.name == "direct").unwrap();
        let mut types = Local::new(&p.types);
        let mut e = Emitter::new();
        let callback = e.pack_export_hash(&p, &mut types, api.callable).unwrap();
        let event = e
            .held_type_hash(&p, &mut types, direct.params[0].ty)
            .unwrap();
        let holder = e
            .held_type_hash(&p, &mut types, direct.params[1].ty)
            .unwrap();
        (callback, event, holder)
    }
    let (first_callback, first_event, first_holder) = hashes("A(u64) | B");
    let (second_callback, second_event, second_holder) = hashes("B | A(u64)");
    assert_ne!(first_event, second_event, "changed native variant tags");
    assert_ne!(
        first_callback, second_callback,
        "callback signature must bind its input's native variant tags"
    );
    assert_ne!(
        first_holder, second_holder,
        "record containing callback must bind callback parameter's native variant tags"
    );
}

#[test]
fn held_send_spells_canonically_in_pack_witnesses() {
    let source = "fn keep(h: Held[send]) -> Held[send] { h }\n";
    let (index, modules) = crate::tests::program_inputs(source);
    let p = Program::declare(&index, &modules);
    assert!(
        p.refusals.is_empty() && p.gaps.is_empty(),
        "{:?} {:?}",
        p.refusals,
        p.gaps
    );
    let keep = p.fns.iter().find(|fd| fd.path.0.name == "keep").unwrap();
    let t = Local::new(&p.types);
    assert_eq!(
        closed_type_text(&p.decls, &t, keep.params[0].ty).as_deref(),
        Some("core@1/core/Held[send]")
    );
}

#[test]
fn held_resource_is_refused_like_sibling_resources() {
    // S01-F1: Held and Held[send] are Kind::Resource roles and must carry H_RESOURCE
    // just like sibling resource roles (Code, Socket), so clone, Cell, inert, codec via,
    // and own closure capture refuse them with the same diagnostics.
    let check_refusals = |source: &str| -> Vec<(String, String, Option<String>)> {
        let (index, modules) = crate::tests::program_inputs(source);
        let p = Program::declare(&index, &modules);
        let mut refusals = p.refusals.clone();
        let mut gaps = p.gaps.clone();
        for (i, _) in p
            .fns
            .iter()
            .enumerate()
            .filter(|(_, fd)| fd.path.package_is("app", "1"))
        {
            let mut e = Emitter::new();
            let c = p.check_lower(i, &mut e);
            refusals.extend(c.refusals);
            gaps.extend(c.gaps);
        }
        assert!(gaps.is_empty(), "{source}: unexpected gaps {gaps:?}");
        refusals
            .into_iter()
            .map(|r| (r.rule, r.message, r.required))
            .collect()
    };

    // Class-wide invariant: every declared core role carries its kind's hold bit.
    let (index, modules) = crate::tests::program_inputs("");
    let base = Program::declare(&index, &modules);
    for decl in base.decls.iter() {
        let Some(role) = decl.role else {
            continue;
        };
        let expected_bit = match role.kind() {
            crate::Kind::Resource => crate::H_RESOURCE,
            crate::Kind::Scoped => crate::H_SCOPED,
            crate::Kind::Region => crate::H_REGION,
            _ => 0,
        };
        assert!(
            expected_bit == 0 || decl.summary.holds & expected_bit != 0,
            "role {role:?} ({}) has kind {:?} but holds={:#x} is missing category {expected_bit:#x}",
            decl.path,
            role.kind(),
            decl.summary.holds,
        );
    }

    let templates = [
        ("clone", "fn bad(x: T) -> T { clone(x) }", "MEM-17", true),
        ("cell", "fn bad(c: Cell[T]) {}", "MEM-29", true),
        (
            "inert",
            "fn needs_inert[A: inert](a: A) -> u64 { 1 }\nfn bad(x: T) -> u64 { needs_inert(x) }",
            "LANG-12",
            false,
        ),
        (
            "codec_via",
            concat!(
                "type Bad: codec via u64(to: to_wire, from: from_wire) { n: u64, stored: T }\n",
                "fn to_wire(x: Bad) -> View[u64] in x { view x.n }\n",
                "fn from_wire(take n: u64) -> Result[Bad, ()] { Error(()) }\n",
            ),
            "OWN-4",
            true,
        ),
        (
            "own_capture",
            "fn bad(take x: T) -> own fn() -> u64 { fn() -> u64 { let _ = x; 1 } }",
            "LANG-14",
            true,
        ),
    ];

    for (label, template, expected_rule, exact_message) in templates {
        let instantiate = |ty: &str| {
            template
                .replace(": T", &format!(": {ty}"))
                .replace("[T]", &format!("[{ty}]"))
                .replace("-> T", &format!("-> {ty}"))
        };
        let oracle = check_refusals(&instantiate("Code[fn()]"));
        let oracle_match = oracle
            .iter()
            .find(|(rule, _, _)| rule == expected_rule)
            .unwrap_or_else(|| {
                panic!("{label}: oracle Code[fn()] did not emit {expected_rule}: {oracle:?}")
            });

        for (name, header, ty) in [
            ("Held", "", "Held"),
            ("Held[send]", "", "Held[send]"),
            ("WrapHeld", "type WrapHeld { h: Held }\n", "WrapHeld"),
            (
                "WrapHeldSend",
                "type WrapHeldSend { h: Held[send] }\n",
                "WrapHeldSend",
            ),
        ] {
            let source = format!("{header}{}", instantiate(ty));
            let got = check_refusals(&source);
            let got_match = got
                .iter()
                .find(|(rule, _, _)| rule == expected_rule)
                .unwrap_or_else(|| {
                    panic!(
                        "{label} on {name}: expected {expected_rule} like oracle {oracle_match:?}, got {got:?}"
                    )
                });
            assert_eq!(
                got_match.0, oracle_match.0,
                "{label} on {name}: rule mismatch"
            );
            assert_eq!(
                got_match.2, oracle_match.2,
                "{label} on {name}: required-fact mismatch"
            );
            if exact_message {
                assert_eq!(
                    got_match.1, oracle_match.1,
                    "{label} on {name}: diagnostic message mismatch with sibling resource oracle"
                );
            } else {
                assert!(
                    got_match.1.ends_with(" is not inert"),
                    "{label} on {name}: unexpected message {}",
                    got_match.1
                );
            }
        }
    }
}

#[test]
fn packing_operations_check_source_arguments_and_authority() {
    let headers = concat!(
        "type Left { n: u64 }\n",
        "type Right { n: u64 }\n",
        "fn entry(x: Left) -> u64 { x.n }\n",
        "fn apply(cb: fn(Left) -> u64) {}\n",
        "fn id[T](take x: T) -> T { x }\n",
        "fn waiter(cb: fn() waits) waits { cb() }\n",
    );
    let cases = [
        // Valid named entries, handles, slots, Held, and StaticFn reflection.
        (
            "fn use_entry() -> Code[fn(Left) -> u64] { code.bind(entry) }",
            None,
        ),
        (
            "fn use_generic() -> Code[fn(take u64) -> u64] { code.bind(id) }",
            None,
        ),
        (
            "fn call(c: Code[fn(Left) -> u64], x: Left) -> u64 { c(x) }",
            None,
        ),
        (
            "fn call(s: CodeSlot[fn(Left) -> u64], x: Left) -> Result[u64, code.DispatchError] { code.dispatch(s, x) }",
            None,
        ),
        (
            "fn wait_dispatch(s: CodeSlot[fn() waits]) -> Result[(), code.DispatchError] waits { code.dispatch(s) }",
            None,
        ),
        (
            "fn admit(l: Loader, k: Inline[u8, 32]) -> Result[Code[fn(Left) -> u64], code.LoadError] { code.load(l, k, k) }",
            None,
        ),
        (
            "fn slot(l: Loader) -> CodeSlot[fn()] { code.slot(l) }",
            None,
        ),
        (
            "fn install(mut s: CodeSlot[fn()], c: Code[fn()]) -> Result[u64, code.ActivateError] { code.activate(mut s, 0, c) }",
            None,
        ),
        (
            "fn dup(c: Code[fn()]) -> Code[fn()] { code.share(c) }",
            None,
        ),
        ("fn keep(n: u64) -> Held { code.hold(n) }", None),
        ("fn keep_send(n: u64) -> Held[send] { code.hold(n) }", None),
        (
            "fn restore(take h: Held) -> Result[u64, (code.TakeError, Held)] { code.take_as(take h) }",
            None,
        ),
        (
            "fn restore_send(take h: Held[send]) -> Result[u64, (code.TakeError, Held[send])] { code.take_as(take h) }",
            None,
        ),
        (
            "fn id_code(c: Code[fn()]) -> View[Bytes] in c { code.identity(c) }",
            None,
        ),
        (
            "fn rev_code(c: Code[fn()]) -> Option[View[Bytes]] in c { code.revision(c) }",
            None,
        ),
        (
            "fn id_static(c: StaticFn[fn()]) -> View[Bytes] in c { code.identity(c) }",
            None,
        ),
        (
            "fn rev_static(c: StaticFn[fn()]) -> Option[View[Bytes]] in c { code.revision(c) }",
            None,
        ),
        (
            "fn static_call(s: StaticFn[fn(Left) -> u64], x: Left) -> u64 { let f = code.callable(s); f(x) }",
            None,
        ),
        (
            "type Capture { pick: fn(u64) -> u64, offset: u64 }\npub fn handback(take c: Code[fn() -> Capture]) -> Capture { let selected = c(); drop(take c); take selected }",
            Some("PACK-15"),
        ),
        (
            "fn writeback(s: CodeSlot[fn(mut List[Option[fn()]])], mut out: List[Option[fn()]]) { let _ = code.dispatch(s, mut out) }",
            Some("PACK-15"),
        ),
        (
            "fn make[T]() -> Code[fn(take T) -> T] { code.bind(id) }",
            Some("PACK-15"),
        ),
        (
            "fn make[T: packed]() -> Code[fn(take T) -> T] { code.bind(id) }",
            None,
        ),
        (
            "fn slot(l: Loader) -> CodeSlot[fn() -> StaticFn[fn()]] { code.slot(l) }",
            Some("PACK-15"),
        ),
        (
            "type Tag[T] { v: u64 }\nfn ret(c: Code[fn() -> Tag[fn()]]) -> Tag[fn()] { c() }",
            None,
        ),
        // Forged handles & authority refusals.
        ("fn fake_loader() -> Loader { Loader() }", Some("PROG-2")),
        ("fn fake_code() -> Code[fn()] { Code() }", Some("PROG-2")),
        (
            "fn fake_slot() -> CodeSlot[fn()] { CodeSlot() }",
            Some("PROG-2"),
        ),
        ("fn fake_held() -> Held { Held() }", Some("PROG-2")),
        (
            "fn peek_held(h: Held[send]) -> u64 { h.word }",
            Some("LANG-9"),
        ),
        (
            "fn no_loader() -> CodeSlot[fn()] { code.slot() }",
            Some("CAP-1"),
        ),
        (
            "fn leak_callable(c: Code[fn()]) -> fn() { code.callable(c) }",
            Some("LANG-11"),
        ),
        (
            "fn bind_closure() -> Code[fn()] { let f = fn() {}; code.bind(f) }",
            Some("PACK-14"),
        ),
        ("fn bad_carrier(c: Code[u64]) {}", Some("PACK-14")),
        ("fn bad_own_carrier(c: Code[own fn()]) {}", Some("PACK-14")),
        (
            "fn first_class_load() { let _ = code.load; }",
            Some("PACK-14"),
        ),
        (
            "fn bad_take_non_held(take x: u64) -> Result[u64, (code.TakeError, u64)] { code.take_as(take x) }",
            Some("PACK-16"),
        ),
        // Same-layout wrong nominal type refuses.
        (
            "fn wrong_nominal() -> Code[fn(Right) -> u64] { code.bind(entry) }",
            Some("LANG-11"),
        ),
        // Nested changed callback signature refuses.
        (
            "fn wrong_nested_cb() -> Code[fn(fn(Right) -> u64)] { code.bind(apply) }",
            Some("LANG-11"),
        ),
        // Escaping view, region-backed, uncounted code refs, and !send in Held[send] refuse.
        (
            "fn escape_hold(x: View[Bytes]) -> Held { code.hold(take x) }",
            Some("PACK-16"),
        ),
        (
            "fn escape_take(take h: Held) -> Result[View[Bytes], (code.TakeError, Held)] { code.take_as(take h) }",
            Some("PACK-16"),
        ),
        (
            "fn escape_region(r: Region, x: Text in r) -> Held { code.hold(take x) }",
            Some("PACK-16"),
        ),
        (
            "fn escape_static_fn() -> Held { code.hold(code.describe(entry)) }",
            Some("PACK-16"),
        ),
        (
            "fn escape_fn() -> Held { code.hold(entry) }",
            Some("PACK-16"),
        ),
        (
            "fn escape_id(c: Code[fn()]) -> View[Bytes] { code.identity(c) }",
            Some("OWN-20"),
        ),
        (
            "fn non_send_held(take x: Rc[u64]) -> Held[send] { code.hold(take x) }",
            Some("LANG-12"),
        ),
        (
            "fn promote_held(take h: Held) -> Held[send] { h }",
            Some("LANG-11"),
        ),
        // waits-in-Call and waits mismatches refuse.
        (
            "fn waiting_call(c: Code[fn() waits]) waits { c() }",
            Some("PACK-14"),
        ),
        (
            "fn wait_dispatch_in_sync(s: CodeSlot[fn() waits]) -> Result[(), code.DispatchError] { code.dispatch(s) }",
            Some("LANG-8"),
        ),
        (
            "fn bind_wait_mismatch() -> Code[fn(fn() waits)] { code.bind(waiter) }",
            Some("LANG-11"),
        ),
        (
            "fn bind_sync_as_wait() -> Code[fn() waits] { code.bind(entry) }",
            Some("LANG-11"),
        ),
        // Open type parameters refuse at witness uses.
        (
            "fn open_load[T](l: Loader, k: Inline[u8, 32]) -> Result[Code[fn(T)], code.LoadError] { code.load(l, k, k) }",
            Some("PACK-14"),
        ),
        (
            "fn open_hold[T](take x: T) -> Held { code.hold(take x) }",
            Some("PACK-16"),
        ),
        (
            "fn open_take[T](take h: Held) -> Result[T, (code.TakeError, Held)] { code.take_as(take h) }",
            Some("PACK-16"),
        ),
    ];
    // Supply the nominal Runner types even when this Registry has no callback fields.
    // A registration root can only enter the loader through Place activation.
    let activation = concat!(
        "pub opaque type Registry[G, H] { value: u64 }\n",
        "pub type RegisterError = Duplicate | Full\n",
        "fn place(mut r: Registry[(), ()]) -> Result[(), RegisterError] { Ok(()) }\n",
        "fn bind_place() -> Code[fn(mut Registry[(), ()]) -> Result[(), RegisterError]] { code.bind(place) }",
    );
    let mut failures = Vec::new();
    let app_cases = cases.into_iter().map(|(source, expected)| {
        (
            source,
            expected,
            "app",
            crate::tests::program_inputs(&format!("{headers}{source}")),
        )
    });
    let adapter = concat!(
        "type BoundAdapter[F] { word: u64 }\n",
        "fn bound_adapter[F](_f: StaticFn[F]) -> BoundAdapter[F] { BoundAdapter(word: 0u64) }\n",
        "fn identity[T: plain](x: T) -> T { x }\n",
        "fn bind() -> BoundAdapter[fn(u64) -> u64] { bound_adapter(identity) }",
    );
    let runner_cases = [
        (activation, true, Some("PACK-14")),
        (adapter, true, None),
        (adapter, false, Some("LANG-12")),
    ]
    .into_iter()
    .map(|(source, supplied, expected)| {
        let inputs = crate::tests::inputs_for_package(
            source,
            &crate::tests::core_dir(),
            "runner",
            "runner",
            supplied,
        );
        (source, expected, "runner", inputs)
    });
    for (case, expected, package, (index, modules)) in app_cases.chain(runner_cases) {
        let p = Program::declare(&index, &modules);
        let mut refusals = p.refusals.clone();
        let mut gaps = p.gaps.clone();
        for (i, fd) in p
            .fns
            .iter()
            .enumerate()
            .filter(|(_, fd)| fd.path.package_is(package, "1"))
        {
            let mut e = Emitter::new();
            let c = p.check_lower(i, &mut e);
            refusals.extend(c.refusals);
            gaps.extend(c.gaps);
            if expected.is_none() {
                e.seal();
                e.module.intern();
                if let Err(error) = hirsel_core_ir::wf::module(&e.module) {
                    failures.push(format!("{}: {error}", fd.path));
                }
            }
        }
        if case == adapter && expected == Some("LANG-12") {
            assert!(
                matches!(refusals.as_slice(), [r] if r.rule == "LANG-12"
                    && r.message.contains("toolchain-supplied Runner")
                    && r.message.contains("--libraries core")),
                "{refusals:?}"
            );
        }
        if !gaps.is_empty()
            || expected.map_or(!refusals.is_empty(), |rule| {
                !refusals.iter().any(|r| r.rule == rule)
            })
        {
            failures.push(format!("{case}: {refusals:?} {gaps:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn unbuilt_packing_operations_explicitly_refuse_execution_while_static_fn_stays_executable() {
    let source = concat!(
        "fn entry(x: u64) -> u64 { x }\n",
        "fn run_bind() -> Code[fn(u64) -> u64] { code.bind(entry) }\n",
        "fn run_hold(x: u64) -> Held { code.hold(x) }\n",
        "fn run_id(c: Code[fn(u64) -> u64]) -> View[Bytes] in c { code.identity(c) }\n",
        "fn run_static() -> u64 { let s = code.describe(entry); let _ = code.identity(s); let f = code.callable(s); f(7) }\n",
    );
    let (index, modules) = crate::tests::program_inputs(source);
    let p = Program::declare(&index, &modules);
    assert!(
        p.refusals.is_empty() && p.gaps.is_empty(),
        "{:?} {:?}",
        p.refusals,
        p.gaps
    );

    // Unbuilt helpers in core.code explicitly lower to `target.unsupported(...)`.
    for (helper, prefix) in [
        ("code.export_unbuilt", "PACK-14"),
        ("code.loaded_identity", "PACK-14"),
        ("code.loaded_revision", "PACK-14"),
    ] {
        let i = p.function_id(&DefPath::core(helper)).unwrap();
        let mut e = Emitter::new();
        let c = p.check_lower(i, &mut e);
        assert!(
            c.refusals.is_empty() && c.gaps.is_empty(),
            "{helper}: {c:?}"
        );
        e.seal();
        hirsel_core_ir::wf::module(&e.module).unwrap();
        let func = c.function.unwrap();
        let reason = hirsel_core_ir::unsupported_reason(&e.module, func)
            .unwrap_or_else(|| panic!("{helper} must refuse execution with target.unsupported"));
        assert!(
            reason.starts_with(prefix),
            "{helper}: unexpected reason {reason}"
        );
    }

    // Callers of unbuilt packing ops route to those unsupported helpers, whereas
    // StaticFn reflection does not.
    let calls_of = |name: &str| -> Vec<String> {
        let i = p
            .fns
            .iter()
            .position(|fd| fd.path.package_is("app", "1") && fd.path.0.name == name)
            .unwrap();
        let mut e = Emitter::new();
        let c = p.check_lower(i, &mut e);
        assert!(c.refusals.is_empty() && c.gaps.is_empty(), "{name}: {c:?}");
        e.seal();
        hirsel_core_ir::wf::module(&e.module).unwrap();
        e.module
            .instances
            .iter()
            .map(|inst| inst.definition.to_string())
            .collect()
    };
    assert!(
        !calls_of("run_bind")
            .iter()
            .any(|s| s.ends_with("export_unbuilt"))
    );
    assert!(
        !calls_of("run_hold")
            .iter()
            .any(|s| s.ends_with("held_unbuilt"))
    );
    assert!(
        !calls_of("run_id")
            .iter()
            .any(|s| s.ends_with("loaded_identity"))
    );
    let static_calls = calls_of("run_static");
    assert!(
        !static_calls
            .iter()
            .any(|s| s.contains("unbuilt") || s.contains("loaded_"))
    );
}

#[test]
fn data_witness_follows_public_types_in_a_checked_dependency() {
    let (index, modules) = crate::tests::program_inputs(
        "type Settings { entries: Option[Map[String, compiler.InterfaceV1]] }",
    );
    let source = Program::declare(&index, &modules);
    let root = DefPath::from_full("app@1/main/Settings").unwrap();
    let expected = source.data_descriptor(&root, "operator").unwrap();

    let (base_index, base_modules) = crate::tests::program_inputs("");
    let core = &base_modules[..base_modules.len() - 1];
    let library = Program::declare(&base_index, core).into_library();
    let app = modules.last().unwrap();
    let resolutions = app
        .syntax
        .items()
        .enumerate()
        .map(|(i, item)| {
            std::sync::Arc::new(hirsel_core_resolve::resolve(
                &index, app.id, app.source, i as u32, item,
            ))
        })
        .collect();
    let packed = Program::declare_with_library(
        &index,
        std::slice::from_ref(app),
        vec![resolutions],
        Some((&library, &source)),
    );
    assert_eq!(
        packed.data_descriptor(&root, "operator").unwrap().bytes(),
        expected.bytes(),
    );
}

/// Lane 6394: `hirsel-lang/react` and `hirsel-lang/svelte` examples hit an opaque
/// `Replay requires a closed factory signature` when `auth.Grant` referenced the
/// removed `jwtbind.Grant` (leaving a `TyKind::Error` payload), hiding which type
/// failed and why. Oracle: a resolved `ReplayEntry[Grant, Tables]` wrapping
/// `MacGrant` (`Latest[Seed]`, `List[MacKey]` with `Secret`) and `Issuer`
/// (`Secret`, `Clock`, `Random`) produces the PACK-14 `hirsel.pack-export.v1`
/// digest; an unresolved payload, open parameter, nested unlayoutable cycle, or
/// non-plain callable each reports the exact failing type and reason.
#[test]
fn replay_factory_digest_admits_mac_grant_and_diagnoses_non_closed_or_unlayoutable_types() {
    let base = concat!(
        "pub type Alg: key = Hs256 | EdDsa | Es256 | Rs256 | Hs384 | Hs512\n",
        "pub type Allow: shareable + send { first: Alg, rest: List[Alg] }\n",
        "type PublicMaterial: shareable + send = EdPoint(Bytes) | EcPoint(Bytes) | RsaPublic(Bytes, Bytes)\n",
        "pub opaque type PublicKey: shareable + send { material: PublicMaterial, alg: Option[Alg], kid: Option[String] }\n",
        "pub opaque type PublicKeys: shareable + send { keys: List[PublicKey] }\n",
        "pub type JwtIssuer: shareable + send { iss: String, aud: String, typ: Option[String], issuer: u8, allow: Allow, leeway_s: u64, max_token: u64, max_life_s: u64 }\n",
        "pub type Seed: shareable + send { issuer: JwtIssuer, clock: Clock, keys: Option[PublicKeys], good_until_mono_ns: u64, confirmed_until_mono_ns: u64 }\n",
        "pub type MacKey: send { kid: String, key: Secret }\n",
        "pub type MacGrant: send { seed: Latest[Seed], mac: List[MacKey] }\n",
        "pub type Issuer: send { key: Secret, clock: Clock, random: Random }\n",
        "pub type Cover: send { id: u64 }\n",
        "pub type Claim[G: send]: shareable + send { f: StaticFn[fn(G, Bytes) -> Result[Bytes, ()] waits], headers: List[String] }\n",
        "pub type Template[G: send]: shareable + send { keyed: Map[Bytes, Claim[G]] }\n",
        "pub type Slot[G: send, H: shareable + send]: send = Compute(own[send] fn(Bytes) -> u64) | Granted(own[send] fn(Tasks, take G) -> Result[Task[u64], Capacity]) | Query(own[send] fn(H, Option[View[List[Cover]]]) -> u64 waits)\n",
        "pub opaque type Registry[G: send, H: shareable + send]: send { t: Arc[Template[G]], slots: List[Slot[G, H]] }\n",
        "pub opaque type Declare { tables: Map[u32, bool] }\n",
        "pub opaque type ReplayEntry[G: send, H: shareable + send] { place: StaticFn[fn(mut Registry[G, H]) -> Result[(), u64]], schema: StaticFn[fn(mut Declare) -> Result[H, u64]], n_place: u64 }\n",
        "pub type Tables: shareable + send { next_id: u64 }\n",
    );
    // 1. Resolved MacGrant + Issuer: admitted and matches PACK-14 framing oracle.
    let resolved = format!(
        "{base}\npub type Grant: send = Verify(MacGrant) | Issue(Issuer)\npub fn replay() -> ReplayEntry[Grant, Tables] {{ fail(\"x\") }}\n"
    );
    let (index, modules) = crate::tests::program_inputs(&resolved);
    let p = Program::declare(&index, &modules);
    assert!(
        index.diagnostics.is_empty() && p.refusals.is_empty() && p.gaps.is_empty(),
        "{:?} {:?} {:?}",
        index.diagnostics,
        p.refusals,
        p.gaps
    );
    let replay = p.fns.iter().find(|fd| fd.path.0.name == "replay").unwrap();
    let mut e = Emitter::new();
    let got = e.replay_factory_digest(&p, replay.callable).unwrap();
    let mut oracle_emitter = Emitter::new();
    let mut t = Local::new(&p.types);
    let held_result = oracle_emitter
        .held_type_hash(&p, &mut t, replay.result)
        .unwrap();
    let adapter = oracle_emitter
        .pack_call_signature(&p, &mut t, &[], replay.result)
        .unwrap();
    let abi_sig = hirsel_core_ir::normal::abi_signature(&oracle_emitter.module, &adapter);
    let expected = ContentHash::of_parts(
        "hirsel.pack-export.v1",
        [
            b"fn()->app@1/main/ReplayEntry[app@1/main/Grant,app@1/main/Tables]".as_slice(),
            &held_result.0,
            &abi_sig.0,
        ],
    );
    assert_eq!(got, expected);

    // 2. Unresolved variant payload (`jwtbind.Grant` after split): names `Grant` and reason.
    let unresolved = format!(
        "{base}\npub type Grant: send = Verify(MissingGrant) | Issue(Issuer)\npub fn replay() -> ReplayEntry[Grant, Tables] {{ fail(\"x\") }}\n"
    );
    let (index2, modules2) = crate::tests::program_inputs(&unresolved);
    let p2 = Program::declare(&index2, &modules2);
    let replay2 = p2.fns.iter().find(|fd| fd.path.0.name == "replay").unwrap();
    let err = Emitter::new()
        .replay_factory_digest(&p2, replay2.callable)
        .unwrap_err();
    assert_eq!(
        err,
        PackWitnessError {
            ty: Some("app@1/main/Grant".into()),
            reason: PackWitnessReason::UnresolvedOrErrorType,
        }
    );

    // 3. Open type parameter in ReplayEntry type argument: names `ReplayEntry` and reason.
    let open =
        format!("{base}\npub fn replay[G: send]() -> ReplayEntry[G, Tables] {{ fail(\"x\") }}\n");
    let (index3, modules3) = crate::tests::program_inputs(&open);
    let p3 = Program::declare(&index3, &modules3);
    let replay3 = p3.fns.iter().find(|fd| fd.path.0.name == "replay").unwrap();
    let err3 = Emitter::new()
        .replay_factory_digest(&p3, replay3.callable)
        .unwrap_err();
    assert_eq!(
        err3,
        PackWitnessError {
            ty: Some("app@1/main/ReplayEntry".into()),
            reason: PackWitnessReason::OpenTypeParameter,
        }
    );

    // 4. Nested unlayoutable cycle: bottom-up check blames `Cycle`, not `Wrap` or `ReplayEntry`.
    let cyclic = format!(
        "{base}\ntype Cycle: send {{ next: Cycle }}\ntype Wrap: send {{ inner: Cycle }}\npub fn replay() -> ReplayEntry[Wrap, Tables] {{ fail(\"x\") }}\n"
    );
    let (index4, modules4) = crate::tests::program_inputs(&cyclic);
    let p4 = Program::declare(&index4, &modules4);
    let replay4 = p4.fns.iter().find(|fd| fd.path.0.name == "replay").unwrap();
    let err4 = Emitter::new()
        .replay_factory_digest(&p4, replay4.callable)
        .unwrap_err();
    assert_eq!(
        err4,
        PackWitnessError {
            ty: Some("app@1/main/Cycle".into()),
            reason: PackWitnessReason::NoNativeLayout,
        }
    );

    // 5. Non-plain callable (`own fn`): names the callable type and reason.
    let (index5, modules5) = crate::tests::program_inputs("fn take_cb(cb: own fn() -> u64) {}\n");
    let p5 = Program::declare(&index5, &modules5);
    let take_cb = p5
        .fns
        .iter()
        .find(|fd| fd.path.0.name == "take_cb")
        .unwrap();
    let err5 = Emitter::new()
        .replay_factory_digest(&p5, take_cb.params[0].ty)
        .unwrap_err();
    assert_eq!(
        err5,
        PackWitnessError {
            ty: Some("own fn()->u64".into()),
            reason: PackWitnessReason::NotPlainCallable,
        }
    );
}
