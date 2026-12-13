//! Storage block sizes and zeroing: an `alloc .. capacity` or a `grow` sized
//! by the carrier form's [`StorageBytes`] rule in the native layout, blocks
//! zeroed past what moved into them, and slots zeroed by [`zeroed_slot`].
use super::function::Function;
use super::*;
use cranelift_codegen::ir::{MemFlagsData as MemFlags, Value, condcodes::IntCC};
use cranelift_frontend::FunctionBuilder;
use hirsel_core_ids::native_import;
use hirsel_core_layout::storage::{Arith, StorageBytes, zeroed_slot};

pub(super) struct Steps<'s, 'b>(pub(super) &'s mut FunctionBuilder<'b>);

impl Arith for Steps<'_, '_> {
    type V = Value;
    fn konst(&mut self, k: u64) -> Value {
        self.0.ins().iconst(types::I64, k as i64)
    }
    fn mul_sat(&mut self, a: &Value, b: &Value) -> Value {
        let (product, over) = self.0.ins().umul_overflow(*a, *b);
        let max = self.konst(u64::MAX);
        self.0.ins().select(over, max, product)
    }
    fn add_sat(&mut self, a: &Value, b: &Value) -> Value {
        let (sum, over) = self.0.ins().uadd_overflow(*a, *b);
        let max = self.konst(u64::MAX);
        self.0.ins().select(over, max, sum)
    }
    fn sub(&mut self, a: &Value, b: &Value) -> Value {
        self.0.ins().isub(*a, *b)
    }
    fn and(&mut self, a: &Value, b: &Value) -> Value {
        self.0.ins().band(*a, *b)
    }
    fn shl(&mut self, a: &Value, b: &Value) -> Value {
        self.0.ins().ishl(*a, *b)
    }
    fn leading_zeros(&mut self, a: &Value) -> Value {
        self.0.ins().clz(*a)
    }
    fn pick_gt(&mut self, a: &Value, b: &Value, yes: &Value, no: &Value) -> Value {
        let gt = self.0.ins().icmp(IntCC::UnsignedGreaterThan, *a, *b);
        self.0.ins().select(gt, *yes, *no)
    }
}

impl Function<'_, '_, '_> {
    pub(super) fn bulk_fill(&mut self, fill: c::fills::Fill) -> Result<Value> {
        let index = self.get(fill.index);
        let bound = self.get(fill.bound);
        use c::fills::FillAccess;
        let base = match fill.access {
            FillAccess::Byte { base, .. } => self.get(base),
            FillAccess::Carrier { address } => {
                let carrier = self.address(address, None)?;
                self.b
                    .ins()
                    .load(types::I64, MemFlags::new(), carrier.base, carrier.offset)
            }
        };
        let offset = self.b.ins().imul_imm(index, fill.stride as i64);
        let to = self.b.ins().iadd(base, offset);
        let remaining = self.b.ins().isub(bound, index);
        let bytes = self.b.ins().imul_imm(remaining, fill.stride as i64);
        let byte = if let Some(value) = fill.byte {
            let byte = self.get(value);
            self.resize(byte, types::I32, false)
        } else {
            self.b.ins().iconst(types::I32, 0)
        };
        self.c_call(
            native_import::memset,
            &[RAW_PTR, Ty::Scalar(Scalar::U32), Ty::Scalar(Scalar::U64)],
            &[RAW_PTR],
            &[to, byte, bytes],
        )?;
        // This block is entered only for index < bound. Preserve its
        // evaluated address snapshot and scalar definitions as the last
        // iteration; its existing backedge then carries bound to the test.
        let last = self.b.ins().iadd_imm_s(bound, -1);
        self.set(fill.index, last);
        Ok(index)
    }

    pub fn storage_bytes(&mut self, form: &hirsel_core_layout::FieldTy, capacity: Value) -> Value {
        StorageBytes::of(
            hirsel_core_layout::PhysicalLayout::Native64,
            &self.input.types,
            self.layouts,
            form,
        )
        .expect("wf: a capacity sizes only a carrier's storage")
        .lower(&mut Steps(&mut self.b), &capacity)
    }

    pub fn alloc_bytes(&mut self, kind: &AllocKind, size: AllocSize) -> Value {
        match (size, kind) {
            (AllocSize::Bytes(v), _) => self.get(v),
            (AllocSize::Capacity(v), AllocKind::Own { edge }) => {
                let capacity = self.get(v);
                self.storage_bytes(edge, capacity)
            }
            (AllocSize::Capacity(_), _) => unreachable!("wf: a capacity sizes an owned carrier"),
        }
    }

    /// Zero bytes `from..bytes` of the block at `at`, unless it is null: an
    /// `alloc` or `grow` block reads as zero wherever nothing was moved into
    /// it, so an unwritten holder word is null and an unwritten carrier empty.
    pub fn zero_block(
        &mut self,
        at: Value,
        from: Option<Value>,
        bytes: Value,
        sparse: bool,
    ) -> Result<()> {
        let fill = self.b.create_block();
        let done = self.b.create_block();
        self.b.ins().brif(at, fill, &[], done, &[]);
        self.b.switch_to_block(fill);
        let (to, bytes) = match from {
            Some(from) => (self.b.ins().iadd(at, from), self.b.ins().isub(bytes, from)),
            None => (at, bytes),
        };
        if sparse {
            let pages = self.b.create_block();
            let short = self.b.create_block();
            let large = self.b.ins().icmp_imm(
                IntCC::UnsignedGreaterThanOrEqual,
                bytes,
                memory_layout::SPARSE_ZERO_MIN_BYTES as i64,
            );
            self.b.ins().brif(large, pages, &[], short, &[]);
            self.b.switch_to_block(pages);
            self.c_call(
                native_import::hirsel_core_zero_bytes,
                &[
                    Ty::Ptr(hirsel_core_layout::PtRef(0)),
                    Ty::Ptr(hirsel_core_layout::PtRef(0)),
                    Ty::Scalar(Scalar::U64),
                ],
                &[],
                &[at, to, bytes],
            )?;
            self.b.ins().jump(done, &[]);
            self.b.switch_to_block(short);
        }
        self.zero(to, bytes)?;
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        Ok(())
    }

    pub fn zero_slot(&mut self, slot: SlotId) -> Result<()> {
        let PlaceTy::Declared(t) = self.body.slots[slot.index()] else {
            return Ok(());
        };
        let row = hirsel_core_layout::FieldTy::Inline(hirsel_core_layout::TypeRef(t.0));
        if !zeroed_slot(&self.input.types, &row) {
            return Ok(());
        }
        let (size, _) = super::place::storage(self.input, self.layouts, PlaceTy::Declared(t))?;
        let at = match self.slots[slot.index()] {
            super::place::SlotHome::Stack(s) => self.b.ins().stack_addr(types::I64, s, 0),
            super::place::SlotHome::Result(v) => v,
        };
        let bytes = self.b.ins().iconst(types::I64, size as i64);
        self.zero(at, bytes)
    }

    fn zero(&mut self, at: Value, bytes: Value) -> Result<()> {
        let byte = self.b.ins().iconst(types::I32, 0);
        self.c_call(
            native_import::memset,
            &[RAW_PTR, Ty::Scalar(Scalar::U32), Ty::Scalar(Scalar::U64)],
            &[RAW_PTR],
            &[at, byte, bytes],
        )?;
        Ok(())
    }
}
