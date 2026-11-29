use super::scalar::int_type;
use super::*;

impl Code<'_> {
    pub(super) fn scalar_unary(
        &mut self,
        result: ValueId,
        op: ScalarUnaryOp,
        operand: ValueId,
    ) -> Result<()> {
        let t = self.body.values[operand.index()];
        let width = size(t)? * 8;
        let x = self.value(operand)?;
        let unsigned = format!("(uint{width}_t){}", self.registers.value(operand));
        let expr = match op {
            ScalarUnaryOp::LeadingZeros => format!("__builtin_clzg({unsigned}, {width})"),
            ScalarUnaryOp::TrailingZeros => format!("__builtin_ctzg({unsigned}, {width})"),
            ScalarUnaryOp::CountOnes => format!("__builtin_popcountg({unsigned})"),
            ScalarUnaryOp::SwapBytes if width == 8 => unsigned,
            ScalarUnaryOp::SwapBytes => format!("__builtin_bswap{width}({unsigned})"),
            ScalarUnaryOp::ReverseBits => format!("__builtin_bitreverse{width}({unsigned})"),
            op => {
                let suffix = if width == 32 { "f" } else { "" };
                let builtin = match op {
                    ScalarUnaryOp::Sqrt => "sqrt",
                    ScalarUnaryOp::Floor => "floor",
                    ScalarUnaryOp::Ceil => "ceil",
                    ScalarUnaryOp::Trunc => "trunc",
                    ScalarUnaryOp::RoundEven => "roundeven",
                    ScalarUnaryOp::Round => {
                        // Ties away. Above the last fraction, x is already integral.
                        let abs = format!("__builtin_fabs{suffix}({x})");
                        let base = format!("__builtin_trunc{suffix}({abs})");
                        let rounded = format!("{abs} - {base} >= 0.5 ? {base} + 1 : {base}");
                        return self.set(
                            result,
                            &format!("__builtin_copysign{suffix}(({rounded}),{x})"),
                        );
                    }
                    ScalarUnaryOp::Abs => "fabs",
                    _ => unreachable!(),
                };
                format!("__builtin_{builtin}{suffix}({x})")
            }
        };
        self.set(result, &expr)
    }

    pub(super) fn int_arithmetic(
        &mut self,
        result: ValueId,
        flag: Option<ValueId>,
        mode: ArithMode,
        op: ArithOp,
        left: ValueId,
        right: ValueId,
    ) -> Result<()> {
        let ty = self.body.values[result.index()];
        let (signed, width) = ty.int().unwrap();
        let t = int_type(ty)?;
        let x = self.value(left)?;
        let y = self.value(right)?;
        if op == ArithOp::Div {
            let invalid = if signed {
                format!("{y} == 0 || ({x} == INT{width}_MIN && {y} == -1)")
            } else {
                format!("{y} == 0")
            };
            let flag = flag.unwrap();
            self.set(flag, &invalid)?;
            return self.set(
                result,
                &format!("{} ? 0 : {x} / {y}", self.registers.value(flag)),
            );
        }
        let name = match op {
            ArithOp::Add => "add",
            ArithOp::Sub => "sub",
            ArithOp::Mul => "mul",
            ArithOp::Div => unreachable!(),
        };
        writeln!(
            self.out,
            "{{ {t} tmp; unsigned overflow = __builtin_{name}_overflow({x}, {y}, &tmp);"
        )
        .unwrap();
        if let Some(id) = flag {
            self.set(id, "overflow")?;
        }
        if mode == ArithMode::Saturating {
            let limit = if signed {
                let negative = match op {
                    ArithOp::Mul => format!("({x}<0) != ({y}<0)"),
                    _ => format!("{x}<0"),
                };
                format!("{negative} ? INT{width}_MIN : INT{width}_MAX")
            } else if op == ArithOp::Sub {
                "0".into()
            } else {
                format!("UINT{width}_MAX")
            };
            self.set(result, &format!("overflow ? ({limit}) : tmp"))?;
        } else {
            self.set(result, "tmp")?;
        }
        writeln!(self.out, "}}").unwrap();
        Ok(())
    }
}
