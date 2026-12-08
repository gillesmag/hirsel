use super::function::Function;
use super::*;
use cranelift_codegen::ir::{
    Endianness, MemFlagsData as MemFlags, Type, Value, condcodes::FloatCC,
};

pub(super) fn ssa_type(ty: Ty) -> Type {
    match ty {
        Ty::Vector(Vector::F32x4 | Vector::F32x8) => types::F32X4,
        Ty::Vector(Vector::F64x2 | Vector::F64x4) => types::F64X2,
        _ => super::ty(ty),
    }
}

pub(super) fn reinterpret(b: &mut FunctionBuilder<'_>, to: Type, v: Value) -> Value {
    if b.func.dfg.value_type(v) == to {
        v
    } else {
        b.ins()
            .bitcast(to, MemFlags::new().with_endianness(Endianness::Little), v)
    }
}

fn compare(op: SimdOp) -> FloatCC {
    match op {
        SimdOp::Eq => FloatCC::Equal,
        SimdOp::Ne => FloatCC::NotEqual,
        SimdOp::Lt => FloatCC::LessThan,
        SimdOp::Le => FloatCC::LessThanOrEqual,
        SimdOp::Gt => FloatCC::GreaterThan,
        SimdOp::Ge => FloatCC::GreaterThanOrEqual,
        _ => unreachable!(
            "the float comparison dispatcher passes only ordering or equality operations"
        ),
    }
}

impl Function<'_, '_, '_> {
    pub(super) fn canonical_packet(&mut self, v: Value) -> Value {
        let native = self.b.func.dfg.value_type(v);
        let bits = native.as_int();
        let nan_word = if bits == types::I32X4 {
            0x7fc0_0000
        } else {
            0x7ff8_0000_0000_0000
        };
        let nan = self.b.ins().fcmp(FloatCC::Unordered, v, v);
        let word = self.b.ins().iconst(bits.lane_type(), nan_word);
        let words = self.b.ins().splat(bits, word);
        let v = reinterpret(&mut self.b, bits, v);
        let canonical = self.b.ins().bitselect(nan, words, v);
        reinterpret(&mut self.b, native, canonical)
    }

    fn number_extreme(&mut self, min: bool, a: Value, b: Value) -> Value {
        let packed = self.b.func.dfg.value_type(a).is_vector();
        let ordered = if min {
            self.b.ins().fmin(a, b)
        } else {
            self.b.ins().fmax(a, b)
        };
        let an = self.b.ins().fcmp(FloatCC::Unordered, a, a);
        let bn = self.b.ins().fcmp(FloatCC::Unordered, b, b);
        if packed {
            let number = self.select_packet(bn, a, ordered);
            self.select_packet(an, b, number)
        } else {
            let number = self.b.ins().select(bn, a, ordered);
            self.b.ins().select(an, b, number)
        }
    }

    fn select_packet(&mut self, mask: Value, a: Value, b: Value) -> Value {
        let native = self.b.func.dfg.value_type(a);
        let mask = reinterpret(&mut self.b, native, mask);
        self.b.ins().bitselect(mask, a, b)
    }

    pub(super) fn float_simd(
        &mut self,
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
    ) {
        use SimdOp::*;
        let result_ty = self.body.values[result.index()];
        let first_ty = self.body.values[first.index()];
        let native = ssa_type(result_ty);
        match op {
            Sum | Dot | ReduceMin | ReduceMax => {
                let reduced = self.reduce_float_packet(op, first, second);
                let reduced = self.canonical(reduced);
                self.set(result, reduced);
            }
            FWiden | FWidenLow | FWidenHigh | FNarrow | FNarrowPair | FromInt => {
                self.convert_packet(result, op, first, second);
            }
            _ => {
                for part in 0..=usize::from(super::simd::two_halves(result_ty)) {
                    let a = self.vector_part(first, if op == Splat { 0 } else { part });
                    let b = second.map(|v| self.vector_part(v, part));
                    let value = match op {
                        Splat => self.b.ins().splat(native, a),
                        FromBits => {
                            let value = reinterpret(&mut self.b, native, a);
                            self.canonical_packet(value)
                        }
                        ToBits => self.canonical_packet(a),
                        FNeg => self.b.ins().fneg(a),
                        FAbs => self.b.ins().fabs(a),
                        FSqrt => self.b.ins().sqrt(a),
                        FAdd => self.b.ins().fadd(a, b.unwrap()),
                        FSub => self.b.ins().fsub(a, b.unwrap()),
                        FMul => self.b.ins().fmul(a, b.unwrap()),
                        FDiv => self.b.ins().fdiv(a, b.unwrap()),
                        MinNumber | MaxNumber => {
                            self.number_extreme(op == MinNumber, a, b.unwrap())
                        }
                        Eq | Ne | Lt | Le | Gt | Ge => {
                            self.b.ins().fcmp(compare(op), a, b.unwrap())
                        }
                        IsNan => self.b.ins().fcmp(FloatCC::Unordered, a, a),
                        IsFinite => {
                            let float = ssa_type(first_ty);
                            let inf = if float == types::F32X4 {
                                0x7f80_0000
                            } else {
                                0x7ff0_0000_0000_0000
                            };
                            let word = self.b.ins().iconst(float.as_int().lane_type(), inf);
                            let words = self.b.ins().splat(float.as_int(), word);
                            let bound = reinterpret(&mut self.b, float, words);
                            let magnitude = self.b.ins().fabs(a);
                            self.b.ins().fcmp(FloatCC::LessThan, magnitude, bound)
                        }
                        _ => unreachable!("float SIMD operation {op:?}"),
                    };
                    let value = reinterpret(&mut self.b, native, value);
                    self.set_vector_part(result, part, value);
                }
            }
        }
    }

    pub(super) fn simd_ternary(
        &mut self,
        result: ValueId,
        op: SimdTernaryOp,
        first: ValueId,
        second: ValueId,
        third: ValueId,
    ) {
        let result_ty = self.body.values[result.index()];
        let native = ssa_type(result_ty);
        for part in 0..=usize::from(super::simd::two_halves(result_ty)) {
            let a = self.vector_part(first, part);
            let b = self.vector_part(second, part);
            let c = self.vector_part(third, part);
            let value = match op {
                SimdTernaryOp::FMulAdd => self.b.ins().fma(a, b, c),
                SimdTernaryOp::Select => {
                    let words = native.as_int();
                    let a = reinterpret(&mut self.b, words, a);
                    let mask = self.b.ins().sshr_imm(a, i64::from(words.lane_bits()) - 1);
                    self.select_packet(mask, b, c)
                }
            };
            self.set_vector_part(result, part, value);
        }
    }

    pub(super) fn simd_shuffle(&mut self, result: ValueId, a: ValueId, b: ValueId, lanes: LaneMap) {
        let native = ssa_type(self.body.values[result.index()]);
        let Ty::Vector(shape) = self.body.values[result.index()] else {
            unreachable!("verified vector shuffle")
        };
        let width = shape.lane().size() as usize;
        let per_part = 16 / width;
        let count = lanes.indices().len();
        let mut input_parts = Vec::with_capacity(count / per_part);
        for part in 0..count / per_part {
            let a = self.vector_part(a, part);
            let b = self.vector_part(b, part);
            input_parts.push([
                reinterpret(&mut self.b, types::I8X16, a),
                reinterpret(&mut self.b, types::I8X16, b),
            ]);
        }
        // Each shuffle reads one part from each operand. For two-part inputs,
        // mask and merge the disjoint contributions to each output part.
        for (part, indices) in lanes.indices().chunks_exact(per_part).enumerate() {
            let mut shuffled = None;
            for (input_part, &[a, b]) in input_parts.iter().enumerate() {
                let mut indices_bytes = [0; 16];
                let mut keep = [0; 16];
                for (output, &index) in indices.iter().enumerate() {
                    let (operand, lane) = (index as usize / count, index as usize % count);
                    if lane / per_part == input_part {
                        let base = operand * 16 + lane % per_part * width;
                        for byte in 0..width {
                            indices_bytes[output * width + byte] = (base + byte) as u8;
                            keep[output * width + byte] = 0xff;
                        }
                    }
                }
                if keep == [0; 16] {
                    continue;
                }
                let indices = self
                    .b
                    .func
                    .dfg
                    .immediates
                    .push(ir::ConstantData::from(indices_bytes.as_slice()));
                let mut value = self.b.ins().shuffle(a, b, indices);
                if keep != [0xff; 16] {
                    let keep = self
                        .b
                        .func
                        .dfg
                        .constants
                        .insert(ir::ConstantData::from(keep.as_slice()));
                    let keep = self.b.ins().vconst(types::I8X16, keep);
                    value = self.b.ins().band(value, keep);
                }
                shuffled = Some(match shuffled {
                    Some(prev) => self.b.ins().bor(prev, value),
                    None => value,
                });
            }
            let value = reinterpret(&mut self.b, native, shuffled.unwrap());
            self.set_vector_part(result, part, value);
        }
    }

    pub(super) fn simd_extract(&mut self, result: ValueId, operand: ValueId, index: u8) {
        let mut value = self.extract_packet_lane(operand, index);
        if self.body.values[result.index()].is_float() {
            value = self.canonical(value);
        }
        self.set(result, value);
    }

    fn extract_packet_lane(&mut self, operand: ValueId, index: u8) -> Value {
        let Ty::Vector(shape) = self.body.values[operand.index()] else {
            unreachable!(
                "packet extraction is emitted only after the verifier has checked a vector operand"
            )
        };
        let lane = ty(Ty::Scalar(shape.lane()));
        let lanes = 16 / shape.lane().size() as u8;
        let part = self.vector_part(operand, usize::from(index / lanes));
        let part = reinterpret(&mut self.b, lane.by(u32::from(lanes)).unwrap(), part);
        self.b.ins().extractlane(part, index % lanes)
    }

    fn convert_packet(
        &mut self,
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
    ) {
        use SimdOp::*;
        let Ty::Vector(from) = self.body.values[first.index()] else {
            unreachable!("float packet conversion requires a vector input in CoreIR")
        };
        let result_ty = self.body.values[result.index()];
        let native = ssa_type(result_ty);
        let target_lane = native.lane_type();
        let per_part = native.lane_count() as u8;
        for part in 0..=usize::from(super::simd::two_halves(result_ty)) {
            let mut packet = None;
            for lane in 0..per_part {
                let i = part as u8 * per_part + lane;
                let value = match op {
                    FWidenHigh => self.extract_packet_lane(first, i + from.lanes() as u8 / 2),
                    FNarrowPair if u64::from(i) >= from.lanes() => {
                        self.extract_packet_lane(second.unwrap(), i - from.lanes() as u8)
                    }
                    _ => self.extract_packet_lane(first, i),
                };
                let value = match op {
                    FWiden | FWidenLow | FWidenHigh => self.b.ins().fpromote(target_lane, value),
                    FNarrow | FNarrowPair => self.b.ins().fdemote(target_lane, value),
                    FromInt => {
                        let (signed, _) = Ty::Scalar(from.lane()).int().unwrap();
                        let value = if self.b.func.dfg.value_type(value).bits() < 32 {
                            self.resize(value, types::I32, signed)
                        } else {
                            value
                        };
                        if signed {
                            self.b.ins().fcvt_from_sint(target_lane, value)
                        } else {
                            self.b.ins().fcvt_from_uint(target_lane, value)
                        }
                    }
                    _ => unreachable!(
                        "the conversion dispatcher selected a supported packet width or integer conversion"
                    ),
                };
                packet = Some(match packet {
                    Some(packet) => self.b.ins().insertlane(packet, value, lane),
                    None => self.b.ins().splat(native, value),
                });
            }
            self.set_vector_part(result, part, packet.unwrap());
        }
    }

    fn reduce_float_packet(
        &mut self,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
    ) -> Value {
        let t = self.body.values[first.index()];
        let lanes = ssa_type(t).lane_count() as u8;
        let mut leaves = Vec::with_capacity(8);
        for part in 0..=usize::from(super::simd::two_halves(t)) {
            let mut a = self.vector_part(first, part);
            if let Some(second) = second {
                let b = self.vector_part(second, part);
                a = self.b.ins().fmul(a, b);
            }
            for lane in 0..lanes {
                leaves.push(self.b.ins().extractlane(a, lane));
            }
        }
        while leaves.len() > 1 {
            for i in 0..leaves.len() / 2 {
                let (a, b) = (leaves[2 * i], leaves[2 * i + 1]);
                leaves[i] = match op {
                    SimdOp::Sum | SimdOp::Dot => self.b.ins().fadd(a, b),
                    SimdOp::ReduceMin | SimdOp::ReduceMax => {
                        self.number_extreme(op == SimdOp::ReduceMin, a, b)
                    }
                    _ => unreachable!("the reduction dispatcher selected sum, dot, min or max"),
                };
            }
            leaves.truncate(leaves.len() / 2);
        }
        leaves[0]
    }
}
