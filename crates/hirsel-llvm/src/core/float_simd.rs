use super::sink::Cast as LlvmCast;
use super::{simd::vector_type, *};
use hirsel_core_layout::Arch;

/// SEM-11 float packets, NaN canonicalisation and the packet operations both
/// targets share, over [`Scalars`]. A target overrides [`Self::packet_fma`].
pub(super) trait FloatPackets: Scalars {
    fn splat(&mut self, ty: &Type, lane: &Type, count: u64, value: &Value) -> Value {
        let one = self.emit(Operation::InsertElement(ty, &Value::Poison, lane, value, 0));
        self.emit(Operation::Shuffle(
            ty,
            &one,
            &Value::Poison,
            &[0; 32][..count as usize],
        ))
    }

    fn float_simd(
        &mut self,
        op: SimdOp,
        shape: Vector,
        first: ValueId,
        second: Option<ValueId>,
        result: ValueId,
    ) -> Value {
        use SimdOp::*;

        let count = shape.lanes();
        let lane = Ty::Scalar(shape.lane());
        let packet = ty(Ty::Vector(shape));
        let a = self.numeric(first);
        let b = second.map(|id| self.numeric(id));
        let output = ty(self.vty(result));
        let mask = vector_type(count, 1);
        match op {
            FAdd | FSub | FMul | FDiv => {
                let binary = match op {
                    FAdd => Binary::FAdd,
                    FSub => Binary::FSub,
                    FMul => Binary::FMul,
                    FDiv => Binary::FDiv,
                    _ => unreachable!(
                        "the enclosing dispatch selects only the four floating arithmetic operations"
                    ),
                };
                self.bin(binary, &packet, &a, &b.unwrap())
            }
            FNeg => self.emit(Operation::FNeg(&packet, &a)),
            FAbs | FSqrt => {
                let name = if op == FAbs { "fabs" } else { "sqrt" };
                self.intrinsic(
                    &format!("llvm.{name}.v{count}f{}", size(lane) * 8),
                    packet.clone(),
                    &[arg(packet, a)],
                )
            }
            Eq | Ne | Lt | Le | Gt | Ge => {
                let cmp = match op {
                    Eq => Predicate::OEq,
                    Ne => Predicate::UNe,
                    Lt => Predicate::OLt,
                    Le => Predicate::OLe,
                    Gt => Predicate::OGt,
                    Ge => Predicate::OGe,
                    _ => unreachable!("the enclosing dispatch selects only comparison operations"),
                };
                let test = self.cmp(cmp, &packet, &a, &b.unwrap());
                self.cast(LlvmCast::SExt, &mask, &test, &output)
            }
            IsNan | IsFinite | FromBits | ToBits => {
                let bits = bits_ty(lane);
                let words = vector_type(count, size(lane) as u32 * 8);
                let raw = if op == FromBits {
                    a
                } else {
                    self.cast(LlvmCast::Bitcast, &packet, &a, &words)
                };
                let (unsigned, infinity, quiet): (i128, i128, i128) =
                    if lane == Ty::Scalar(Scalar::F32) {
                        (0x7fff_ffff, 0x7f80_0000, 0x7fc0_0000)
                    } else {
                        (
                            0x7fff_ffff_ffff_ffff,
                            0x7ff0_0000_0000_0000,
                            0x7ff8_0000_0000_0000,
                        )
                    };
                let unsigned = self.splat(&words, &bits, count, &int(unsigned));
                let magnitude = self.bin(Binary::And, &words, &raw, &unsigned);
                let infinity = self.splat(&words, &bits, count, &int(infinity));
                let compare = if op == IsFinite {
                    Predicate::Ult
                } else {
                    Predicate::Ugt
                };
                let test = self.cmp(compare, &words, &magnitude, &infinity);
                if matches!(op, IsNan | IsFinite) {
                    return self.cast(LlvmCast::SExt, &mask, &test, &output);
                }
                let quiet = self.splat(&words, &bits, count, &int(quiet));
                let canonical =
                    self.emit(Operation::VectorSelect(&words, &mask, &test, &quiet, &raw));
                if op == FromBits {
                    self.cast(LlvmCast::Bitcast, &words, &canonical, &packet)
                } else {
                    canonical
                }
            }
            MinNumber | MaxNumber => {
                self.number_extreme(op == MinNumber, lane, count, &a, &b.unwrap())
            }
            Sum | Dot | ReduceMin | ReduceMax => {
                let leaves = if let Some(b) = b {
                    self.bin(Binary::FMul, &packet, &a, &b)
                } else {
                    a
                };
                self.reduce_float_packet(op, lane, count, leaves)
            }
            FromInt | FWiden | FWidenLow | FWidenHigh | FNarrow | FNarrowPair => {
                let Ty::Vector(input) = self.vty(first) else {
                    unreachable!("CoreIR packet conversion admission requires a vector input")
                };
                let Ty::Vector(result) = self.vty(result) else {
                    unreachable!("CoreIR packet conversion admission requires a vector result")
                };
                self.convert_float_packet(op, input, result, a, b)
            }
            _ => unreachable!("verified float SIMD operation {op:?}"),
        }
    }

    fn convert_float_packet(
        &mut self,
        op: SimdOp,
        input: Vector,
        result: Vector,
        mut a: Value,
        b: Option<Value>,
    ) -> Value {
        use SimdOp::*;
        let lane = Ty::Scalar(input.lane());
        let count = result.lanes();
        let mut from = ty(Ty::Vector(input));
        let cast = match op {
            FromInt => {
                if lane.int().unwrap().0 {
                    LlvmCast::SIToFP
                } else {
                    LlvmCast::UIToFP
                }
            }
            FWiden => LlvmCast::FPExt,
            FWidenLow | FWidenHigh => {
                let start = if op == FWidenHigh { count as i32 } else { 0 };
                let indices: Vec<_> = (start..start + count as i32).collect();
                a = self.emit(Operation::Shuffle(&from, &a, &Value::Poison, &indices));
                from = Type::Vector(count as u32, Box::new(ty(lane)));
                LlvmCast::FPExt
            }
            FNarrow => LlvmCast::FPTrunc,
            FNarrowPair => {
                let indices: Vec<_> = (0..count as i32).collect();
                a = self.emit(Operation::Shuffle(&from, &a, &b.unwrap(), &indices));
                from = Type::Vector(count as u32, Box::new(ty(lane)));
                LlvmCast::FPTrunc
            }
            _ => {
                unreachable!("the enclosing conversion arm selected only these packet conversions")
            }
        };
        self.cast(cast, &from, &a, &ty(Ty::Vector(result)))
    }

    fn number_extreme(&mut self, min: bool, lane: Ty, count: u64, a: &Value, b: &Value) -> Value {
        let scalar = count == 1;
        let (float, words, mask) = if scalar {
            (ty(lane), bits_ty(lane), Type::I1)
        } else {
            (
                Type::Vector(count as u32, Box::new(ty(lane))),
                vector_type(count, size(lane) as u32 * 8),
                vector_type(count, 1),
            )
        };
        let choose = |this: &mut Self, condition: &Value, yes: &Value, no: &Value| {
            if scalar {
                this.select(&float, condition, yes, no)
            } else {
                this.emit(Operation::VectorSelect(&float, &mask, condition, yes, no))
            }
        };
        let better = self.cmp(
            if min { Predicate::OLt } else { Predicate::OGt },
            &float,
            a,
            b,
        );
        let ordered = choose(self, &better, a, b);
        let equal = self.cmp(Predicate::OEq, &float, a, b);
        // Equal numbers differ in representation only for signed zeros. Keep
        // either sign bit for a minimum, and keep it only if both for a maximum.
        let a_bits = self.cast(LlvmCast::Bitcast, &float, a, &words);
        let b_bits = self.cast(LlvmCast::Bitcast, &float, b, &words);
        let tied = self.bin(
            if min { Binary::Or } else { Binary::And },
            &words,
            &a_bits,
            &b_bits,
        );
        let tied = self.cast(LlvmCast::Bitcast, &words, &tied, &float);
        let value = choose(self, &equal, &tied, &ordered);
        let b_nan = self.cmp(Predicate::Uno, &float, b, b);
        let value = choose(self, &b_nan, a, &value);
        let a_nan = self.cmp(Predicate::Uno, &float, a, a);
        choose(self, &a_nan, b, &value)
    }

    fn reduce_float_packet(
        &mut self,
        op: SimdOp,
        lane: Ty,
        mut count: u64,
        mut values: Value,
    ) -> Value {
        let element = ty(lane);
        while count > 2 {
            let packet = Type::Vector(count as u32, Box::new(element.clone()));
            count /= 2;
            let even: Vec<_> = (0..count as i32).map(|i| i * 2).collect();
            let odd: Vec<_> = even.iter().map(|i| i + 1).collect();
            let a = self.emit(Operation::Shuffle(&packet, &values, &Value::Poison, &even));
            let b = self.emit(Operation::Shuffle(&packet, &values, &Value::Poison, &odd));
            values = self.combine_float_pairs(op, lane, count, &a, &b);
        }
        let packet = Type::Vector(2, Box::new(element));
        let a = self.emit(Operation::ExtractElement(&packet, &values, 0));
        let b = self.emit(Operation::ExtractElement(&packet, &values, 1));
        let result = self.combine_float_pairs(op, lane, 1, &a, &b);
        self.canonical(lane, &result)
    }

    fn combine_float_pairs(
        &mut self,
        op: SimdOp,
        lane: Ty,
        count: u64,
        a: &Value,
        b: &Value,
    ) -> Value {
        match op {
            SimdOp::Sum | SimdOp::Dot => {
                let element = ty(lane);
                let t = if count == 1 {
                    element
                } else {
                    Type::Vector(count as u32, Box::new(element))
                };
                self.bin(Binary::FAdd, &t, a, b)
            }
            SimdOp::ReduceMin | SimdOp::ReduceMax => {
                self.number_extreme(op == SimdOp::ReduceMin, lane, count, a, b)
            }
            _ => unreachable!("the reduction dispatcher selected sum, dot, min or max"),
        }
    }

    fn simd_ternary(
        &mut self,
        result: ValueId,
        op: SimdTernaryOp,
        a: ValueId,
        b: ValueId,
        c: ValueId,
    ) {
        let Ty::Vector(shape) = self.vty(result) else {
            unreachable!("CoreIR ternary packet admission requires a vector result")
        };
        let packet = ty(Ty::Vector(shape));
        let mask_type = ty(self.vty(a));
        let a = self.numeric(a);
        let b = self.numeric(b);
        let c = self.numeric(c);
        let value = match op {
            SimdTernaryOp::Select => {
                let mask = vector_type(shape.lanes(), 1);
                let top = self.cmp(Predicate::Slt, &mask_type, &a, &Value::Zero);
                self.emit(Operation::VectorSelect(&packet, &mask, &top, &b, &c))
            }
            SimdTernaryOp::FMulAdd => self.packet_fma(shape, &packet, [&a, &b, &c]),
        };
        self.put(result, &value);
    }

    fn simd_shuffle(&mut self, result: ValueId, a: ValueId, b: ValueId, lanes: LaneMap) {
        let packet = ty(self.vty(result));
        let a = self.numeric(a);
        let b = self.numeric(b);
        let indices: Vec<_> = lanes.indices().iter().copied().map(i32::from).collect();
        let shuffled = self.emit(Operation::Shuffle(&packet, &a, &b, &indices));
        self.put(result, &shuffled);
    }

    fn simd_extract(&mut self, result: ValueId, operand: ValueId, index: u8) {
        let vector = ty(self.vty(operand));
        let value = self.numeric(operand);
        let lane = self.emit(Operation::ExtractElement(&vector, &value, u32::from(index)));
        let lane = self.canonical(self.vty(result), &lane);
        self.put(result, &lane);
    }

    /// A packet's fused multiply-add, lane by lane through [`Scalars::fma`].
    fn packet_fma(&mut self, shape: Vector, packet: &Type, operands: [&Value; 3]) -> Value {
        let lane = ty(Ty::Scalar(shape.lane()));
        let name = if shape.lane().size() == 4 {
            "llvm.fma.f32"
        } else {
            "llvm.fma.f64"
        };
        let mut value = Value::Poison;
        for index in 0..shape.lanes() as u32 {
            let args = operands.map(|v| self.emit(Operation::ExtractElement(packet, v, index)));
            let fused = self.fma(name, lane.clone(), args);
            value = self.emit(Operation::InsertElement(
                packet, &value, &lane, &fused, index,
            ));
        }
        value
    }
}

impl FloatPackets for FunctionEmitter<'_> {
    fn packet_fma(&mut self, shape: Vector, packet: &Type, operands: [&Value; 3]) -> Value {
        let count = shape.lanes();
        let width = shape.lane().size() * 8;
        match self.abi.target.arch() {
            Arch::X86_64 if self.level.is_none_or(|level| level.number < 3) => {
                // These symbols resolve to the same pinned baseline implementation
                // used by Cranelift and by scalar FMA in standalone and packed images.
                let name = if width == 32 { "fmaf" } else { "fma" };
                let lane = ty(Ty::Scalar(shape.lane()));
                let mut value = Value::Poison;
                for index in 0..count as u32 {
                    let args = operands.map(|v| {
                        let x = self.emit(Operation::ExtractElement(packet, v, index));
                        arg(lane.clone(), x)
                    });
                    let fused = self.intrinsic(name, lane.clone(), &args);
                    value = self.emit(Operation::InsertElement(
                        packet, &value, &lane, &fused, index,
                    ));
                }
                value
            }
            Arch::X86_64 | Arch::Aarch64 => {
                let args = operands.map(|value| arg(packet.clone(), value.clone()));
                self.intrinsic(&format!("llvm.fma.v{count}f{width}"), packet.clone(), &args)
            }
        }
    }
}
