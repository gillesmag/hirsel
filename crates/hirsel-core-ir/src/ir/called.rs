//! Executable reach after semantic revisions have been computed. In a closed
//! image a descriptor needs its code only if an entered indirect call can use
//! its convention. Its identity and revision remain observable independently.
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

/// Apply only when all external entry points are in `roots`. Leave the image
/// intact if an entered operation can hand application code to another image
/// or to a runtime callback outside the typed call graph.
pub fn retain(module: &mut Module, mut roots: Vec<FuncId>) {
    if module.functions.iter().any(|f| f.pack_export) {
        return;
    }
    if !module
        .functions
        .iter()
        .filter_map(|f| f.body.as_ref())
        .any(|b| {
            b.insts
                .iter()
                .any(|i| matches!(i, Inst::DescriptorRef { .. }))
        })
    {
        return;
    }
    // Engines enter finalizers from drop recipes. Clone and codec hooks in
    // type metadata are selected by the front and appear as ordinary calls.
    roots.extend(
        module
            .types
            .iter()
            .filter_map(|row| row.finalizer)
            .map(|f| FuncId(f.0)),
    );
    let mut entered = BTreeSet::new();
    let mut described = BTreeSet::new();
    let mut used = BTreeSet::new();
    let mut waiting = BTreeMap::<_, Vec<FuncId>>::new();
    let mut conventions = BTreeMap::new();
    let mut closures = BTreeMap::new();
    let mut convention = |s| {
        *conventions
            .entry(s)
            .or_insert_with(|| step_contexts::convention(module, s, &mut closures))
    };
    while let Some(f) = roots.pop() {
        if !entered.insert(f) {
            continue;
        }
        let Some(body) = &module.functions[f.index()].body else {
            return;
        };
        for inst in &body.insts {
            match *inst {
                Inst::FunctionRef { function, .. } => roots.push(function),
                Inst::DescriptorRef { function, .. } if described.insert(function) => {
                    let key = convention(module.functions[function.index()].signature);
                    if used.contains(&key) {
                        roots.push(function);
                    } else {
                        waiting.entry(key).or_default().push(function);
                    }
                }
                Inst::Call { call } => {
                    let call = &body.calls[call.index()];
                    match call.callee {
                        Callee::Direct(g) => roots.push(g),
                        Callee::Indirect(_) | Callee::Closure(_) => {
                            let key = convention(call.signature);
                            if used.insert(key)
                                && let Some(functions) = waiting.remove(&key)
                            {
                                roots.extend(functions);
                            }
                        }
                        Callee::Runtime(op) if no_callback(op) => {}
                        _ => return,
                    }
                }
                _ => {}
            }
        }
    }
    for i in 0..module.functions.len() {
        let f = FuncId(i as u32);
        if entered.contains(&f) || module.functions[i].body.is_none() {
            continue;
        }
        module.functions[i].body = if described.contains(&f) {
            // Keep a distinct code symbol and the original source revision.
            // Some adapter revisions are resolved by inspecting the direct call
            // in their body before we remove it.
            let revision = module.revision_root(f);
            module.descriptor_revisions.insert(f, revision);
            let sig_id = module.functions[i].signature;
            let sig = module.signatures[sig_id.index()].clone();
            let values = wf::entry_params_mut(module, &sig);
            let mut body = Body {
                values,
                ..Body::default()
            };
            body.blocks.push(Block {
                params: PoolRange::push(
                    &mut body.pools.values,
                    (0..body.values.len() as u32).map(ValueId),
                ),
                insts: PoolRange::EMPTY,
                anchor: None,
                decision: false,
            });
            body.terminators.push(Terminator::Unreachable);
            Some(body)
        } else {
            None
        };
    }
}

fn no_callback(op: RtOp) -> bool {
    use RtOp::*;
    matches!(
        op,
        Closed(_)
            | CompareBytes
            | MapHashBytes
            | MapHashWord
            | MapHashStart
            | MapHashAddWord
            | MapHashAddBytes
            | MapHashFinish
            | MapPlaceWord
            | MapPlaceBytes
            | MapStrongWord
            | MapStrongBytes
            | MapStrongStart
            | Sha256Blocks
            | Sha512Blocks
            | Sha1Blocks
            | Sha1Compress
            | ZeroBytes
            | Xxh3Short
            | Xxh3Stripes
            | Xxh3Blocks
            | Crc32
            | Crc32c
            | Crc64Nvme
            | CtBarrier
            | TryAesRound
            | TryClmul
            | TelemetryEmit
            | TelemetryOpen
            | TelemetryClose
            | TelemetryAdd
            | TelemetryDrain
            | TelemetryCell
            | FailCauses
            | GuestExit
            | GuestTrap
            | CauseNext
            | CauseValue
            | IsolateEnter
            | IsolateLeave
            | IsolateCatch
            | StepRoom
            | StepPaid
            | StepEnter
            | StepRemaining
            | StepEnterClamped
            | StepLeave
            | StepCatch
            | WorkSteps
            | GlueMark
            | GluePush { .. }
            | GluePop { .. }
            | GlueCut
            | ResourceOrigin { .. }
            | StaticString
            | StaticFrozen
            | ByteCapacity { .. }
            | DropStaticStrings
            | ShareStaticFrozen
            | ReleaseStaticBytes
            | ByteGrant { .. }
            | ArgsLen
            | ArgsGet
            | Host(HostOp::Stdout | HostOp::Stderr)
    )
}
