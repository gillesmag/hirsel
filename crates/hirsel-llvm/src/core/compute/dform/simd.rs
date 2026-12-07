//! W11: SEM-11 packets in D form, as `simd128` vectors. The operations are the
//! native ones ([`Packets`], [`FloatPackets`]); this file holds the Wasm32 arms:
//! the checked packet load, `i8x16.swizzle`, per-lane FMA through the runtime
//! ([`Scalars::fma`]), the checked prefix store of `PutLanes`, and the 256-bit
//! call shape: two `v128` halves in, the high result half through an out slot (W3.2).

use super::*;
use crate::core::simd::vector_type;

/// The slot a call's 256-bit first result writes its high half to (W3.2).
pub(super) const HIGH_HALF: Local = Local::Named("high_half");

/// The low half a 256-bit packet result returns by value (W3.2).
pub(super) fn wide(t: Ty) -> Option<Type> {
    match t {
        Ty::Vector(v) if v.size() > 16 => Some(Type::Vector(
            v.lanes() as u32 / 2,
            Box::new(ty(Ty::Scalar(v.lane()))),
        )),
        _ => None,
    }
}

/// The out slots of a call with `results` (classify::out_slots): one per result
/// past the first, then one for the high half of a 256-bit first result.
pub(super) fn out_slots(results: &[Ty]) -> usize {
    results.len().saturating_sub(1) + usize::from(results.first().and_then(|&t| wide(t)).is_some())
}

/// W11.3: `llvm.fma` is never emitted; the default per-lane FMA calls
/// `hirsel_rt_fma_f32` / `hirsel_rt_fma_f64` through [`Scalars::fma`].
impl FloatPackets for Dfn<'_, '_> {}

impl Packets for Dfn<'_, '_> {
    /// W9: the packet's bytes are checked as one access.
    fn packet_load(&mut self, first: ValueId, packet: &Type, bytes: u64) -> Value {
        let p = self.pointer(first);
        self.load_at(packet, &p, bytes)
    }

    /// W11.2: one `i8x16.swizzle` per 16-byte table half and output half.
    fn swizzle(
        &mut self,
        table: Vector,
        output: Vector,
        bytes: &Value,
        indices: &Value,
        _: ValueId,
    ) -> Value {
        const LOW: [i32; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        const HIGH: [i32; 16] = [
            16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
        ];
        let table_ty = ty(Ty::Vector(table));
        let (low, high) = if table.lanes() == 16 {
            (bytes.clone(), None)
        } else {
            (
                self.emit(Operation::Shuffle(&table_ty, bytes, &Value::Poison, &LOW)),
                Some(self.emit(Operation::Shuffle(&table_ty, bytes, &Value::Poison, &HIGH))),
            )
        };
        if output.lanes() == 16 {
            return self.wasm_swizzle(&low, high.as_ref(), indices);
        }
        let wide = vector_type(32, 8);
        let il = self.emit(Operation::Shuffle(&wide, indices, &Value::Poison, &LOW));
        let ih = self.emit(Operation::Shuffle(&wide, indices, &Value::Poison, &HIGH));
        let lo = self.wasm_swizzle(&low, high.as_ref(), &il);
        let hi = self.wasm_swizzle(&low, high.as_ref(), &ih);
        let concatenate = std::array::from_fn::<_, 32, _>(|i| i as i32);
        self.emit(Operation::Shuffle(
            &vector_type(16, 8),
            &lo,
            &hi,
            &concatenate,
        ))
    }

    /// The bitmask of 32 byte lanes, one 16-lane half at a time. LLVM 23.1's
    /// Wasm32 lowering of the whole `<32 x i1>` bitcast puts the low half's
    /// `i8x16.bitmask` in the high 16 bits; each half's own bitcast is right.
    fn bitmask(&mut self, packet: &Type, a: &Value, count: u64) -> Value {
        if count != 32 {
            let top = self.cmp(Predicate::Slt, packet, a, &Value::Zero);
            let compact = Type::Int(count as u32);
            let mask = self.cast(Cast::Bitcast, &vector_type(count, 1), &top, &compact);
            return self.zext(&compact, &mask, &Type::I64);
        }
        let half = vector_type(16, 8);
        let mut word = |this: &mut Self, lanes: [i32; 16]| {
            let part = this.emit(Operation::Shuffle(packet, a, &Value::Poison, &lanes));
            let top = this.cmp(Predicate::Slt, &half, &part, &Value::Zero);
            let mask = this.cast(Cast::Bitcast, &vector_type(16, 1), &top, &Type::Int(16));
            this.zext(&Type::Int(16), &mask, &Type::I64)
        };
        let low = word(self, std::array::from_fn(|i| i as i32));
        let high = word(self, std::array::from_fn(|i| i as i32 + 16));
        let high = self.bin(Binary::Shl, &Type::I64, &high, &int(16));
        self.bin(Binary::Or, &Type::I64, &low, &high)
    }
}

impl Dfn<'_, '_> {
    /// The instructions of W11.
    pub(super) fn packet(&mut self, inst: &Inst) -> Lower<()> {
        match *inst {
            Inst::Simd {
                result,
                op,
                first,
                second,
                fail,
            } => self.simd(result, op, first, second, fail)?,
            Inst::SimdTernary {
                result,
                op,
                left,
                right,
                third,
            } => self.simd_ternary(result, op, left, right, third),
            Inst::SimdShuffle {
                result,
                left,
                right,
                lanes,
            } => self.simd_shuffle(result, left, right, lanes),
            Inst::SimdExtract {
                result,
                operand,
                index,
            } => self.simd_extract(result, operand, index),
            Inst::PutLanes { to, vector, count } => self.put_lanes(to, vector, count),
            _ => unreachable!("{inst:?} is no packet instruction"),
        }
        Ok(())
    }

    /// Indices 0 to 15 select from `low`. With a `high` half, 16 to 31 select
    /// from it: they less 16 index it, while an index below 16 wraps past 239
    /// there and selects zero, so the two halves never both select.
    fn wasm_swizzle(&mut self, low: &Value, high: Option<&Value>, indices: &Value) -> Value {
        let half = vector_type(16, 8);
        let swizzle = |this: &mut Self, table: &Value, indices: &Value| {
            this.intrinsic(
                "llvm.wasm.swizzle",
                half.clone(),
                &[
                    arg(half.clone(), table.clone()),
                    arg(half.clone(), indices.clone()),
                ],
            )
        };
        let from_low = swizzle(self, low, indices);
        let Some(high) = high else {
            return from_low;
        };
        let sixteen = self.splat(&half, &Type::I8, 16, &int(16));
        let shifted = self.bin(Binary::Sub, &half, indices, &sixteen);
        let from_high = swizzle(self, high, &shifted);
        self.bin(Binary::Or, &half, &from_low, &from_high)
    }

    /// The first `count` bytes of `vector` to `to`: the span is checked (W9),
    /// then copied from an entry `alloca` of the packet.
    fn put_lanes(&mut self, to: AddressId, vector: ValueId, count: ValueId) {
        if self.constant(count) == Some(0) {
            return;
        }
        let packet = ty(self.vty(vector));
        let x = self.numeric(vector);
        let n = self.word(count);
        let (copy, done) = (self.label("put_lanes"), self.label("put_lanes_done"));
        let none = self.cmp(Predicate::Eq, &Type::I64, &n, &int(0));
        self.cond(&none, done, copy);
        self.block(copy);
        let p = self.addr(to);
        let at = self.checked_span(&p, &n);
        let scratch = Local::Temp(self.code.counter());
        self.code.sink.alloca(scratch, &packet, 16);
        let scratch: Value = scratch.into();
        self.store(&packet, &x, &scratch, 16);
        let n = self.cast(Cast::Trunc, &Type::I64, &n, &Type::I32);
        self.intrinsic(
            "llvm.memcpy.p0.p0.i32",
            Type::Void,
            &[
                ptr(at),
                ptr(scratch),
                arg(Type::I32, n),
                arg(Type::I1, FALSE),
            ],
        );
        self.br(done);
        self.block(done);
    }
}
