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
