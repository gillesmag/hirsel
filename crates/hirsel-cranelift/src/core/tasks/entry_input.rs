//! The entry buffer and type description a task or provider row passes to the runtime.
use super::*;

impl Function<'_, '_, '_> {
    /// Returns the entry buffer with its code word and the offset of its wrapped input.
    pub(super) fn task_input(
        &mut self,
        x: TypeId,
        code: Value,
        value: Value,
    ) -> Result<(Value, u64)> {
        let (bytes, align) = place::storage(self.input, self.layouts, PlaceTy::Declared(x))?;
        let offset = task_entry::input_offset(self.input, self.layouts, x)?;
        let size = (bytes + offset)
            .try_into()
            .map_err(|_| unsupported("native task input exceeds the stack-slot limit"))?;
        let slot = self.b.create_sized_stack_slot(ir::StackSlotData::new(
            ir::StackSlotKind::ExplicitSlot,
            size,
            align.max(8).trailing_zeros() as u8,
        ));
        let packed = self.b.ins().stack_addr(types::I64, slot, 0);
        self.b.ins().store(MemFlagsData::trusted(), code, packed, 0);
        if bytes != 0 {
            let data = self.b.ins().iadd_imm_s(packed, offset as i64);
            let bytes = self.b.ins().iconst(types::I64, bytes as i64);
            self.c_call(
                native_import::memcpy,
                &[P, P, U],
                &[P],
                &[data, value, bytes],
            )?;
        }
        Ok((packed, offset))
    }
    pub(super) fn describe(
        &mut self,
        storage: Value,
        types: &[TypeId],
        task_input: bool,
    ) -> Result<Value> {
        for (i, &t) in types.iter().enumerate() {
            let words =
                task_entry::layout_words(self.input, self.layouts, t, task_input && i == 0)?;
            for (j, n) in words.into_iter().enumerate() {
                let value = self.b.ins().iconst(types::I64, n as i64);
                self.b.ins().store(
                    MemFlagsData::trusted(),
                    value,
                    storage,
                    (i * 32 + j * 8) as i32,
                );
            }
            // A task input has no cleanup here: the child body always cleans it.
            let clean = if task_input && i == 0 {
                self.b.ins().iconst(types::I64, 0)
            } else {
                let function = self.calls.reference(
                    self.object,
                    &mut self.b,
                    self.glues.values[t.index()].unwrap(),
                );
                self.b.ins().func_addr(types::I64, function)
            };
            self.b.ins().store(
                MemFlagsData::trusted(),
                clean,
                storage,
                (i * 32 + 24) as i32,
            );
        }
        Ok(storage)
    }
}
