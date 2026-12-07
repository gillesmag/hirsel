//! The instruction builder every function emitter writes through: the native
//! emitter and the compute (wasm32) emitter implement the four primitives,
//! and the rest follows from them.
use super::*;

pub(super) trait Build {
    fn emit(&mut self, op: Operation<'_>) -> Value;
    fn effect(&mut self, op: Operation<'_>);
    fn load_with(&mut self, t: &Type, p: &Value, m: &Memory) -> Value;
    fn store_with(&mut self, t: &Type, v: &Value, p: &Value, m: &Memory);
    /// An LLVM intrinsic or runtime function with plain parameters.
    fn intrinsic(&mut self, name: &str, result: Type, args: &[CArg]) -> Value;

    fn bin(&mut self, op: Binary, t: &Type, a: &Value, b: &Value) -> Value {
        self.emit(Operation::Binary(op, t, a, b))
    }
    fn cmp(&mut self, p: Predicate, t: &Type, a: &Value, b: &Value) -> Value {
        self.emit(Operation::Compare(p, t, a, b))
    }
    fn cast(&mut self, op: Cast, from: &Type, v: &Value, to: &Type) -> Value {
        self.emit(Operation::Cast(op, from, v, to))
    }
    fn zext(&mut self, from: &Type, v: &Value, to: &Type) -> Value {
        self.cast(Cast::ZExt, from, v, to)
    }
    fn select(&mut self, t: &Type, c: &Value, yes: &Value, no: &Value) -> Value {
        self.emit(Operation::Select(t, c, yes, no))
    }
    fn load(&mut self, t: &Type, p: &Value, align: u32) -> Value {
        self.load_with(t, p, &Memory::aligned(align))
    }
    fn store(&mut self, t: &Type, v: &Value, p: &Value, align: u32) {
        self.store_with(t, v, p, &Memory::aligned(align));
    }
    fn gep(&mut self, t: &Type, p: &Value, index: &Value, inbounds: bool) -> Value {
        self.emit(Operation::Gep {
            ty: t,
            base: p,
            index,
            inbounds,
        })
    }
    /// Address a byte within a place. At offset zero the base is the address.
    fn offset(&mut self, p: &Value, n: impl Into<i128>) -> Value {
        self.offset_with_bounds(p, n, false)
    }
    fn offset_with_bounds(&mut self, p: &Value, n: impl Into<i128>, in_place: bool) -> Value {
        let n = n.into();
        if n == 0 {
            return p.clone();
        }
        self.gep(&Type::I8, p, &int(n), in_place)
    }
    fn offset_by(&mut self, p: &Value, n: &Value) -> Value {
        self.gep(&Type::I8, p, n, false)
    }
    fn extract(&mut self, t: &Type, v: &Value, index: u32) -> Value {
        self.emit(Operation::Extract(t, v, index))
    }
    fn br(&mut self, to: Label) {
        self.effect(Operation::Branch(to));
    }
    fn cond(&mut self, c: &Value, yes: Label, no: Label) {
        self.effect(Operation::Conditional(c, yes, no, false));
    }
}

impl Build for FunctionEmitter<'_> {
    fn emit(&mut self, op: Operation<'_>) -> Value {
        let result = self.fresh();
        self.sink.instruction(Some(result), op, self.debug_location);
        result.into()
    }
    fn effect(&mut self, op: Operation<'_>) {
        self.sink.instruction(None, op, self.debug_location);
    }
    fn load_with(&mut self, t: &Type, p: &Value, m: &Memory) -> Value {
        let m = alias::program_memory(m, self.facts);
        self.emit(Operation::Load(t, p, &m))
    }
    fn store_with(&mut self, t: &Type, v: &Value, p: &Value, m: &Memory) {
        let m = alias::program_memory(m, self.facts);
        self.effect(Operation::Store(t, v, p, &m));
    }
    fn intrinsic(&mut self, name: &str, result: Type, args: &[CArg]) -> Value {
        self.call_declared(
            name,
            result,
            args,
            FnAttrs::default(),
            &CallAttrs::default(),
        )
    }
}

/// [`Arith`](hirsel_core_layout::storage::Arith) through a builder, for a
/// storage block's size ([`hirsel_core_layout::storage::StorageBytes`]).
pub(super) struct Steps<'b, B: ?Sized>(pub &'b mut B);

impl<B: Build + ?Sized> Steps<'_, B> {
    fn saturating(&mut self, op: &str, a: &Value, b: &Value) -> Value {
        let rt = Type::structure([Type::I64, Type::I1]);
        let x = self.0.intrinsic(
            &format!("llvm.u{op}.with.overflow.i64"),
            rt.clone(),
            &[word(a.clone()), word(b.clone())],
        );
        let v = self.0.extract(&rt, &x, 0);
        let over = self.0.extract(&rt, &x, 1);
        self.0.select(&Type::I64, &over, &int(-1), &v)
    }
}

impl<B: Build + ?Sized> hirsel_core_layout::storage::Arith for Steps<'_, B> {
    type V = Value;
    fn konst(&mut self, k: u64) -> Value {
        int(k as i64)
    }
    fn mul_sat(&mut self, a: &Value, b: &Value) -> Value {
        self.saturating("mul", a, b)
    }
    fn add_sat(&mut self, a: &Value, b: &Value) -> Value {
        self.saturating("add", a, b)
    }
    fn sub(&mut self, a: &Value, b: &Value) -> Value {
        self.0.bin(Binary::Sub, &Type::I64, a, b)
    }
    fn and(&mut self, a: &Value, b: &Value) -> Value {
        self.0.bin(Binary::And, &Type::I64, a, b)
    }
    fn shl(&mut self, a: &Value, b: &Value) -> Value {
        self.0.bin(Binary::Shl, &Type::I64, a, b)
    }
    fn leading_zeros(&mut self, a: &Value) -> Value {
        self.0.intrinsic(
            "llvm.ctlz.i64",
            Type::I64,
            &[word(a.clone()), arg(Type::I1, FALSE)],
        )
    }
    fn pick_gt(&mut self, a: &Value, b: &Value, yes: &Value, no: &Value) -> Value {
        let gt = self.0.cmp(Predicate::Ugt, &Type::I64, a, b);
        self.0.select(&Type::I64, &gt, yes, no)
    }
}
