//! Pair successful byte-scope entries with their exits in the local CFG.
use crate::{
    BlockId, Body, Callee, FuncId, Inst, Module, Terminator, failure,
    ir::{for_each_successor, terminator_successors},
};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// Instruction indices of matched exits whose region passes `permits`.
///
/// The successful branch must test the admission result directly. We walk the
/// region up to its first exits, including instruction failures and raises.
/// Entry from outside the region, escape without an exit, and nested byte
/// scopes all invalidate the proof for this entry.
pub fn matched_exits(body: &Body, permits: impl Fn(&Inst) -> bool) -> BTreeSet<usize> {
    let mut exits = BTreeSet::new();
    match_scopes(
        body,
        &permits,
        &|inst| inst.can_fail(body) || inst.fail(body).is_some(),
        true,
        |_, matched| {
            exits.extend(matched);
        },
    );
    exits
}

fn match_scopes(
    body: &Body,
    permits: &impl Fn(&Inst) -> bool,
    may_fail: &impl Fn(&Inst) -> bool,
    allow_raise: bool,
    mut matched_scope: impl FnMut(usize, Vec<usize>),
) {
    if !body
        .insts
        .iter()
        .any(|inst| matches!(inst, Inst::LimitEnter { .. }))
    {
        return;
    }

    let mut incoming = vec![0; body.blocks.len()];
    incoming[0] = 1; // Function entry is an edge too.
    for block in 0..body.blocks.len() {
        for_each_successor(body, block, |next| incoming[next.index()] += 1);
    }

    for (block, term) in body.terminators.iter().enumerate() {
        let Terminator::Branch { condition, yes, no } = *term else {
            continue;
        };
        let success = body.edges[yes.index()].target;
        if success == body.edges[no.index()].target {
            continue;
        }
        let rows = body.blocks[block].insts.get(&body.insts).unwrap();
        for (offset, inst) in rows.iter().enumerate().rev() {
            if let Inst::LimitEnter { admitted, .. } = *inst {
                if admitted == condition
                    && let Some(matched) =
                        region(body, permits, may_fail, allow_raise, &incoming, success)
                {
                    matched_scope(body.blocks[block].insts.start as usize + offset, matched);
                }
                break;
            }
            if matches!(inst, Inst::LimitExit) || !permits(inst) || may_fail(inst) {
                break;
            }
        }
    }
}

fn region(
    body: &Body,
    permits: &impl Fn(&Inst) -> bool,
    may_fail: &impl Fn(&Inst) -> bool,
    allow_raise: bool,
    incoming: &[usize],
    success: BlockId,
) -> Option<Vec<usize>> {
    let mut inside = BTreeMap::from([(success, 1)]);
    let mut pending = vec![success];
    let mut exits = Vec::new();
    'blocks: while let Some(block) = pending.pop() {
        let mut follow = |next: BlockId| match inside.entry(next) {
            Entry::Occupied(mut count) => *count.get_mut() += 1,
            Entry::Vacant(slot) => {
                slot.insert(1);
                pending.push(next);
            }
        };
        let range = body.blocks[block.index()].insts;
        for (offset, inst) in range.get(&body.insts).unwrap().iter().enumerate() {
            if matches!(inst, Inst::LimitExit) {
                exits.push(range.start as usize + offset);
                continue 'blocks;
            }
            if matches!(inst, Inst::LimitEnter { .. }) || !permits(inst) {
                return None;
            }
            if may_fail(inst) {
                follow(inst.fail(body)?);
            }
        }
        match body.terminators[block.index()] {
            Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. } => {
                terminator_successors(body, block.index(), follow);
            }
            Terminator::Raise {
                cleanup: Some(next),
                ..
            } if allow_raise => follow(next),
            Terminator::Return(_)
            | Terminator::Propagate
            | Terminator::Unreachable
            | Terminator::Raise { .. } => return None,
        }
    }
    // Count only edges reached before an exit. A branch or failure after an
    // exit in a visited block can still be a side entrance.
    if exits.is_empty()
        || inside
            .iter()
            .any(|(block, &seen)| seen != incoming[block.index()])
    {
        return None;
    }
    Some(exits)
}

/// Native instruction rows whose reservation can be omitted in a non-observing runtime.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct NativeRows(BTreeSet<usize>);

impl NativeRows {
    pub fn empty() -> &'static Self {
        static EMPTY: NativeRows = NativeRows(BTreeSet::new());
        &EMPTY
    }

    pub fn contains(&self, row: usize) -> bool {
        self.0.contains(&row)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Compute on the final bodies, before partitioning. Keep only the rows actually
/// used: a change in a callee matters to a caller's object only if its plan changes.
pub fn native_rows(module: &Module, observed: bool) -> BTreeMap<FuncId, NativeRows> {
    let mut plans = BTreeMap::new();
    if observed
        || module.law_observation
        || module.law_reach.is_some()
        || module.store_teardown
        || module.coverage.is_some()
    {
        return plans;
    }
    let mut callees = None;
    for (i, function) in module.functions.iter().enumerate() {
        let Some(body) = &function.body else { continue };
        if !body
            .insts
            .iter()
            .any(|i| matches!(i, Inst::LimitEnter { .. }))
        {
            continue;
        }
        let constants = failure::constants(body);
        let direct = if body
            .calls
            .iter()
            .any(|site| matches!(site.callee, Callee::Direct(_)))
        {
            callees
                .get_or_insert_with(|| transparent_callees(module))
                .as_slice()
        } else {
            &[]
        };
        let permits = |inst: &Inst| match inst {
            Inst::Call { call } => matches!(body.calls[call.index()].callee,
                Callee::Direct(id) if direct[id.index()]),
            _ => local(body, &constants, inst),
        };
        let mut rows = NativeRows::default();
        // None of the permitted rows can raise on either native engine.
        match_scopes(body, &permits, &|_| false, false, |enter, exits| {
            rows.0.insert(enter);
            rows.0.extend(exits);
        });
        if !rows.is_empty() {
            plans.insert(FuncId(i as u32), rows);
        }
    }
    plans
}

/// A target must have a body and every path through that body must preserve
/// funding. Prove a callee before its callers. Unresolved and recursive calls
/// stay opaque. A step dispatcher can enter the checked body or its variant.
fn transparent_callees(module: &Module) -> Vec<bool> {
    let n = module.functions.len();
    let mut callers = vec![Vec::new(); n];
    let mut outstanding = vec![None; n];
    let mut ready = Vec::new();
    for (i, f) in module.functions.iter().enumerate() {
        let Some(body) = &f.body else { continue };
        let Some(mut dependencies) = transparent_dependencies(body) else {
            continue;
        };
        if let Some(free) = module
            .step_free
            .get(&FuncId(i as u32))
            .filter(|s| s.dispatch)
        {
            dependencies.push(free.body);
        }
        outstanding[i] = Some(dependencies.len());
        if dependencies.is_empty() {
            ready.push(i);
        }
        for dep in dependencies {
            callers[dep.index()].push(i);
        }
    }
    while let Some(done) = ready.pop() {
        for &caller in &callers[done] {
            let count = outstanding[caller].as_mut().unwrap();
            *count -= 1;
            if *count == 0 {
                ready.push(caller);
            }
        }
    }
    outstanding
        .into_iter()
        .map(|count| count == Some(0))
        .collect()
}

/// A named failure successor of an otherwise transparent direct call can
/// only run if the dependency fails to qualify. In that case the caller
/// itself is disqualified. Ignore unreachable cleanup left by stack elision.
fn transparent_dependencies(body: &Body) -> Option<Vec<FuncId>> {
    if body.blocks.is_empty() || !body.parked_returns.is_empty() {
        return None;
    }
    let constants = failure::constants(body);
    let mut dependencies = Vec::new();
    let mut visited = vec![false; body.blocks.len()];
    let mut pending = vec![0];
    while let Some(block) = pending.pop() {
        if std::mem::replace(&mut visited[block], true) {
            continue;
        }
        for inst in body.blocks[block].insts.get(&body.insts)? {
            if let Inst::Call { call } = inst
                && let Callee::Direct(id) = body.calls[call.index()].callee
            {
                dependencies.push(id);
            } else if !local(body, &constants, inst) {
                return None;
            }
        }
        match body.terminators[block] {
            Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. } => {
                terminator_successors(body, block, |next| pending.push(next.index()))
            }
            Terminator::Return(_) => {}
            _ => return None,
        }
    }
    Some(dependencies)
}

fn local(body: &Body, constants: &[Option<u64>], inst: &Inst) -> bool {
    match inst {
        Inst::Binary {
            op, left, right, ..
        } if failure::constant_safe(*op, body.values[left.index()], constants[right.index()]) => {
            true
        }
        Inst::Const { .. }
        | Inst::ReadStatic { .. }
        | Inst::FunctionRef { .. }
        | Inst::DescriptorRef { .. }
        | Inst::Unary { .. }
        | Inst::CompactWidth { .. }
        | Inst::Copy { .. }
        | Inst::Move { .. }
        | Inst::LayoutConst { .. }
        | Inst::Case { .. }
        | Inst::SetCase { .. }
        | Inst::Simd { .. }
        | Inst::SimdTernary { .. }
        | Inst::SimdShuffle { .. }
        | Inst::SimdExtract { .. }
        | Inst::PutLanes { .. }
        | Inst::Prefetch { .. }
        | Inst::Binary { .. }
        | Inst::Compare { .. }
        | Inst::Convert { .. }
        | Inst::IntArith { .. }
        | Inst::ScalarUnary { .. }
        | Inst::MulAdd { .. }
        | Inst::Address { .. }
        | Inst::Read { .. }
        | Inst::Store { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::Mark { .. }
        | Inst::Unmark { .. }
        | Inst::UpdateMask { .. }
        | Inst::Pointer { .. } => !inst.can_fail(body),
        _ => false,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    const LOOP_AND_CLEANUP: &str = "
core v1
sig g0 = (bool) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
b0(v0: bool):
  v1: u64 = const 8
  v2: bool, v3: u64 = limit_enter v1
  branch v2, b1, b6
b1:
  step fail b5
  branch v0, b2, b3
b2:
  branch v0, b1, b4
b3:
  raise bounds cleanup b5
b4:
  limit_exit
  return
b5:
  limit_exit
  propagate
b6:
  return
}
";

    #[test]
    fn native_calls_require_a_closed_transparent_body() {
        let caller = "core v1
sig g0 = (ptr(storage seq u8), u64) -> ()
sig g1 = (ptr(fn g0), u64) -> ()
inst n0 = app@1/scope/main [] []
inst n1 = app@1/scope/outer [] []
inst n2 = app@1/scope/inner [] []
fn f0 = n0 g0 {
b0(v0: ptr(storage seq u8), v1: u64):
  v2: bool, v3: u64 = limit_enter v1
  branch v2, b1, b2
b1:
  call f1 g0 (v0, v1)
  limit_exit
  jump b2
b2:
  return
}
fn f1 = n1 g0 {
b0(v0: ptr(storage seq u8), v1: u64):
  call f2 g0 (v0, v1)
  return
}
";
        let inner = "fn f2 = n2 g0 {\nb0(v0: ptr(storage seq u8), v1: u64):\n  return\n}\n";
        let valid = format!("{caller}{inner}");
        let m = crate::text::parse(&valid).unwrap();
        crate::wf::module(&m).unwrap();
        let body = m.functions[0].body.as_ref().unwrap();
        let plan = native_rows(&m, false);
        assert!(plan[&FuncId(0)].contains(body.blocks[0].insts.start as usize));
        assert!(plan[&FuncId(0)].contains(body.blocks[1].insts.start as usize + 1));
        assert!(native_rows(&m, true).is_empty());

        for opaque in [
            format!("{caller}fn f2 = n2 g0 extern\n"),
            valid.replace("call f2", "call v0"),
            valid.replace(inner, &inner.replace("  return", "  step\n  return")),
            valid.replace(
                inner,
                &inner.replace("  return", "  free v0 charge v1\n  return"),
            ),
            valid.replace(
                inner,
                &inner.replace("  return", "  call f1 g0 (v0, v1)\n  return"),
            ),
            valid.replace("b2:\n  return", "b2:\n  step fail b1\n  return"),
            valid.replace("  limit_exit\n  jump b2", "  return"),
        ] {
            let m = crate::text::parse(&opaque).unwrap();
            assert!(native_rows(&m, false).is_empty(), "{opaque}");
        }
    }

    #[test]
    fn pairs_loop_and_exceptional_exits() {
        let module = crate::text::parse(LOOP_AND_CLEANUP).unwrap();
        let body = module.functions[0].body.as_ref().unwrap();
        assert_eq!(
            matched_exits(body, |_| true),
            BTreeSet::from([
                body.blocks[4].insts.start as usize,
                body.blocks[5].insts.start as usize,
            ])
        );
    }

    #[test]
    fn refuses_edges_without_a_unique_open_scope() {
        for malformed in [
            LOOP_AND_CLEANUP.replace("b6:\n  return", "b6:\n  jump b5"),
            LOOP_AND_CLEANUP.replace("limit_exit\n  return", "limit_exit\n  jump b1"),
            LOOP_AND_CLEANUP.replace("step fail b5", "step"),
            LOOP_AND_CLEANUP.replace("raise bounds cleanup b5", "raise bounds"),
            LOOP_AND_CLEANUP.replace("b4:\n  limit_exit\n", "b4:\n"),
            LOOP_AND_CLEANUP.replace(
                "v2: bool, v3: u64 = limit_enter v1\n  branch v2, b1, b6",
                "v2: bool, v3: u64 = limit_enter v1\n  step fail b5\n  branch v2, b1, b6",
            ),
        ] {
            let module = crate::text::parse(&malformed).unwrap();
            let body = module.functions[0].body.as_ref().unwrap();
            assert!(matched_exits(body, |_| true).is_empty(), "{malformed}");
        }
    }

    #[test]
    fn nested_scope_certifies_only_inner_exit() {
        const NESTED: &str = "
core v1
sig g0 = (u64) -> ()
inst n0 = app@1/main/f [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 8
  v2: bool, v3: u64 = limit_enter v1
  branch v2, b1, b6
b1:
  v4: bool, v5: u64 = limit_enter v1
  branch v4, b2, b5
b2:
  switch v0 [0 -> b3, 1 -> b4] else b3
b3:
  limit_exit
  limit_exit
  return
b4:
  limit_exit
  jump b5
b5:
  limit_exit
  return
b6:
  return
}
";
        let module = crate::text::parse(NESTED).unwrap();
        let body = module.functions[0].body.as_ref().unwrap();
        assert_eq!(
            matched_exits(body, |_| true),
            BTreeSet::from([
                body.blocks[3].insts.start as usize,
                body.blocks[4].insts.start as usize,
            ])
        );
    }
}
