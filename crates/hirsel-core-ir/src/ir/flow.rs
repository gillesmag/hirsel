use super::*;

impl Inst {
    /// Whether the instruction can fail; it may name a failure block exactly then.
    pub fn can_fail(&self, b: &Body) -> bool {
        let ty = |v: ValueId| b.values.get(v.index()).copied();
        match *self {
            Inst::Unary { op, operand, .. } => {
                op == UnaryOp::Neg && ty(operand).is_some_and(|t| t.int().is_some())
            }
            Inst::Binary { op, left, .. } => ty(left).is_some_and(|t| op.can_fail(t)),
            Inst::Simd { op, .. } => op.can_fail(),
            Inst::Address { address, .. } => b.addresses.get(address.index()).is_some_and(|a| {
                a.steps
                    .get(&b.pools.steps)
                    .unwrap_or_default()
                    .iter()
                    .any(|s| matches!(s, Step::Element(_)))
            }),
            Inst::Call { call } => b.calls.get(call.index()).is_none_or(|c| match c.callee {
                Callee::Runtime(op) => op.fails(),
                Callee::Direct(_)
                | Callee::Indirect(_)
                | Callee::PackExport(_)
                | Callee::Closure(_) => true,
            }),
            Inst::Step { .. } | Inst::StackCheck { .. } | Inst::Drop { .. } => true,
            _ => false,
        }
    }

    /// The failure block the instruction names, if any.
    pub fn fail(&self, b: &Body) -> Option<BlockId> {
        match *self {
            Inst::Step { fail }
            | Inst::StackCheck { fail }
            | Inst::Unary { fail, .. }
            | Inst::Binary { fail, .. }
            | Inst::Simd { fail, .. }
            | Inst::Address { fail, .. }
            | Inst::Drop { fail, .. } => fail,
            Inst::Call { call } => b.calls.get(call.index()).and_then(|c| c.fail),
            _ => None,
        }
    }
}

/// The blocks control leaves `bi` for: its instructions' failure blocks and its
/// terminator's targets.
pub(crate) fn successors(b: &Body, bi: usize) -> Vec<BlockId> {
    let mut successors = Vec::new();
    for_each_successor(b, bi, |next| successors.push(next));
    successors
}

pub(crate) fn for_each_successor(b: &Body, bi: usize, mut visit: impl FnMut(BlockId)) {
    b.blocks[bi]
        .insts
        .get(&b.insts)
        .unwrap_or_default()
        .iter()
        .filter_map(|i| i.fail(b))
        .for_each(&mut visit);
    terminator_successors(b, bi, visit);
}

pub(crate) fn terminator_successors(b: &Body, bi: usize, mut visit: impl FnMut(BlockId)) {
    let edge = |e: &EdgeId| b.edges[e.index()].target;
    match &b.terminators[bi] {
        Terminator::Jump(e) => visit(edge(e)),
        Terminator::Branch { yes, no, .. } => {
            visit(edge(yes));
            visit(edge(no));
        }
        Terminator::Switch {
            arms, otherwise, ..
        } => {
            arms.get(&b.pools.arms)
                .unwrap_or_default()
                .iter()
                .map(|a| edge(&a.edge))
                .for_each(&mut visit);
            visit(edge(otherwise));
        }
        Terminator::Raise { cleanup, .. } => cleanup.iter().copied().for_each(visit),
        Terminator::Return(_) | Terminator::Propagate | Terminator::Unreachable => {}
    }
}

impl Body {
    /// The storage addresses with a lexical frame obligation in this body.
    pub fn frame_obligations(&self) -> std::collections::BTreeSet<AddressId> {
        self.insts
            .iter()
            .filter_map(|inst| match *inst {
                Inst::FrameAdmit { storage, .. }
                | Inst::FrameActive { storage, .. }
                | Inst::FrameRefund { storage } => Some(storage),
                _ => None,
            })
            .collect()
    }
}

impl Body {
    /// Resolve each generated branch that tests a held size against zero, then
    /// end the blocks nothing reaches any more with `unreachable`. An instance
    /// calls this once its rows are closed: the element loop a template guards
    /// with that test has no store left to pay for it when the element is
    /// zero-sized, and no target gives a zero-sized row any bytes. The unreached
    /// blocks keep their instructions, so each value stays defined once. A source
    /// decision keeps its branch, and every terminator stays when an unreached
    /// block holds a decision, which coverage still enumerates.
    pub fn fold_zero_size_branches(&mut self, zero_sized: impl Fn(TypeId) -> bool) {
        let mut constants = std::collections::HashMap::new();
        let mut tests = std::collections::HashMap::new();
        for inst in &self.insts {
            match *inst {
                Inst::Const { result, bits: 0 } => {
                    constants.insert(result, None);
                }
                Inst::LayoutConst {
                    result,
                    query: LayoutQuery::HeldSize(ty),
                } => {
                    constants.insert(result, Some(ty));
                }
                Inst::Compare {
                    result,
                    op: op @ (CompareOp::Eq | CompareOp::Ne),
                    left,
                    right,
                } => {
                    tests.insert(result, (op == CompareOp::Eq, left, right));
                }
                _ => {}
            }
        }
        let mut folded = false;
        for (b, terminator) in self.terminators.iter_mut().enumerate() {
            let Terminator::Branch { condition, yes, no } = *terminator else {
                continue;
            };
            let Some(&(equal, left, right)) = tests.get(&condition) else {
                continue;
            };
            let ty = match (constants.get(&left), constants.get(&right)) {
                (Some(&Some(ty)), Some(None)) | (Some(None), Some(&Some(ty))) => ty,
                _ => continue,
            };
            if self.blocks[b].decision {
                continue;
            }
            *terminator = Terminator::Jump(if zero_sized(ty) == equal { yes } else { no });
            folded = true;
        }
        if !folded {
            return;
        }
        let mut live = vec![false; self.blocks.len()];
        live[0] = true;
        let mut pending = vec![0];
        while let Some(b) = pending.pop() {
            for_each_successor(self, b, |next| {
                if !std::mem::replace(&mut live[next.index()], true) {
                    pending.push(next.index());
                }
            });
        }
        if (0..live.len()).any(|b| !live[b] && self.blocks[b].decision) {
            return;
        }
        for b in (0..live.len()).filter(|&b| !live[b]) {
            self.terminators[b] = Terminator::Unreachable;
            self.parked_returns.remove(&BlockId(b as u32));
        }
    }
}
