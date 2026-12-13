use super::*;
use hirsel_core_ids::DefPath;

fn bare_module(functions: Vec<Function>) -> Module {
    let mut module = Module::default();
    module.signatures.push(Signature {
        dest: None,
        params: vec![],
        results: vec![],
        anchors: vec![],
        never: false,
    });
    module.signatures.push(Signature {
        dest: None,
        params: vec![
            Param::Value(Ty::Scalar(Scalar::U64)),
            Param::Value(Ty::Scalar(Scalar::U64)),
        ],
        results: vec![Result_::Value(Ty::Scalar(Scalar::U64))],
        anchors: vec![],
        never: false,
    });
    for i in 0..functions.len() {
        module.instances.push(InstanceKey {
            definition: DefPath::core(&format!("f{i}")),
            arguments: vec![],
            dictionaries: vec![],
        });
    }
    module.functions = functions;
    module
}

fn func(instance: usize, body: Option<Body>) -> Function {
    Function {
        instance: InstanceId(instance as u32),
        signature: SigId(0),
        body,
        versioned: false,
        cold: false,
        pack_export: false,
    }
}

fn body_with_launch_word_const(field: u64) -> Body {
    let mut body = Body {
        values: vec![
            Ty::Scalar(Scalar::U64),
            Ty::Scalar(Scalar::U64),
            Ty::Scalar(Scalar::U64),
        ],
        ..Body::default()
    };
    let args = PoolRange::push(
        &mut body.pools.args,
        [Arg::Value(ValueId(0)), Arg::Value(ValueId(1))],
    );
    let results = PoolRange::push(&mut body.pools.values, [ValueId(2)]);
    body.calls.push(CallSite {
        callee: Callee::Runtime(RtOp::LaunchWord),
        signature: SigId(1),
        args,
        results,
        fail: None,
        cold: false,
    });
    body.insts.push(Inst::Const {
        result: ValueId(0),
        bits: field,
    });
    body.insts.push(Inst::Const {
        result: ValueId(1),
        bits: 0,
    });
    body.insts.push(Inst::Call { call: CallId(0) });
    body.inst_anchors = vec![None; body.insts.len()];
    body.blocks.push(Block {
        params: PoolRange::EMPTY,
        insts: PoolRange::new(0, body.insts.len() as u32),
        anchor: None,
        decision: false,
    });
    body.terminators.push(Terminator::Return(PoolRange::EMPTY));
    body
}

fn body_with_launch_word_dynamic() -> Body {
    let mut body = Body {
        values: vec![
            Ty::Scalar(Scalar::U64),
            Ty::Scalar(Scalar::U64),
            Ty::Scalar(Scalar::U64),
        ],
        ..Body::default()
    };
    let params = PoolRange::push(&mut body.pools.values, [ValueId(0)]);
    let args = PoolRange::push(
        &mut body.pools.args,
        [Arg::Value(ValueId(0)), Arg::Value(ValueId(1))],
    );
    let results = PoolRange::push(&mut body.pools.values, [ValueId(2)]);
    body.calls.push(CallSite {
        callee: Callee::Runtime(RtOp::LaunchWord),
        signature: SigId(1),
        args,
        results,
        fail: None,
        cold: false,
    });
    body.insts.push(Inst::Const {
        result: ValueId(1),
        bits: 0,
    });
    body.insts.push(Inst::Call { call: CallId(0) });
    body.inst_anchors = vec![None; body.insts.len()];
    body.blocks.push(Block {
        params,
        insts: PoolRange::new(0, body.insts.len() as u32),
        anchor: None,
        decision: false,
    });
    body.terminators.push(Terminator::Return(PoolRange::EMPTY));
    body
}

fn body_with_rt_op(op: RtOp) -> Body {
    let mut body = Body::default();
    body.calls.push(CallSite {
        callee: Callee::Runtime(op),
        signature: SigId(0),
        args: PoolRange::EMPTY,
        results: PoolRange::EMPTY,
        fail: None,
        cold: false,
    });
    body.insts.push(Inst::Call { call: CallId(0) });
    body.inst_anchors = vec![None];
    body.blocks.push(Block {
        params: PoolRange::EMPTY,
        insts: PoolRange::new(0, 1),
        anchor: None,
        decision: false,
    });
    body.terminators.push(Terminator::Return(PoolRange::EMPTY));
    body
}

fn body_calling(callees: &[FuncId], refs: &[FuncId]) -> Body {
    let mut body = Body::default();
    for &target in callees {
        let call = CallId(body.calls.len() as u32);
        body.calls.push(CallSite {
            callee: Callee::Direct(target),
            signature: SigId(0),
            args: PoolRange::EMPTY,
            results: PoolRange::EMPTY,
            fail: None,
            cold: false,
        });
        body.insts.push(Inst::Call { call });
    }
    for &target in refs {
        let result = ValueId(body.values.len() as u32);
        body.values.push(Ty::Scalar(Scalar::U64));
        body.insts.push(Inst::FunctionRef {
            result,
            function: target,
        });
    }
    body.inst_anchors = vec![None; body.insts.len()];
    body.blocks.push(Block {
        params: PoolRange::EMPTY,
        insts: PoolRange::new(0, body.insts.len() as u32),
        anchor: None,
        decision: false,
    });
    body.terminators.push(Terminator::Return(PoolRange::EMPTY));
    body
}

#[test]
fn reads_launch_digest_distinguishes_digest_and_metadata_fields() {
    for metadata_field in [0, 3, 4, 5, 12, 16, 20, 28, 32, 33, 34] {
        assert!(
            !reads_launch_digest(&body_with_launch_word_const(metadata_field)),
            "non-digest launch_word field {metadata_field} must not require digest"
        );
    }
    for digest_field in [1, 2] {
        assert!(
            reads_launch_digest(&body_with_launch_word_const(digest_field)),
            "digest launch_word field {digest_field} must require digest"
        );
    }
    assert!(reads_launch_digest(&body_with_launch_word_dynamic()));
    assert!(reads_launch_digest(&body_with_rt_op(RtOp::PrepareFields {
        view: TypeId(0),
    })));
    assert!(reads_launch_digest(&body_with_rt_op(RtOp::ServingFields {
        view: TypeId(0),
    })));
    assert!(!reads_launch_digest(&body_with_rt_op(RtOp::LaunchTarget {
        view: TypeId(0),
    })));
}

#[test]
fn specialize_library_marks_launches_only_for_digest_readers() {
    let mut module = bare_module(vec![
        func(0, Some(body_with_launch_word_const(0))),
        func(1, Some(body_with_launch_word_const(5))),
        func(2, Some(body_with_launch_word_const(1))),
        func(3, Some(body_with_launch_word_dynamic())),
        func(
            4,
            Some(body_with_rt_op(RtOp::PrepareFields { view: TypeId(0) })),
        ),
        func(
            5,
            Some(body_with_rt_op(RtOp::ServingFields { view: TypeId(0) })),
        ),
    ]);
    let roots = (0..6).map(FuncId).collect::<Vec<_>>();
    let summaries = specialize_library(&mut module, &roots);
    assert_eq!(
        summaries.iter().map(|s| s.launches).collect::<Vec<_>>(),
        vec![false, false, true, true, true, true]
    );
}

#[test]
fn uses_launch_digest_ignores_unreachable_bodies_and_dead_external_summaries() {
    let module = bare_module(vec![
        func(0, Some(body_calling(&[FuncId(1), FuncId(2)], &[]))),
        func(1, Some(body_with_launch_word_const(0))),
        func(2, None),
        func(3, Some(body_with_launch_word_const(1))),
        func(4, None),
    ]);
    let mut external = BTreeMap::new();
    external.insert(
        module.code_identity(FuncId(2)),
        Summary {
            free: false,
            opens_bound: false,
            launches: false,
            calls_values: 0,
        },
    );
    external.insert(
        module.code_identity(FuncId(4)),
        Summary {
            free: false,
            opens_bound: false,
            launches: true,
            calls_values: 0,
        },
    );
    assert!(!uses_launch_digest(&module, &[FuncId(0)], &external));

    let mut via_ref = module.clone();
    via_ref.functions[0].body = Some(body_calling(&[FuncId(1)], &[FuncId(3)]));
    assert!(uses_launch_digest(&via_ref, &[FuncId(0)], &external));

    let mut via_ext = module.clone();
    via_ext.functions[0].body = Some(body_calling(&[FuncId(4)], &[]));
    assert!(uses_launch_digest(&via_ext, &[FuncId(0)], &external));
}
