//! The null guard (FAIL-15 `Null`): an `address` compares the pointers its walk
//! leaves with null, as `hirsel_core_ir::null_guard` says, before any offset.
use super::*;

impl FunctionEmitter<'_> {
    /// Stop the run with `Null` when `p`, a pointer an `address` is about to
    /// leave, is null.
    pub(super) fn null_check(&mut self, p: &Value) {
        let n = self.counter();
        let walk = Label::new("null_walk", n);
        let stop = Label::new("null_stop", n);
        let nonnull = self.cmp(Predicate::Ne, &Type::Ptr, p, &Value::Null);
        self.likely(&nonnull, walk, stop);
        self.block(stop);
        self.cold_void(hirsel_core_null_walk, &[]);
        self.effect(Operation::Unreachable);
        self.block(walk);
    }
}
