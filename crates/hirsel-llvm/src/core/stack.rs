//! FAIL-17: the stack check at the entry of an activation of user code.
use super::*;

impl FunctionEmitter<'_> {
    /// FAIL-17: refuse this activation when the stack pointer, read after
    /// the prologue has reserved the whole frame, is below the run's limit.
    pub(super) fn stack_check(&mut self, fail: Option<BlockId>) {
        let at = self.offset(&CONTEXT, memory_layout::CONTEXT_STACK_LIMIT as u64);
        let limit = self.load(&Type::I64, &at, 8);
        let top = self.intrinsic("llvm.stacksave.p0", Type::Ptr, &[]);
        let sp = self.cast(Cast::PtrToInt, &Type::Ptr, &top, &Type::I64);
        let room = self.cmp(Predicate::Uge, &Type::I64, &sp, &limit);
        let n = self.counter();
        let ready = Label::new("stack_ready", n);
        let slow = Label::new("stack_out", n);
        self.likely(&room, ready, slow);
        self.block(slow);
        let site = self.site_word();
        self.runtime_bool(
            "hirsel_core_stack_out",
            &[ptr(CONTEXT), word(site)],
            &CallAttrs {
                cold: true,
                ..CallAttrs::default()
            },
        );
        self.step_refund();
        self.propagate_to(fail);
        self.block(ready);
    }
}

/// Expanded activations share the entry prologue's fixed allocas. After the
/// outer check succeeds their stack pointer is the same. A cleanup reached
/// from the failing edge has no such proof. An isolate can restore a limit.
pub(super) fn share_frame_check(body: &mut Body) {
    let mut redundant = BTreeSet::new();
    let entry = body.blocks[0].insts.get(&body.insts).unwrap();
    if let Some(first) = entry
        .iter()
        .position(|i| matches!(i, Inst::StackCheck { .. }))
        && !body.calls.iter().any(|c| {
            matches!(
                c.callee,
                Callee::Runtime(RtOp::IsolateCatch | RtOp::IsolateLeave)
            )
        })
    {
        let flow = flow::Flow::new(body);
        for (b, block) in body.blocks.iter().enumerate() {
            for (n, inst) in block.insts.get(&body.insts).unwrap().iter().enumerate() {
                if matches!(inst, Inst::StackCheck { .. }) && flow.available((0, first), (b, n)) {
                    redundant.insert(block.insts.start as usize + n);
                }
            }
        }
    }
    // Expansion leaves old instruction ranges behind. Repack the live ranges
    // even when every check needs its own slow path.
    body.remove_stack_checks(|i| redundant.contains(&i), false);
}
