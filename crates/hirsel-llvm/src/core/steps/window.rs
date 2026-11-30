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
    pub(in crate::core) fn refund_reserved_steps(&mut self, count: &Value) -> Vec<Value> {
        let counter = self.step_counter();
        let before = self.load_steps(&counter);
        let after = self.bin(Binary::Add, &Type::I64, &before, count);
        self.store_steps(&after, &counter);
        vec![]
    }
    pub(in crate::core) fn reserve_steps(&mut self, count: &Value, eligible: &Value) -> Value {
        let counter = self.step_counter();
        let before = self.load_steps(&counter);
        let positive = self.cmp(Predicate::Sgt, &Type::I64, &before, &int(0));
        let fits = self.cmp(Predicate::Ult, &Type::I64, count, &before);
        let fits = self.bin(Binary::And, &Type::I1, &positive, &fits);
        let eligible = self.cmp(Predicate::Ne, &Type::I8, eligible, &int(0));
        let granted = self.bin(Binary::And, &Type::I1, &eligible, &fits);
        let after = self.bin(Binary::Sub, &Type::I64, &before, count);
        let remaining = self.select(&Type::I64, &granted, &after, &before);
        self.store_steps(&remaining, &counter);
        self.zext(&Type::I1, &granted, &Type::I8)
    }
}
