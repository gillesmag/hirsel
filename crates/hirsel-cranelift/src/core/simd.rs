use super::float_simd::{reinterpret, ssa_type};
use super::function::{Address, Function};
use super::*;
use cranelift_codegen::ir::{
    MemFlagsData as MemFlags, StackSlotData, StackSlotKind, Value, condcodes::IntCC,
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

    fn vector_slot(&mut self, shape: Vector) -> ir::StackSlot {
        self.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            shape.size() as u32,
            4,
        ))
    }

    fn spill_vector(&mut self, v: ValueId) -> ir::StackSlot {
        let Ty::Vector(shape) = self.body.values[v.index()] else {
            unreachable!()
        };
        let slot = self.vector_slot(shape);
        let low = self.vector_store_part(v, 0);
        self.b.ins().stack_store(types::I64, low, slot, 0);
        if shape.size() == 32 {
            let high = self.vector_store_part(v, 1);
            self.b.ins().stack_store(types::I64, high, slot, 16);
        }
        slot
    }

    fn fill_vector(&mut self, result: ValueId, slot: ir::StackSlot) {
        let low = self.b.ins().stack_load(types::I64, types::I8X16, slot, 0);
        self.set(result, low);
        if two_halves(self.body.values[result.index()]) {
            self.high[result.index()] = self.b.ins().stack_load(types::I64, types::I8X16, slot, 16);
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
            _ => unreachable!(),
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
        match op {
            Cast => {
                self.set(result, self.get(first));
                if shape.size() == 32 {
                    self.high[result.index()] = self.high[first.index()];
                }
                return Ok(());
            }
            Swizzle => {
                self.swizzle(result, shape, first, second.unwrap());
                return Ok(());
            }
            MaddI16 | PackSaturating => {
                self.narrowing(result, op, first, second.unwrap());
                return Ok(());
            }
            _ => {}
        }

        let lane = Ty::Scalar(shape.lane());
        let lane_ty = ty(lane);
        let width = shape.lane().size() as i32;
        let (signed, bits) = lane.int().unwrap();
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
        let a = (op != Splat).then(|| self.spill_vector(first));
        let b = second
            .filter(|_| count.is_none())
            .map(|v| self.spill_vector(v));
        let output = (!matches!(op, Any | Bitmask)).then(|| self.vector_slot(shape));
        let reduce_ty = ty(result_ty);
        let mut reduction = if output.is_none() {
            Some(self.b.ins().iconst(reduce_ty, 0))
        } else {
            None
        };
        for i in 0..shape.lanes() as i32 {
            let offset = i * width;
            let a = match a {
                Some(slot) => self.b.ins().stack_load(types::I64, lane_ty, slot, offset),
                None => self.get(first),
            };
            let b = b.map(|slot| self.b.ins().stack_load(types::I64, lane_ty, slot, offset));
            let value = match op {
                Splat => a,
                WrappingAdd => self.b.ins().iadd(a, b.unwrap()),
                WrappingSub => self.b.ins().isub(a, b.unwrap()),
                WrappingMul => self.b.ins().imul(a, b.unwrap()),
                MulhiI16 => {
                    let a = self.b.ins().sextend(types::I32, a);
                    let b = self.b.ins().sextend(types::I32, b.unwrap());
                    let product = self.b.ins().imul(a, b);
                    let high = self.b.ins().sshr_imm(product, 16);
                    self.b.ins().ireduce(types::I16, high)
                }
                SaturatingAdd | SaturatingSub => {
                    let arith = if op == SaturatingAdd {
                        ArithOp::Add
                    } else {
                        ArithOp::Sub
                    };
                    self.arith(arith, ArithMode::Saturating, lane, a, b.unwrap())
                        .0
                }
                Eq | Lt => {
                    let compare = if op == Eq {
                        CompareOp::Eq
                    } else {
                        CompareOp::Lt
                    };
                    let condition = self.compare(compare, lane, a, b.unwrap());
                    let all = self.b.ins().iconst(lane_ty, -1);
                    let zero = self.b.ins().iconst(lane_ty, 0);
                    self.b.ins().select(condition, all, zero)
                }
                BitAnd => self.b.ins().band(a, b.unwrap()),
                BitOr => self.b.ins().bor(a, b.unwrap()),
                BitXor => self.b.ins().bxor(a, b.unwrap()),
                BitNot => self.b.ins().bnot(a),
                Shl => self.b.ins().ishl(a, count.unwrap()),
                Shr if signed => self.b.ins().sshr(a, count.unwrap()),
                Shr => self.b.ins().ushr(a, count.unwrap()),
                Any => self.b.ins().icmp_imm_s(IntCC::NotEqual, a, 0),
                Bitmask => {
                    let top = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, a, 0);
                    let bit = self.b.ins().iconst(types::I64, 1_i64 << i);
                    let zero = self.b.ins().iconst(types::I64, 0);
                    self.b.ins().select(top, bit, zero)
                }
                _ => unreachable!(),
            };
            if let Some(output) = output {
                self.b.ins().stack_store(types::I64, value, output, offset);
            } else {
                reduction = Some(self.b.ins().bor(reduction.unwrap(), value));
            }
        }
        if let Some(output) = output {
            self.fill_vector(result, output);
        } else {
            self.set(result, reduction.unwrap());
        }
        Ok(())
    }

    /// `simd.madd_i16` and `simd.pack_saturating`, whose result lanes differ
    /// from their operands' lanes: one result lane at a time from the spilled
    /// operands.
    fn narrowing(&mut self, result: ValueId, op: SimdOp, first: ValueId, second: ValueId) {
        let (Ty::Vector(from), Ty::Vector(to)) = (
            self.body.values[first.index()],
            self.body.values[result.index()],
        ) else {
            unreachable!()
        };
        let in_ty = ty(Ty::Scalar(from.lane()));
        let out_ty = ty(Ty::Scalar(to.lane()));
        let in_width = from.lane().size() as i32;
        let out_width = to.lane().size() as i32;
        let a = self.spill_vector(first);
        let b = self.spill_vector(second);
        let output = self.vector_slot(to);
        for i in 0..to.lanes() as i32 {
            let value = if op == SimdOp::MaddI16 {
                let mut sum = None;
                for k in [2 * i, 2 * i + 1] {
                    let x = self.b.ins().stack_load(types::I64, in_ty, a, k * in_width);
                    let y = self.b.ins().stack_load(types::I64, in_ty, b, k * in_width);
                    let x = self.b.ins().sextend(types::I32, x);
                    let y = self.b.ins().sextend(types::I32, y);
                    let product = self.b.ins().imul(x, y);
                    sum = Some(match sum {
                        Some(sum) => self.b.ins().iadd(sum, product),
                        None => product,
                    });
                }
                sum.unwrap()
            } else {
                let half = from.lanes() as i32;
                let (slot, k) = if i < half { (a, i) } else { (b, i - half) };
                let wide = self
                    .b
                    .ins()
                    .stack_load(types::I64, in_ty, slot, k * in_width);
                let (min, max) = match to.lane() {
                    Scalar::I8 => (i64::from(i8::MIN), i64::from(i8::MAX)),
                    Scalar::U8 => (0, i64::from(u8::MAX)),
                    Scalar::I16 => (i64::from(i16::MIN), i64::from(i16::MAX)),
                    Scalar::U16 => (0, i64::from(u16::MAX)),
                    _ => unreachable!("a pack narrows to 8 or 16 bits"),
                };
                let min = self.b.ins().iconst(in_ty, min);
                let max = self.b.ins().iconst(in_ty, max);
                let low = self.b.ins().smax(wide, min);
                let clamped = self.b.ins().smin(low, max);
                self.b.ins().ireduce(out_ty, clamped)
            };
            self.b
                .ins()
                .stack_store(types::I64, value, output, i * out_width);
        }
        self.fill_vector(result, output);
    }

    fn swizzle(&mut self, result: ValueId, shape: Vector, table: ValueId, indices: ValueId) {
        let Ty::Vector(table_shape) = self.body.values[table.index()] else {
            unreachable!()
        };
        let table = self.spill_vector(table);
        let indices = self.spill_vector(indices);
        let output = self.vector_slot(shape);
        let base = self.b.ins().stack_addr(types::I64, table, 0);
        let zero = self.b.ins().iconst(types::I8, 0);
        for i in 0..shape.lanes() as i32 {
            let index = self.b.ins().stack_load(types::I64, types::I8, indices, i);
            let valid =
                self.b
                    .ins()
                    .icmp_imm_u(IntCC::UnsignedLessThan, index, table_shape.lanes() as i64);
            let safe = self.b.ins().select(valid, index, zero);
            let offset = self.b.ins().uextend(types::I64, safe);
            let addr = self.b.ins().iadd(base, offset);
            let lane = self.b.ins().load(types::I8, MemFlags::new(), addr, 0);
            let lane = self.b.ins().select(valid, lane, zero);
            self.b.ins().stack_store(types::I64, lane, output, i);
        }
        self.fill_vector(result, output);
    }

    pub(super) fn put_lanes(
        &mut self,
        to: AddressId,
        vector: ValueId,
        count: ValueId,
    ) -> Result<()> {
        let count = self.get(count);
        let nonzero = self.b.ins().icmp_imm_s(IntCC::NotEqual, count, 0);
        let write = self.b.create_block();
        let done = self.b.create_block();
        self.b.ins().brif(nonzero, write, &[], done, &[]);
        self.b.switch_to_block(write);
        let to = self.addr(to);
        let from = self.spill_vector(vector);
        let from = self.b.ins().stack_addr(types::I64, from, 0);
        self.c_call(
            native_import::memcpy,
            &[Ty::Ptr, Ty::Ptr, Ty::Scalar(Scalar::U64)],
            &[Ty::Ptr],
            &[to, from, count],
        )?;
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        Ok(())
    }
}
