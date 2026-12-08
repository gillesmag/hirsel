//! FAIL-17 facts for a private native body, after layout and before ABI selection.
use super::*;
use hirsel_core_layout::{Layout, RecipeRow, Repr};
use std::borrow::Cow;

/// The largest frame, in bytes of slots, a body may have and still leave out its
/// `stack_check` (FAIL-17): a leaf of at most this much fits in the engine reserve.
pub const STACK_LEAF_SLOT_BYTES: u64 = 4096;

/// Total bytes of native slots. A non-fixed slot or overflow rules out elision.
pub fn frame_slot_bytes(body: &Body, types: &[Row], recipes: &[RecipeRow]) -> u64 {
    body.slots.iter().fold(0u64, |sum, &slot| {
        sum.saturating_add(match slot {
            PlaceTy::Value(Ty::Ptr(_)) => 8,
            PlaceTy::Value(Ty::Scalar(s)) => s.size(),
            PlaceTy::Value(Ty::Vector(v)) => v.size(),
            PlaceTy::Declared(t) => match (types[t.index()].repr, &recipes[t.index()].layout) {
                (Repr::Resource | Repr::Region, _) => 8,
                (_, Layout::Fixed(f)) => f.size,
                _ => u64::MAX,
            },
        })
    })
}

/// The most activations an unchecked chain may stack: a body that leaves out
/// its `stack_check` calls only bodies that leave out theirs, this many deep.
const STACK_LEAF_FRAMES: u8 = 4;

/// Apply FAIL-17's small-leaf reserve before native failure analysis. Cleanup
/// that may call a user finalizer keeps its own checked activation.
///
/// A body qualifies when everything it can put on the stack is bounded and
/// small: its own slots plus those of the deepest chain of direct callees
/// that qualified before it stay within [`STACK_LEAF_SLOT_BYTES`], at most
/// [`STACK_LEAF_FRAMES`] activations deep. A function on a call cycle never
/// qualifies, because none of the cycle's members qualifies first, so every
/// recursion still meets a check.
pub fn specialize_stack_leaves<'a>(
    mut module: Cow<'a, Module>,
    recipes: &[RecipeRow],
) -> Cow<'a, Module> {
    // Slot bytes and activations of the deepest unchecked chain from each
    // function this pass discharged.
    let mut chains: Vec<Option<(u64, u8)>> = vec![None; module.functions.len()];
    loop {
        let mut grew = false;
        for i in 0..module.functions.len() {
            let Some(body) = &module.functions[i].body else {
                continue;
            };
            if chains[i].is_some()
                || !body
                    .insts
                    .iter()
                    .any(|i| matches!(i, Inst::StackCheck { .. }))
                || body.insts.iter().any(
                    |inst| matches!(inst, Inst::Drop { ty, .. } if recipes[ty.index()].drop.is_some()),
                )
            {
                continue;
            }
            // Flow, host operations and other runtime dispatch may reenter
            // user code. Only count runtime calls with known bounded work on
            // the current stack as leaf calls.
            let below = body.calls.iter().try_fold((0u64, 0u8), |deepest, c| {
                let chain = match c.callee {
                    Callee::Runtime(
                        RtOp::WorkSteps
                        | RtOp::ByteGrant { .. }
                        | RtOp::DestId
                        | RtOp::CompareBytes
                        | RtOp::ZeroBytes
                        | RtOp::ByteCapacity { .. }
                        | RtOp::MapHashWord
                        | RtOp::MapHashBytes
                        | RtOp::MapHashStart
                        | RtOp::MapHashAddWord
                        | RtOp::MapHashAddBytes
                        | RtOp::MapHashFinish,
                    ) => (0, 0),
                    Callee::Direct(f) => chains[f.index()]?,
                    _ => return None,
                };
                Some((deepest.0.max(chain.0), deepest.1.max(chain.1)))
            });
            let Some((bytes, frames)) = below else {
                continue;
            };
            let bytes = bytes.saturating_add(frame_slot_bytes(body, &module.types, recipes));
            if bytes > STACK_LEAF_SLOT_BYTES || frames >= STACK_LEAF_FRAMES {
                continue;
            }
            let covered = crate::coverage::in_scope(&module, FuncId(i as u32));
            module.to_mut().functions[i]
                .body
                .as_mut()
                .unwrap()
                .remove_stack_checks(|_| true, covered);
            chains[i] = Some((bytes, frames + 1));
            grew = true;
        }
        if !grew {
            return module;
        }
    }
}

impl Body {
    /// Discard only checks the caller proved redundant. A cleanup reachable by
    /// another failure edge still owns its arguments and must stay in the CFG.
    pub fn remove_stack_checks(&mut self, proven: impl Fn(usize) -> bool, covered: bool) {
        let remove =
            |index: usize| matches!(self.insts[index], Inst::StackCheck { .. }) && proven(index);
        let mut live = vec![true; self.blocks.len()];
        // Coverage enumerates source decisions even in unreachable blocks.
        if !covered
            && self
                .insts
                .iter()
                .enumerate()
                .any(|(i, inst)| matches!(inst, Inst::StackCheck { fail: Some(_) }) && proven(i))
        {
            live.fill(false);
            live[0] = true;
            let mut pending = vec![0];
            while let Some(b) = pending.pop() {
                let mut visit = |next: BlockId| {
                    if !std::mem::replace(&mut live[next.index()], true) {
                        pending.push(next.index());
                    }
                };
                let range = self.blocks[b].insts;
                for i in range.start..range.start + range.len {
                    if !remove(i as usize)
                        && let Some(fail) = self.insts[i as usize].fail(self)
                    {
                        visit(fail);
                    }
                }
                flow::terminator_successors(self, b, visit);
            }
        }
        let mut insts = Vec::with_capacity(self.insts.len());
        let mut anchors = Vec::with_capacity(self.inst_anchors.len());
        for (b, block) in self.blocks.iter_mut().enumerate() {
            let start = insts.len() as u32;
            if live[b] {
                for i in block.insts.start..block.insts.start + block.insts.len {
                    if !remove(i as usize) {
                        insts.push(self.insts[i as usize].clone());
                        anchors.push(self.inst_anchors[i as usize]);
                    }
                }
            } else {
                block.decision = false;
                self.terminators[b] = Terminator::Unreachable;
                self.parked_returns.remove(&BlockId(b as u32));
            }
            block.insts = PoolRange::new(start, insts.len() as u32 - start);
        }
        self.insts = insts;
        self.inst_anchors = anchors;
    }
}
