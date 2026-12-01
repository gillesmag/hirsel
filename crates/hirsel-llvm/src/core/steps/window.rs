use super::*;

impl FunctionEmitter<'_> {
    pub(in crate::core) fn step_counter(&mut self) -> Value {
        self.step_counter
            .clone()
            .unwrap_or_else(|| self.offset(&CONTEXT, memory_layout::CONTEXT_STEPS as u64))
    }
    pub(in crate::core) fn flush_steps(&mut self) {
        if let Some(counter) = self.step_counter.clone() {
            let value = self.load_steps(&counter);
            let context = self.offset(&CONTEXT, memory_layout::CONTEXT_STEPS as u64);
            self.store_steps(&value, &context);
        }
    }
    pub(in crate::core) fn reload_steps(&mut self) {
        if let Some(counter) = self.step_counter.clone() {
            let context = self.offset(&CONTEXT, memory_layout::CONTEXT_STEPS as u64);
            let value = self.load_steps(&context);
            self.store_steps(&value, &counter);
        }
    }
    /// `StepPaid`: spend `count` with no check. A `StepRoom` answer covers it.
    pub(in crate::core) fn step_paid(&mut self, count: &Value) {
        let counter = self.step_counter();
        let before = self.load_steps(&counter);
        let after = self.bin(Binary::Sub, &Type::I64, &before, count);
        self.store_steps(&after, &counter);
    }
    /// Whether more than `count` steps fit in the window. The test is
    /// `window > count` with the window on the left, the one comparison the
    /// step-tree prepay pass accepts. The window never exceeds 2^62, so a
    /// count read at run time as negative is refused by a sign test.
    pub(in crate::core) fn step_room(&mut self, count: &Value) -> Value {
        let counter = self.step_counter();
        let window = self.load_steps(&counter);
        let fits = self.cmp(Predicate::Sgt, &Type::I64, &window, count);
        if matches!(count, Value::Int(known) if *known >= 0) {
            return fits;
        }
        let counted = self.cmp(Predicate::Sge, &Type::I64, count, &int(0));
        self.bin(Binary::And, &Type::I1, &counted, &fits)
    }
    /// The `StepPaid` row: no results.
    pub(in crate::core) fn step_paid_row(&mut self, count: &Value) -> Vec<Value> {
        self.step_paid(count);
        vec![]
    }
    /// The `StepRoom` row: its answer as a byte.
    pub(in crate::core) fn step_room_row(&mut self, count: &Value) -> Vec<Value> {
        let room = self.step_room(count);
        vec![self.zext(&Type::I1, &room, &Type::I8)]
    }
}
