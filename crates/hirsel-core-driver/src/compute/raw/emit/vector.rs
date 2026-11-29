//! Byte-lane operations used by UTF-8 validation and Map probing, expressed as
//! scalar loops so the artifact retains its baseline Wasm feature set.
use super::*;

pub(in crate::compute) fn byte_vector(op: SimdOp, first: Ty, result: Ty) -> bool {
    let byte_lanes =
        |ty| matches!(ty, Ty::Vector(shape) if matches!(shape.lane(), Scalar::I8 | Scalar::U8));
    let shape = if matches!(op, SimdOp::Any | SimdOp::Bitmask) {
        first
    } else {
        result
    };
    byte_lanes(shape)
        && (!matches!(first, Ty::Vector(_)) || byte_lanes(first))
        && matches!(
            op,
            SimdOp::Lanes
                | SimdOp::From
                | SimdOp::Splat
                | SimdOp::Cast
                | SimdOp::Swizzle
                | SimdOp::BitAnd
                | SimdOp::BitOr
                | SimdOp::BitXor
                | SimdOp::Eq
                | SimdOp::Lt
                | SimdOp::SaturatingSub
                | SimdOp::Shr
                | SimdOp::Any
                | SimdOp::Bitmask
        )
}

impl Code<'_> {
    pub(super) fn vector_load(&mut self, result: ValueId, ptr: &str, bytes: u64) {
        writeln!(self.out, "if (!fits({ptr},{bytes})) {{ invocation.status=2; return; }} __builtin_memcpy({}.b, (void*)(uintptr_t){ptr}, {bytes});", self.register(result)).unwrap();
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
        let t = self.body.values[first.index()];
        let r = self.body.values[result.index()];
        if !byte_vector(op, t, r) {
            return Err(io::Error::other(format!(
                "unsupported compute vector {op:?} {t:?} {r:?}"
            )));
        }
        let Ty::Vector(shape) = (if matches!(r, Ty::Vector(_)) { r } else { t }) else {
            unreachable!()
        };
        let n = shape.size();
        let dst = self.register(result);
        let left = self.register(first);
        let right = second.map(|v| self.register(v)).unwrap_or_default();
        let signed = matches!(t,Ty::Vector(s) if s.lane() == Scalar::I8);
        let lane = if signed { "int8_t" } else { "uint8_t" };
        match op {
            SimdOp::From | SimdOp::Lanes => self.vector_load(result, &left, n),
            SimdOp::Cast => writeln!(self.out, "{dst} = {left};").unwrap(),
            SimdOp::Any | SimdOp::Bitmask => {
                let bits = if op == SimdOp::Any {
                    format!("({left}.b[i] != 0)")
                } else {
                    format!("((word)({left}.b[i] >> 7) << i)")
                };
                writeln!(
                    self.out,
                    "{dst} = 0; for (unsigned i=0; i<{n}; i++) {dst} |= {bits};"
                )
                .unwrap();
            }
            _ => {
                let a = format!("(({lane}){left}.b[i])");
                let b = format!("(({lane}){right}.b[i])");
                let expr = match op {
                    SimdOp::Splat => left,
                    SimdOp::BitAnd => format!("{a} & {b}"),
                    SimdOp::BitOr => format!("{a} | {b}"),
                    SimdOp::BitXor => format!("{a} ^ {b}"),
                    SimdOp::Eq => format!("{a} == {b} ? 255 : 0"),
                    SimdOp::Lt => format!("{a} < {b} ? 255 : 0"),
                    SimdOp::SaturatingSub if signed => {
                        format!("__builtin_elementwise_sub_sat({a},{b})")
                    }
                    SimdOp::SaturatingSub => format!("{a} < {b} ? 0 : {a} - {b}"),
                    SimdOp::Shr => {
                        writeln!(
                            self.out,
                            "if ({right} >= 8) {{ cause(0,{site}); {} }}",
                            failure(fail)
                        )
                        .unwrap();
                        format!("{a} >> {right}")
                    }
                    SimdOp::Swizzle => {
                        let Ty::Vector(table) = t else { unreachable!() };
                        format!(
                            "{right}.b[i] < {} ? {left}.b[{right}.b[i]] : 0",
                            table.size()
                        )
                    }
                    _ => unreachable!(),
                };
                writeln!(
                    self.out,
                    "for (unsigned i=0; i<{n}; i++) {dst}.b[i] = {expr};"
                )
                .unwrap();
            }
        }
        Ok(())
    }
}
