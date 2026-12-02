//! SEM-11 packets in baseline Wasm. C union members give the same little-endian
//! storage a lane type, including across the middle of a 32-byte packet.
use super::*;

impl Code<'_> {
    pub(super) fn packet(&self, id: ValueId) -> Vector {
        let Ty::Vector(shape) = self.body.values[id.index()] else {
            unreachable!("verified packet operand")
        };
        shape
    }

    pub(super) fn vector_load(&mut self, result: ValueId, ptr: &str, bytes: u64) {
        writeln!(self.out, "if (!fits({ptr},{bytes})) {{ invocation.status=2; return; }} __builtin_memcpy({}.u8, (void*)(uintptr_t){ptr}, {bytes});", self.register(result)).unwrap();
    }

    pub(super) fn vector_store(&mut self, to: AddressId, vector: ValueId) {
        let shape = self.packet(vector);
        let bytes = shape.size();
        let ptr = self.registers.address(to);
        let src = self.register(vector);
        writeln!(
            self.out,
            "if (!fits({ptr}, {bytes})) {{ invocation.status = 2; return; }}\n\
             __builtin_memcpy((void *)(uintptr_t){ptr}, {src}.u8, {bytes});"
        )
        .unwrap();
    }

    pub(super) fn put_lanes(&mut self, to: AddressId, vector: ValueId, count: ValueId) {
        let ptr = self.registers.address(to);
        let src = self.register(vector);
        let bytes = self.register(count);
        writeln!(
            self.out,
            "if ({bytes} && !copy_bytes({ptr}, (addr)(uintptr_t){src}.u8, {bytes})) return;"
        )
        .unwrap();
    }

    fn write_lanes(&mut self, result: ValueId, expr: &str) {
        let shape = self.packet(result);
        let lane = shape.lane().name();
        let width = shape.lane().size() * 8;
        let dst = self.register(result);
        let n = shape.lanes();
        if shape.is_integer() {
            writeln!(
                self.out,
                "for (unsigned i=0; i<{n}; i++) {dst}.{lane}[i] = {expr};"
            )
            .unwrap();
        } else {
            writeln!(
                self.out,
                "for (unsigned i=0; i<{n}; i++) {dst}.u{width}[i] = bits{width}({expr});"
            )
            .unwrap();
        }
    }

    pub(super) fn simd_ternary(
        &mut self,
        result: ValueId,
        op: SimdTernaryOp,
        left: ValueId,
        right: ValueId,
        third: ValueId,
    ) {
        let shape = self.packet(result);
        let lane = shape.lane().name();
        let a = self.register(left);
        let b = self.register(right);
        let c = self.register(third);
        let expr = match op {
            SimdTernaryOp::Select => {
                let width = shape.lane().size() * 8;
                format!("{a}.i{width}[i] < 0 ? {b}.{lane}[i] : {c}.{lane}[i]")
            }
            SimdTernaryOp::FMulAdd => {
                let fma = if shape.lane() == Scalar::F32 {
                    "fmaf"
                } else {
                    "fma"
                };
                format!("{fma}({a}.{lane}[i],{b}.{lane}[i],{c}.{lane}[i])")
            }
        };
        self.write_lanes(result, &expr);
    }

    pub(super) fn simd_shuffle(
        &mut self,
        result: ValueId,
        left: ValueId,
        right: ValueId,
        lanes: LaneMap,
    ) {
        let indices = lanes.indices();
        let dst = self.register(result);
        let width = self.packet(result).lane().size() * 8;
        for (i, &index) in indices.iter().enumerate() {
            let index = usize::from(index);
            let src = self.register(if index < indices.len() { left } else { right });
            let offset = index % indices.len();
            writeln!(self.out, "{dst}.u{width}[{i}] = {src}.u{width}[{offset}];").unwrap();
        }
    }

    pub(super) fn simd(
        &mut self,
        result: ValueId,
        op: SimdOp,
        first: ValueId,
        second: Option<ValueId>,
        fail: Option<BlockId>,
        site: &str,
    ) -> Result<()> {
        use SimdOp::*;
        let left = self.register(first);
        let dst = self.register(result);
        match op {
            From | Lanes => self.vector_load(result, &left, self.packet(result).size()),
            Cast => writeln!(self.out, "{dst} = {left};").unwrap(),
            Splat => self.write_lanes(result, &self.value(first)?),
            Any | Bitmask => {
                let shape = self.packet(first);
                let width = shape.lane().size() * 8;
                let a = format!("{left}.u{width}[i]");
                let expr = if op == Any {
                    format!("({a} != 0)")
                } else {
                    format!("((word)({a} >> {}) << i)", width - 1)
                };
                writeln!(
                    self.out,
                    "{dst} = 0; for (unsigned i=0; i<{}; i++) {dst} |= {expr};",
                    shape.lanes()
                )
                .unwrap();
            }
            Sum | Dot | ReduceMin | ReduceMax => {
                let shape = self.packet(first);
                let lane = shape.lane().name();
                let ty = if shape.lane() == Scalar::F32 {
                    "float"
                } else {
                    "double"
                };
                let n = shape.lanes();
                let leaves = if let Some(second) = second {
                    format!("{left}.{lane}[i] * {}.{lane}[i]", self.register(second))
                } else {
                    format!("{left}.{lane}[i]")
                };
                let pair = match op {
                    ReduceMin | ReduceMax => {
                        super::scalar::float_extreme(op == ReduceMin, true, "v[2*i]", "v[2*i+1]")
                    }
                    _ => "v[2*i] + v[2*i+1]".into(),
                };
                writeln!(self.out, "{{ {ty} v[{n}]; for (unsigned i=0; i<{n}; i++) v[i]={leaves};\nfor (unsigned count={n}/2; count; count/=2) for (unsigned i=0; i<count; i++) v[i]={pair};").unwrap();
                self.set(result, "v[0]")?;
                writeln!(self.out, "}}").unwrap();
            }
            _ => {
                let from = self.packet(first);
                let lane = from.lane().name();
                let width = from.lane().size() * 8;
                let n = from.lanes();
                let right = second.map(|v| self.register(v)).unwrap_or_default();
                let a = format!("{left}.{lane}[i]");
                let b = format!("{right}.{lane}[i]");
                if matches!(op, Shl | Shr) {
                    writeln!(
                        self.out,
                        "if ({right} >= {width}) {{ cause(0,{site}); {} }}",
                        failure(fail)
                    )
                    .unwrap();
                }
                let expr = match op {
                    WrappingAdd => format!("(word){a} + (word){b}"),
                    WrappingSub => format!("(word){a} - (word){b}"),
                    WrappingMul => format!("(word){a} * (word){b}"),
                    SaturatingAdd => format!("__builtin_elementwise_add_sat({a},{b})"),
                    SaturatingSub => format!("__builtin_elementwise_sub_sat({a},{b})"),
                    BitAnd => format!("{a} & {b}"),
                    BitOr => format!("{a} | {b}"),
                    BitXor => format!("{a} ^ {b}"),
                    BitNot => format!("~{a}"),
                    Shl => format!("(word){a} << {right}"),
                    Shr => format!("{a} >> {right}"),
                    Swizzle => format!("{right}.u8[i] < {n} ? {left}.u8[{right}.u8[i]] : 0"),
                    MaddI16 => format!(
                        "(uint32_t)({left}.i16[2*i] * {right}.i16[2*i]) + (uint32_t)({left}.i16[2*i+1] * {right}.i16[2*i+1])"
                    ),
                    MulhiI16 => format!("({a} * {b}) >> 16"),
                    PackSaturating => {
                        let (signed, bits) = Ty::Scalar(self.packet(result).lane()).int().unwrap();
                        let hi = (1i64 << (bits - u32::from(signed))) - 1;
                        let lo = if signed { -hi - 1 } else { 0 };
                        format!(
                            "__builtin_elementwise_min({hi}, __builtin_elementwise_max({lo}, (int)(i < {n} ? {a} : {right}.{lane}[i-{n}])))"
                        )
                    }
                    Eq => format!("-({a} == {b})"),
                    Ne => format!("-({a} != {b})"),
                    Lt => format!("-({a} < {b})"),
                    Le => format!("-({a} <= {b})"),
                    Gt => format!("-({a} > {b})"),
                    Ge => format!("-({a} >= {b})"),
                    IsNan => format!("-(__builtin_isnan({a}) != 0)"),
                    IsFinite => format!("-(__builtin_isfinite({a}) != 0)"),
                    FNeg => format!("-{a}"),
                    FAbs => format!("__builtin_elementwise_abs({a})"),
                    FSqrt if width == 32 => format!("__builtin_sqrtf({a})"),
                    FSqrt => format!("__builtin_sqrt({a})"),
                    FAdd => format!("{a} + {b}"),
                    FSub => format!("{a} - {b}"),
                    FMul => format!("{a} * {b}"),
                    FDiv => format!("{a} / {b}"),
                    MinNumber | MaxNumber => {
                        super::scalar::float_extreme(op == MinNumber, true, &a, &b)
                    }
                    ToBits => format!("bits{width}({a})"),
                    FromBits => format!("f{width}({a})"),
                    FWiden | FWidenLow | FNarrow | FromInt => a,
                    FWidenHigh => format!("{left}.{lane}[i+{}]", n / 2),
                    FNarrowPair => format!("i < {n} ? {a} : {right}.{lane}[i-{n}]"),
                    From | Lanes | Cast | Splat | Any | Bitmask | Sum | Dot | ReduceMin
                    | ReduceMax => unreachable!(),
                };
                self.write_lanes(result, &expr);
            }
        }
        Ok(())
    }
}
