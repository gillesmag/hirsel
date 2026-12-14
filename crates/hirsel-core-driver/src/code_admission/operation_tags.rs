use super::{Backend, BackendSemantics, EngineTag, NativeSemantics};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::{
    AddressBase, AddressId, AddressInfo, Arg, Block, Body, CallId, CallSite, Callee, FuncId,
    HostOp, Inst, Module, Param, PoolRange, RtOp, SigId, Terminator, Ty, TypeId, ValueId, Wait,
    normal, text,
};
use hirsel_core_layout::flow;
use std::collections::BTreeSet;
use std::fmt::Write as _;

fn runtime_probes() -> Module {
    const ITEM: TypeId = TypeId(0);
    let operations = [
        RtOp::Spawn { x: ITEM, r: ITEM },
        RtOp::Join { r: ITEM },
        RtOp::TryJoin { r: ITEM },
        RtOp::Cancel,
        RtOp::Widen,
        RtOp::GiveBack,
        RtOp::CheckCancel,
        RtOp::ChannelNew { item: ITEM },
        RtOp::ChannelDepth,
        RtOp::ChannelSender,
        RtOp::Send { item: ITEM },
        RtOp::TrySend { item: ITEM },
        RtOp::Receive { item: ITEM },
        RtOp::TryReceive { item: ITEM },
        RtOp::ReceiveUntil { item: ITEM },
        RtOp::LatestNew { item: ITEM },
        RtOp::LatestHandle,
        RtOp::LatestPublish { item: ITEM },
        RtOp::LatestRead { item: ITEM },
        RtOp::PostedNew { item: ITEM },
        RtOp::PostedReader,
        RtOp::PostedPublish { item: ITEM },
        RtOp::PostedRead { item: ITEM },
        RtOp::PostedReadIfNewer { item: ITEM },
        RtOp::DestId,
        RtOp::CompareBytes,
        RtOp::Sha256Blocks,
        RtOp::Sha512Blocks,
        RtOp::FailCauses,
        RtOp::GuestExit,
        RtOp::GuestTrap,
        RtOp::CauseNext,
        RtOp::CauseValue,
        RtOp::ArgsLen,
        RtOp::ArgsGet,
        RtOp::IsolateEnter,
        RtOp::IsolateLeave,
        RtOp::IsolateCatch,
        RtOp::StepEnter,
        RtOp::StepEnterClamped,
        RtOp::StepRemaining,
        RtOp::StepLeave,
        RtOp::StepCatch,
        RtOp::StepRoom,
        RtOp::StepPaid,
        RtOp::WorkSteps,
        RtOp::ByteGrant { current: false },
        RtOp::Argon2id,
        RtOp::LaunchWord,
        RtOp::LaunchTarget { view: ITEM },
        RtOp::ServingFields { view: ITEM },
        RtOp::ClassInstallFields { view: ITEM },
        RtOp::PrepareFields { view: ITEM },
        RtOp::ClassInstallReply,
        RtOp::DescribeEmit,
        RtOp::Sha1Blocks,
        RtOp::Sha1Compress,
        RtOp::Xxh3Short,
        RtOp::Xxh3Stripes,
        RtOp::Xxh3Blocks,
        RtOp::LifecycleSession,
        RtOp::StartupScratch,
        RtOp::InstalledBindings { output: ITEM },
        RtOp::AdoptBindings { output: ITEM },
        RtOp::ReleaseBindings,
        RtOp::RunnerCompute {
            output: ITEM,
            input: ITEM,
        },
        RtOp::RunnerGranted {
            output: ITEM,
            input: ITEM,
        },
        RtOp::RunnerTransactLocal {
            output: ITEM,
            draft: ITEM,
            indexes: ITEM,
            input: ITEM,
        },
        RtOp::RunnerTransactServe {
            output: ITEM,
            draft: ITEM,
            indexes: ITEM,
            input: ITEM,
        },
        RtOp::RunnerTransactResume {
            output: ITEM,
            draft: ITEM,
            indexes: ITEM,
            input: ITEM,
        },
        RtOp::RunnerTransactTrigger {
            output: ITEM,
            draft: ITEM,
            indexes: ITEM,
            input: ITEM,
        },
        RtOp::RunnerTransactAttempt {
            output: ITEM,
            draft: ITEM,
            indexes: ITEM,
            input: ITEM,
        },
        RtOp::RunnerQuery {
            output: ITEM,
            declarations: ITEM,
            input: ITEM,
        },
        RtOp::RunnerFencedAttempt {
            output: ITEM,
            draft: ITEM,
            indexes: ITEM,
            input: ITEM,
        },
        RtOp::FrontSession,
        RtOp::IngressRight,
        RtOp::SeatRight,
        RtOp::MapHashBytes,
        RtOp::MapHashWord,
        RtOp::MapHashStart,
        RtOp::MapHashAddWord,
        RtOp::MapHashAddBytes,
        RtOp::MapHashFinish,
        RtOp::ConnNew { item: ITEM },
        RtOp::ConnClient,
        RtOp::ConnSend { item: ITEM },
        RtOp::ConnTrySend { item: ITEM },
        RtOp::ConnReceive { item: ITEM },
        RtOp::ConnTryReceive { item: ITEM },
        RtOp::ConnReceiveUntil { item: ITEM },
        RtOp::SpawnUnit { x: ITEM, r: ITEM },
        RtOp::SpawnUnitOn { x: ITEM, r: ITEM },
        RtOp::CoresAvailable,
        RtOp::CoresSplit,
        RtOp::FrameRecord(ITEM),
        RtOp::Returnable(Wait::Host(HostOp::RecvBounded)),
        RtOp::Returnable(Wait::Host(HostOp::RecvReady)),
        RtOp::Returnable(Wait::Host(HostOp::SendPair)),
        RtOp::ZeroBytes,
        RtOp::GlueMark,
        RtOp::GluePush { frame: TypeId(2) },
        RtOp::GluePop { frame: TypeId(2) },
        RtOp::GlueCut,
        RtOp::MapPlaceWord,
        RtOp::MapPlaceBytes,
        RtOp::MapStrongWord,
        RtOp::MapStrongBytes,
        RtOp::MapStrongStart,
        RtOp::ReceiveRec { item: ITEM },
        RtOp::Crc32,
        RtOp::Crc32c,
        RtOp::CtBarrier,
        RtOp::TryAesRound,
        RtOp::TryClmul,
        RtOp::SecretShare,
        RtOp::Crc64Nvme,
        RtOp::TelemetryEmit,
        RtOp::TelemetryOpen,
        RtOp::TelemetryClose,
        RtOp::TelemetryAdd,
        RtOp::TelemetryDrain,
        RtOp::TelemetryCell,
        RtOp::ProfMark,
        RtOp::ProfLink,
        RtOp::ProfUnitState,
        RtOp::ProfCount,
        RtOp::Transfer { x: ITEM, r: ITEM },
        RtOp::SharedNew { item: ITEM },
        RtOp::SharedShare { item: ITEM },
        RtOp::SharedRelease { item: ITEM },
        RtOp::Mldsa65Verify,
        RtOp::CodeBind,
        RtOp::CodeLoad,
        RtOp::CodeShare,
        RtOp::CodeSlotNew,
        RtOp::CodeActivate,
        RtOp::CodeDispatchBegin,
        RtOp::CodeDispatchEnd,
        RtOp::CodeIdentity,
        RtOp::CodeRevision,
        RtOp::HeldNew { item: ITEM },
        RtOp::HeldTake { item: ITEM },
        RtOp::ResourceOrigin { item: TypeId(1) },
        RtOp::StaticString,
        RtOp::StaticFrozen,
        RtOp::ByteCapacity { carrier: ITEM },
        RtOp::ShareStaticFrozen,
        RtOp::DropStaticStrings,
        RtOp::ReleaseStaticBytes,
        RtOp::DataDecode {
            witness: ITEM,
            bytes: ITEM,
            output: ITEM,
        },
        RtOp::Closed(0),
    ]
    .into_iter()
    .chain(HostOp::ALL.iter().copied().map(RtOp::Host))
    .chain(flow::Op::ALL.iter().copied().map(RtOp::Flow))
    .collect::<Vec<_>>();

    let mut source = String::from(
        "core v1\ntype t0 = own \"Payload\" { a: u64, b: u64, c: u64 }\ntype t1 = resource \"Res\" { id: u64 }\ntype t2 = scoped \"Frame\" { a: u64 }\nsig g0 = () -> ()\n",
    );
    let operation_count = operations.len();
    for i in 0..operation_count {
        writeln!(
            source,
            "inst n{i} = test@0/admission/operation_{i} [] []\nfn f{i} = n{i} g0 {{\nb0:\nreturn\n}}"
        )
        .unwrap();
    }
    writeln!(
        source,
        "inst n{operation_count} = test@0/admission/spawn_unit_adapter [] []\nfn f{operation_count} = n{operation_count} g0 {{\nb0:\nreturn\n}}"
    )
    .unwrap();
    let mut module = text::parse(&source).unwrap();
    let probe_pt = hirsel_core_layout::PtRef(module.pointees.len() as u32);
    module.pointees.push(hirsel_core_ir::Pointee::Token(
        hirsel_core_ir::TokenKind::Env,
    ));
    let probe_ptr = Ty::Ptr(probe_pt);
    let materialize_ty = |ty: hirsel_core_ir::RtTy| match ty {
        hirsel_core_ir::RtTy::Scalar(s) => Ty::Scalar(s),
        hirsel_core_ir::RtTy::Vector(v) => Ty::Vector(v),
        hirsel_core_ir::RtTy::Ptr(_) => probe_ptr,
    };
    for (function, op) in module.functions.iter_mut().zip(operations) {
        let desc = op.descriptor();
        let sig = hirsel_core_ir::Signature::new(
            desc.params
                .into_iter()
                .map(|p| match p {
                    hirsel_core_ir::RtParam::Value(t) => Param::Value(materialize_ty(t)),
                    hirsel_core_ir::RtParam::Address { place, loan } => {
                        Param::Address { place, loan }
                    }
                    hirsel_core_ir::RtParam::Own(_) => Param::Own(probe_pt),
                    hirsel_core_ir::RtParam::Borrow { loan, .. } => {
                        Param::Borrow { pt: probe_pt, loan }
                    }
                })
                .collect(),
            desc.results
                .into_iter()
                .map(|t| hirsel_core_ir::Result_::carried(materialize_ty(t)))
                .collect(),
            None,
        );
        let signature = SigId(module.signatures.len() as u32);
        let mut body = Body::default();
        let args = sig.params.iter().enumerate().map(|(index, param)| {
            let value = ValueId(body.values.len() as u32);
            match *param {
                Param::Value(_) | Param::Own(_) | Param::Borrow { .. } => {
                    body.values.push(param.word(|_| probe_ptr));
                    if index == 2 && matches!(op, RtOp::SpawnUnit { .. } | RtOp::SpawnUnitOn { .. })
                    {
                        body.insts.push(Inst::FunctionRef {
                            result: value,
                            function: FuncId(operation_count as u32),
                        });
                    }
                    Arg::Value(value)
                }
                Param::Address { place, .. } => {
                    body.values.push(probe_ptr);
                    let address = AddressId(body.addresses.len() as u32);
                    body.addresses.push(AddressInfo {
                        base: AddressBase::Value(value),
                        ty: place,
                        steps: PoolRange::EMPTY,
                    });
                    body.insts.push(Inst::Address {
                        address,
                        fail: None,
                    });
                    Arg::Address(address)
                }
            }
        });
        let args = PoolRange::push(&mut body.pools.args, args);
        let params = PoolRange::push(
            &mut body.pools.values,
            (0..body.values.len() as u32).map(ValueId),
        );
        let first_result = body.values.len() as u32;
        body.values.extend(sig.results.iter().map(|r| r.ty()));
        let results = PoolRange::push(
            &mut body.pools.values,
            (first_result..body.values.len() as u32).map(ValueId),
        );
        body.calls.push(CallSite {
            callee: Callee::Runtime(op),
            signature,
            args,
            results,
            fail: None,
            cold: false,
        });
        body.insts.push(Inst::Call { call: CallId(0) });
        body.inst_anchors.resize(body.insts.len(), None);
        body.blocks.push(Block {
            params,
            insts: PoolRange::new(0, body.insts.len() as u32),
            anchor: None,
            decision: false,
        });
        body.terminators.push(Terminator::Return(results));
        function.signature = signature;
        function.body = Some(body);
        module.signatures.push(sig);
    }
    module
}

#[test]
fn every_admitted_tag_lowers_in_both_engines() {
    let samples = [
        (
            "arithmetic",
            include_str!("../../../hirsel-core-ir/samples/arith.core"),
        ),
        (
            "comparison",
            include_str!("../../../hirsel-core-ir/samples/compare-convert.core"),
        ),
        (
            "scalars",
            include_str!("../../../hirsel-core-ir/samples/scalar-rows.core"),
        ),
        (
            "sequences",
            include_str!("../../../hirsel-core-ir/samples/sequences.core"),
        ),
        (
            "counted storage",
            include_str!("../../../hirsel-core-ir/samples/counted.core"),
        ),
        (
            "channel cleanup",
            include_str!("../../../hirsel-core-ir/samples/receiver-chain.core"),
        ),
        (
            "finalizer",
            include_str!("../../../hirsel-core-ir/samples/finalizer.core"),
        ),
        (
            "budget",
            include_str!("../../../hirsel-core-ir/samples/admission.core"),
        ),
        (
            "moves",
            include_str!("../../../hirsel-core-ir/samples/counted-frames.core"),
        ),
        (
            "variants",
            include_str!("../../../hirsel-core-ir/samples/variants.core"),
        ),
        (
            "closed sequences",
            include_str!("../../../hirsel-core-ir/samples/failure.core"),
        ),
        (
            "region text",
            include_str!("../../../hirsel-core-ir/samples/region-text.core"),
        ),
        (
            "writer last",
            include_str!("../../../hirsel-core-ir/samples/writer-last.core"),
        ),
        (
            "writer index",
            include_str!("../../../hirsel-core-ir/samples/writer-index.core"),
        ),
        (
            "clone and sequence offsets",
            include_str!("../../../hirsel-core-ir/samples/clone-locator.core"),
        ),
        ("other instructions", include_str!("operation_tags.core")),
        (
            "writer and locator operations",
            include_str!("operation_tags_writers.core"),
        ),
    ];
    let mut exercised = [const { BTreeSet::new() }; 5];
    let modules = [("runtime operation probes", runtime_probes())]
        .into_iter()
        .chain(samples.into_iter().map(|(name, source)| {
            (
                name,
                text::parse(source).unwrap_or_else(|err| panic!("{name}: {err:?}")),
            )
        }));
    for (name, module) in modules {
        let layouts = hirsel_core_layout::compute(&module.types).unwrap();
        hirsel_cranelift::core::emit_object_with_layouts(
            &module,
            &layouts,
            &hirsel_cranelift::core::Options {
                target: "x86_64-unknown-linux-gnu",
                codegen: hirsel_core_ids::CodegenProfile::Dev,
                debug_lines: false,
            },
            ContentHash([0; 32]),
        )
        .unwrap_or_else(|err| panic!("Cranelift {name}: {err}"));
        hirsel_llvm_lazy::core::emit_object(&module, hirsel_llvm_lazy::core::Optimization::None)
            .unwrap_or_else(|err| panic!("LLVM {name}: {err}"));

        for body in module
            .functions
            .iter()
            .filter_map(|function| function.body.as_ref())
        {
            exercised[0].extend(body.insts.iter().map(normal::instruction_tag));
            exercised[4].extend(body.terminators.iter().map(normal::terminator_tag));
            for call in &body.calls {
                if let Callee::Runtime(op) = call.callee {
                    exercised[1].insert(normal::runtime_tag(&op));
                    match op {
                        RtOp::Host(op) | RtOp::Returnable(Wait::Host(op)) => {
                            exercised[2].insert(normal::host_tag(&op));
                        }
                        RtOp::Flow(op) => {
                            exercised[3].insert(normal::flow_tag(&op));
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    let families = [
        EngineTag::Instruction,
        EngineTag::Runtime,
        EngineTag::Host,
        EngineTag::Flow,
        EngineTag::Terminator,
    ];
    for (family, exercised) in families.into_iter().zip(exercised) {
        for number in 0..=u8::MAX {
            let tag = family(number);
            for backend in [Backend::Cranelift, Backend::Llvm] {
                assert_eq!(
                    NativeSemantics.supports_tag(backend, tag),
                    exercised.contains(&number),
                    "{backend:?} {tag:?}: admission and native emission disagree"
                );
            }
        }
    }
}
