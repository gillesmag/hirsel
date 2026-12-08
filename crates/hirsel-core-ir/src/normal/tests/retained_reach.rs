use super::*;

pub(super) const NESTED_FINALIZERS: &str = r#"core v1
            type t0 = resource "Alpha" drop f1 { x: u64 }
            type t1 = resource "Beta" drop f2 { x: u64 }
            type t2 = own "Pair" codec f3 { a: t0, b: t1 }
            type t3 = own "Codec[Pair]" { x: u64 }
            sig g0 = (&take t2) -> ()
            sig g1 = (ptr(node t0)) -> ()
            sig g2 = (ptr(node t1)) -> ()
            sig g3 = () -> () dest t3
            inst n0 = app@1/main/dispose [] []
            inst n1 = app@1/main/Alpha [] []
            inst n2 = app@1/main/Beta [] []
            inst n3 = app@1/main/maker [] []
            fn f0 = n0 g0 {
                addr a0 = v0 : t2
            b0(v0: ptr(place t2)):
                address a0
                drop a0 t2
                return
            }
            fn f1 = n1 g1 extern
            fn f2 = n2 g2 extern
            fn f3 = n3 g3 {
            b0(v0: ptr(place t3)):
                v1: u64 = const 7
                return
            }
        "#;

pub(super) fn assert_retained_reach(module: &Module, root: FuncId) {
    fn block_ops(
        module: &Module,
        body: &Body,
        block: &Block,
    ) -> Vec<(std::mem::Discriminant<Inst>, Option<Identity>)> {
        block
            .insts
            .get(&body.insts)
            .unwrap()
            .iter()
            .map(|inst| {
                let target = match inst {
                    Inst::Call { call } => match body.calls[call.index()].callee {
                        Callee::Direct(f) => Some(f),
                        _ => None,
                    },
                    Inst::FunctionRef { function, .. } | Inst::DescriptorRef { function, .. } => {
                        Some(*function)
                    }
                    _ => None,
                };
                (
                    std::mem::discriminant(inst),
                    target.map(|f| module.identity(module.functions[f.index()].instance)),
                )
            })
            .collect()
    }
    let mut bodies = Vec::new();
    let identity = |f: FuncId| module.identity(module.functions[f.index()].instance);
    let reach = RetainedReach::visit(module, root, |f, body, blocks| {
        bodies.push((
            identity(f),
            blocks
                .iter()
                .map(|&b| block_ops(module, body, &body.blocks[b]))
                .collect::<Vec<_>>(),
        ));
    });
    let (code, retained) = retain(module, root);
    let retained_id = |f: FuncId| retained.identity(retained.functions[f.index()].instance);
    let expected: Vec<_> = retained
        .functions
        .iter()
        .filter_map(|f| {
            let body = f.body.as_ref()?;
            Some((
                retained.identity(f.instance),
                body.blocks
                    .iter()
                    .map(|b| block_ops(&retained, body, b))
                    .collect::<Vec<_>>(),
            ))
        })
        .collect();
    assert_eq!(bodies, expected);
    assert_eq!(
        reach.external_functions().map(identity).collect::<Vec<_>>(),
        code.slots
            .iter()
            .filter_map(|slot| match slot {
                Slot::External(f) => Some(retained_id(*f)),
                Slot::Builtin(_) => None,
            })
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        reach.finalizers().map(identity).collect::<Vec<_>>(),
        retained
            .types
            .iter()
            .filter_map(|ty| ty.finalizer.map(|f| retained_id(FuncId(f.0))))
            .collect::<Vec<_>>(),
    );
    let mut fast_bodies =
        std::collections::BTreeMap::<FuncId, std::collections::BTreeSet<usize>>::new();
    let fast = FastReach::visit(module, root, |f, _body, blocks| {
        fast_bodies.insert(f, blocks.iter().copied().collect());
    });
    let mut ref_bodies =
        std::collections::BTreeMap::<FuncId, std::collections::BTreeSet<usize>>::new();
    let _ = RetainedReach::visit(module, root, |f, _body, blocks| {
        ref_bodies.insert(f, blocks.iter().copied().collect());
    });
    assert_eq!(fast_bodies, ref_bodies, "FastReach bodies/blocks mismatch");
    assert_eq!(
        fast.external_functions()
            .collect::<std::collections::BTreeSet<_>>(),
        reach
            .external_functions()
            .collect::<std::collections::BTreeSet<_>>(),
        "FastReach external_functions mismatch"
    );
    assert_eq!(
        fast.layouts().collect::<std::collections::BTreeSet<_>>(),
        reach.layouts().collect::<std::collections::BTreeSet<_>>(),
        "FastReach layouts mismatch"
    );
    assert_eq!(
        fast.finalizers().collect::<std::collections::BTreeSet<_>>(),
        reach
            .finalizers()
            .collect::<std::collections::BTreeSet<_>>(),
        "FastReach finalizers mismatch"
    );
}

#[test]
fn shared_callable_retains_codec_makers_required_by_its_slots() {
    let root = FuncId(0);
    let mut module = checked(NESTED_FINALIZERS);
    // The finalizer is an executable slot. Its instance demands Pair's maker.
    module.instances[1].arguments.push(TypeId(2));
    module.instances[1].dictionaries.push("codec[Pair]".into());

    let encoded = encode_shared_callable(&module, root);
    assert_eq!(encoded.bytes, encode(&module, root).bytes);
    assert_eq!(
        hash_shared_callable(&module, root),
        (encoded.hash(), encoded.slots.clone())
    );
    let retained = round_trip(&encoded);
    let pair = retained.types.iter().find(|ty| ty.name == "Pair").unwrap();
    let maker = &retained.functions[pair.codec.unwrap().0 as usize];
    assert_eq!(
        retained.identity(maker.instance).definition.to_string(),
        "app@1/main/maker"
    );

    module.instances[3].definition.item_mut().name = "other_maker".into();
    assert_ne!(encoded.hash(), encode_shared_callable(&module, root).hash());
    assert_eq!(
        hash_shared_callable(&module, root).0,
        encode_shared_callable(&module, root).hash()
    );
}
