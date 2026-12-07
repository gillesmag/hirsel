//! Storage block sizes: an `alloc .. capacity` or a `grow` sized by the
//! carrier form's [`StorageBytes`] rule in the native layout.
use super::function::Function;
use super::*;
use cranelift_codegen::ir::{Value, condcodes::IntCC};
use cranelift_frontend::FunctionBuilder;
use hirsel_core_layout::storage::{Arith, StorageBytes};

/// [`Arith`] as Cranelift instructions.
struct Steps<'s, 'b>(&'s mut FunctionBuilder<'b>);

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
    /// The bytes of `form`'s storage for `capacity`.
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

    /// The bytes an alloc of `kind` takes for `size`.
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
}
