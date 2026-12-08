use super::float_simd::{reinterpret, ssa_type};
use super::function::{Address, Function};
use super::*;
use cranelift_codegen::ir::{
    MemFlagsData as MemFlags, StackSlotData, StackSlotKind, Type, Value, condcodes::IntCC,
};
use hirsel_core_ids::native_import;

pub(super) fn two_halves(ty: Ty) -> bool {
    matches!(ty, Ty::Vector(v) if v.size() == 32)
}

impl Function<'_, '_, '_> {
    pub(super) fn simd_instruction(&mut self, inst: &Inst) -> Result<()> {
        match *inst {
            Inst::SimdTernary {
                result,
                op,
                left,
                right,
                third,
            } => {
                self.simd_ternary(result, op, left, right, third);
            }
            Inst::SimdShuffle {
                result,
                left,
                right,
                lanes,
            } => {
                self.simd_shuffle(result, left, right, lanes);
            }
            Inst::SimdExtract {
                result,
                operand,
                index,
            } => self.simd_extract(result, operand, index),
            Inst::Simd {
                result,
                op,
                first,
                second,
                fail,
            } => {
                self.simd(result, op, first, second, fail)?;
            }
            _ => unreachable!("SIMD instruction"),
        }
        Ok(())
    }

    pub(super) fn push_abi_parts(
        &mut self,
        value: ValueId,
        into: &mut Vec<Value>,
        returning: bool,
    ) {
        let t = self.body.values[value.index()];
        for part in 0..=usize::from(simd::two_halves(t)) {
            let mut value = self.vector_part(value, part);
            if returning && matches!(t, Ty::Vector(shape) if !shape.is_integer()) {
                value = self.canonical_packet(value);
            }
            into.push(reinterpret(&mut self.b, ty(t), value));
        }
    }
    pub(super) fn vector_part(&self, value: ValueId, part: usize) -> Value {
        if part == 0 {
            self.get(value)
        } else {
            self.high[value.index()]
        }
    }

    pub(super) fn set_vector_part(&mut self, result: ValueId, part: usize, value: Value) {
        if part == 0 {
            self.set(result, value);
        } else {
            self.high[result.index()] = value;
        }
    }

    pub(super) fn load_vector(&mut self, result: ValueId, at: Address) {
        let native = ssa_type(self.body.values[result.index()]);
        let low = self
            .b
            .ins()
            .load(native, MemFlags::new(), at.base, at.offset);
        self.set(result, low);
        if two_halves(self.body.values[result.index()]) {
            let upper = self.offset_address(at, 16);
            let high = self
                .b
                .ins()
                .load(native, MemFlags::new(), upper.base, upper.offset);
            self.high[result.index()] = high;
        }
    }

    pub(super) fn store_vector(&mut self, value: ValueId, at: Address) {
        let low = self.vector_store_part(value, 0);
        self.b.ins().store(MemFlags::new(), low, at.base, at.offset);
        if two_halves(self.body.values[value.index()]) {
            let upper = self.offset_address(at, 16);
            let high = self.vector_store_part(value, 1);
            self.b
                .ins()
                .store(MemFlags::new(), high, upper.base, upper.offset);
        }
    }

    fn vector_store_part(&mut self, value: ValueId, part: usize) -> Value {
        let bits = self.vector_part(value, part);
        if matches!(self.body.values[value.index()], Ty::Vector(shape) if !shape.is_integer()) {
            self.canonical_packet(bits)
        } else {
            bits
        }
    }

    pub(super) fn simd(
        &mut self,
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
        fail: Option<BlockId>,
    ) -> Result<()> {
        use SimdOp::*;
        let first_ty = self.body.values[first.index()];
        let result_ty = self.body.values[result.index()];
        let shape = match (result_ty, first_ty) {
            (Ty::Vector(shape), _) | (_, Ty::Vector(shape)) => shape,
            _ => unreachable!("CoreIR SIMD admission requires a packet input or result"),
        };
        if matches!(op, From | Lanes) {
            self.load_vector(result, self.get(first).into());
            return Ok(());
        }
        if [first_ty, result_ty]
            .iter()
            .any(|t| matches!(t, Ty::Vector(v) if !v.is_integer()))
        {
            self.float_simd(result, op, first, second);
            return Ok(());
        }
        let lane = Ty::Scalar(shape.lane());
        let (signed, bits) = lane.int().unwrap();
        let packet = match (op, bits) {
            (MaddI16, _) | (_, 16) => types::I16X8,
            (_, 8) => types::I8X16,
            (_, 32) => types::I32X4,
            (_, 64) => types::I64X2,
            _ => unreachable!("integer packet lane"),
        };
        let wide = shape.size() == 32;
        match op {
            Cast => {
                for part in 0..=usize::from(wide) {
                    self.set_vector_part(result, part, self.vector_part(first, part));
                }
                return Ok(());
            }
            Swizzle => {
                self.swizzle(result, shape, first, second.unwrap());
                return Ok(());
            }
            PackSaturating => {
                self.pack_saturating(result, shape, first, second.unwrap());
                return Ok(());
            }
            Any | Bitmask => {
                let low = self.get(first);
                let low = reinterpret(&mut self.b, packet, low);
                let high = wide.then(|| self.vector_part(first, 1));
                let high = high.map(|value| reinterpret(&mut self.b, packet, value));
                let value = if op == Any {
                    let low = self.b.ins().vany_true(low);
                    if let Some(high) = high {
                        let high = self.b.ins().vany_true(high);
                        self.b.ins().bor(low, high)
                    } else {
                        low
                    }
                } else {
                    let low = self.b.ins().vhigh_bits(types::I32, low);
                    let low = self.b.ins().uextend(types::I64, low);
                    if let Some(high) = high {
                        let high = self.b.ins().vhigh_bits(types::I32, high);
                        let high = self.b.ins().uextend(types::I64, high);
                        let high = self.b.ins().ishl_imm(high, i64::from(128 / bits));
                        self.b.ins().bor(low, high)
                    } else {
                        low
                    }
                };
                self.set(result, value);
                return Ok(());
            }
            _ => {}
        }

        let count = if matches!(op, Shl | Shr) {
            let count = self.get(second.unwrap());
            let invalid =
                self.b
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, count, i64::from(bits));
            self.guard(invalid, 0, fail)?;
            Some(count)
        } else {
            None
        };
        for part in 0..=usize::from(wide) {
            let value = if op == Splat {
                let lane = self.get(first);
                self.b.ins().splat(packet, lane)
            } else {
                let input = self.vector_part(first, part);
                let a = reinterpret(&mut self.b, packet, input);
                let b = second.filter(|_| count.is_none()).map(|value| {
                    let input = self.vector_part(value, part);
                    reinterpret(&mut self.b, packet, input)
                });
                match op {
                    WrappingAdd => self.b.ins().iadd(a, b.unwrap()),
                    WrappingSub => self.b.ins().isub(a, b.unwrap()),
                    WrappingMul => self.multiply_packet(packet, a, b.unwrap()),
                    SaturatingAdd | SaturatingSub => {
                        self.saturating_packet(a, b.unwrap(), bits, signed, op == SaturatingAdd)
                    }
                    Eq => self.b.ins().icmp(IntCC::Equal, a, b.unwrap()),
                    Lt => {
                        let condition = if signed {
                            IntCC::SignedLessThan
                        } else {
                            IntCC::UnsignedLessThan
                        };
                        self.b.ins().icmp(condition, a, b.unwrap())
                    }
                    BitAnd => self.b.ins().band(a, b.unwrap()),
                    BitOr => self.b.ins().bor(a, b.unwrap()),
                    BitXor => self.b.ins().bxor(a, b.unwrap()),
                    BitNot => self.b.ins().bnot(a),
                    Shl => self.b.ins().ishl(a, count.unwrap()),
                    Shr if signed => self.b.ins().sshr(a, count.unwrap()),
                    Shr => self.b.ins().ushr(a, count.unwrap()),
                    MaddI16 | MulhiI16 => self.signed_word_product(a, b.unwrap(), op),
                    _ => unreachable!(
                        "this dispatch arm was entered only for the integer packet operations listed here"
                    ),
                }
            };
            let value = reinterpret(&mut self.b, types::I8X16, value);
            self.set_vector_part(result, part, value);
        }
        Ok(())
    }

    fn multiply_packet(&mut self, packet: Type, a: Value, b: Value) -> Value {
        match packet {
            types::I8X16 => {
                let a_low = self.b.ins().uwiden_low(a);
                let b_low = self.b.ins().uwiden_low(b);
                let low = self.b.ins().imul(a_low, b_low);
                let a_high = self.b.ins().uwiden_high(a);
                let b_high = self.b.ins().uwiden_high(b);
                let high = self.b.ins().imul(a_high, b_high);
                let byte = self.b.ins().iconst(types::I16, 255);
                let bytes = self.b.ins().splat(types::I16X8, byte);
                let low = self.b.ins().band(low, bytes);
                let high = self.b.ins().band(high, bytes);
                self.b.ins().unarrow(low, high)
            }
            types::I64X2 => {
                // Both targets have scalar 64-bit products. AArch64 has no
                // two-lane 64-bit integer multiply.
                let a0 = self.b.ins().extractlane(a, 0);
                let a1 = self.b.ins().extractlane(a, 1);
                let b0 = self.b.ins().extractlane(b, 0);
                let b1 = self.b.ins().extractlane(b, 1);
                let low = self.b.ins().imul(a0, b0);
                let high = self.b.ins().imul(a1, b1);
                let value = self.b.ins().splat(packet, low);
                self.b.ins().insertlane(value, high, 1)
            }
            _ => self.b.ins().imul(a, b),
        }
    }

    fn saturating_packet(
        &mut self,
        a: Value,
        b: Value,
        bits: u32,
        signed: bool,
        add: bool,
    ) -> Value {
        if bits <= 16 {
            return match (signed, add) {
                (true, true) => self.b.ins().sadd_sat(a, b),
                (true, false) => self.b.ins().ssub_sat(a, b),
                (false, true) => self.b.ins().uadd_sat(a, b),
                (false, false) => self.b.ins().usub_sat(a, b),
            };
        }
        // x86 has no saturating 32- or 64-bit packed add/subtract. Detect the
        // carry, borrow, or signed overflow using a mask in the same lanes.
        let sum = if add {
            self.b.ins().iadd(a, b)
        } else {
            self.b.ins().isub(a, b)
        };
        if !signed {
            return if add {
                let carry = self.b.ins().icmp(IntCC::UnsignedLessThan, sum, a);
                self.b.ins().bor(sum, carry)
            } else {
                let borrow = self.b.ins().icmp(IntCC::UnsignedLessThan, a, b);
                let keep = self.b.ins().bnot(borrow);
                self.b.ins().band(sum, keep)
            };
        }
        let sign_bit = i64::from(bits - 1);
        let different = self.b.ins().bxor(a, b);
        let possible = if add {
            self.b.ins().bnot(different)
        } else {
            different
        };
        let changed = self.b.ins().bxor(a, sum);
        let overflow = self.b.ins().band(possible, changed);
        let overflow = self.b.ins().sshr_imm(overflow, sign_bit);
        let sign = self.b.ins().sshr_imm(a, sign_bit);
        let packet = self.b.func.dfg.value_type(a);
        let max = self
            .b
            .ins()
            .iconst(packet.lane_type(), ((1u64 << sign_bit) - 1) as i64);
        let max = self.b.ins().splat(packet, max);
        let limit = self.b.ins().bxor(max, sign);
        self.b.ins().bitselect(overflow, limit, sum)
    }

    fn signed_word_product(&mut self, a: Value, b: Value, op: SimdOp) -> Value {
        let a_low = self.b.ins().swiden_low(a);
        let b_low = self.b.ins().swiden_low(b);
        let low = self.b.ins().imul(a_low, b_low);
        let a_high = self.b.ins().swiden_high(a);
        let b_high = self.b.ins().swiden_high(b);
        let high = self.b.ins().imul(a_high, b_high);
        if op == SimdOp::MaddI16 {
            self.b.ins().iadd_pairwise(low, high)
        } else {
            let low = self.b.ins().sshr_imm(low, 16);
            let high = self.b.ins().sshr_imm(high, 16);
            self.b.ins().snarrow(low, high)
        }
    }

    fn pack_saturating(&mut self, result: ValueId, shape: Vector, first: ValueId, second: ValueId) {
        let Ty::Vector(from) = self.body.values[first.index()] else {
            unreachable!("saturating packing accepts vector inputs")
        };
        let input = match from.lane() {
            Scalar::I16 => types::I16X8,
            Scalar::I32 => types::I32X4,
            _ => unreachable!("the admitted packing signatures take I16 or I32 lanes"),
        };
        let wide = shape.size() == 32;
        for part in 0..=usize::from(wide) {
            let (low, high) = if wide {
                let value = [first, second][part];
                (self.vector_part(value, 0), self.vector_part(value, 1))
            } else {
                (self.get(first), self.get(second))
            };
            let low = reinterpret(&mut self.b, input, low);
            let high = reinterpret(&mut self.b, input, high);
            let packed = match shape.lane() {
                Scalar::I8 | Scalar::I16 => self.b.ins().snarrow(low, high),
                Scalar::U8 | Scalar::U16 => self.b.ins().unarrow(low, high),
                _ => unreachable!(
                    "the admitted packing signatures return signed or unsigned I8 or I16 lanes"
                ),
            };
            let packed = reinterpret(&mut self.b, types::I8X16, packed);
            self.set_vector_part(result, part, packed);
        }
    }

    fn swizzle(&mut self, result: ValueId, shape: Vector, table: ValueId, indices: ValueId) {
        let table_low = self.get(table);
        let table_high =
            two_halves(self.body.values[table.index()]).then(|| self.vector_part(table, 1));
        for part in 0..=usize::from(shape.size() == 32) {
            let index = self.vector_part(indices, part);
            let low = self.b.ins().swizzle(table_low, index);
            let value = if let Some(table_high) = table_high {
                let offset = self.b.ins().iconst(types::I8, 16);
                let offset = self.b.ins().splat(types::I8X16, offset);
                let index = self.b.ins().isub(index, offset);
                let high = self.b.ins().swizzle(table_high, index);
                self.b.ins().bor(low, high)
            } else {
                low
            };
            self.set_vector_part(result, part, value);
        }
    }

    pub(super) fn put_lanes(
        &mut self,
        to: AddressId,
        vector: ValueId,
        count: ValueId,
    ) -> Result<()> {
        let Ty::Vector(shape) = self.body.values[vector.index()] else {
            unreachable!("CoreIR lane storage checks that its source is a vector")
        };
        if let Some(n) = self.constants[count.index()] {
            if n == 0 {
                return Ok(());
            }
            let to = self.addr(to);
            if n == shape.size() {
                self.store_vector(vector, to.into());
                return Ok(());
            }
            return self.put_lanes_prefix(to, vector, self.get(count));
        }

        let count = self.get(count);
        let nonzero = self.b.ins().icmp_imm_s(IntCC::NotEqual, count, 0);
        let write = self.b.create_block();
        let full = self.b.create_block();
        let prefix = self.b.create_block();
        let done = self.b.create_block();
        self.b.ins().brif(nonzero, write, &[], done, &[]);
        self.b.switch_to_block(write);
        let to = self.addr(to);
        let entire =
            self.b
                .ins()
                .icmp_imm_u(IntCC::Equal, count, i64::try_from(shape.size()).unwrap());
        self.b.ins().brif(entire, full, &[], prefix, &[]);
        self.b.switch_to_block(full);
        self.store_vector(vector, to.into());
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(prefix);
        self.put_lanes_prefix(to, vector, count)?;
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        Ok(())
    }

    fn put_lanes_prefix(&mut self, to: Value, vector: ValueId, count: Value) -> Result<()> {
        let slot = *self.put_lanes_scratch.get_or_insert_with(|| {
            self.b
                .create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 32, 4))
        });
        let from = self.b.ins().stack_addr(types::I64, slot, 0);
        self.store_vector(vector, from.into());
        self.c_call(
            native_import::memcpy,
            &[RAW_PTR, RAW_PTR, Ty::Scalar(Scalar::U64)],
            &[RAW_PTR],
            &[to, from, count],
        )?;
        Ok(())
    }
}
