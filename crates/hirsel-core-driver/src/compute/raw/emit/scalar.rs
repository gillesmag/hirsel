use super::*;

pub(super) fn int_type(t: Ty) -> Result<String> {
    let (signed, w) = t
        .int()
        .or_else(|| match t {
            Ty::Scalar(Scalar::Bool) => Some((false, 8)),
            Ty::Scalar(Scalar::Char) | Ty::Ptr => Some((false, 32)),
            _ => None,
        })
        .ok_or_else(|| io::Error::other(format!("expected an integer, got {t:?}")))?;
    Ok(format!("{}int{w}_t", if signed { "" } else { "u" }))
}

pub(super) fn float_extreme(min: bool, number: bool, x: &str, y: &str) -> String {
    let op = if min { "minimum" } else { "maximum" };
    let ordered = format!("__builtin_elementwise_{op}({x},{y})");
    if number {
        format!("__builtin_isnan({x}) ? {y} : __builtin_isnan({y}) ? {x} : {ordered}")
    } else {
        ordered
    }
}

impl Code<'_> {
    pub(super) fn set(&mut self, id: ValueId, expr: &str) -> Result<()> {
        let ty = self.body.values[id.index()];
        let wrap = match ty {
            Ty::Scalar(Scalar::F32) => "bits32".into(),
            Ty::Scalar(Scalar::F64) => "bits64".into(),
            _ => format!("(uint{}_t)", size(ty)? * 8),
        };
        writeln!(self.out, "{} = {wrap}({expr});", self.registers.value(id)).unwrap();
        Ok(())
    }
    pub(super) fn value(&self, id: ValueId) -> Result<String> {
        let ty = self.body.values[id.index()];
        let read = match ty {
            Ty::Scalar(Scalar::F32) => "f32".into(),
            Ty::Scalar(Scalar::F64) => "f64".into(),
            _ => format!("({})", int_type(ty)?),
        };
        Ok(format!("{read}({})", self.registers.value(id)))
    }
    fn numeric_failure(&mut self, cond: &str, kind: u8, fail: Option<BlockId>, site: &str) {
        writeln!(
            self.out,
            "if ({cond}) {{ cause({kind}, {site}); {} }}",
            failure(fail)
        )
        .unwrap();
    }
    pub(super) fn scalar(&mut self, inst: &Inst, site: &str) -> Result<()> {
        match *inst {
            Inst::Const { result, bits } => {
                let t = self.body.values[result.index()];
                let expr = format!("{bits}ull");
                if t.is_float() {
                    self.set(result, &format!("f{}({expr})", size(t)? * 8))?;
                } else {
                    self.set(result, &expr)?;
                }
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            } => {
                let ty = self.body.values[result.index()];
                let (x, y) = (self.value(left)?, self.value(right)?);
                if ty.is_float() {
                    let min = matches!(op, BinaryOp::Min | BinaryOp::MinNumber);
                    let expr = match op {
                        BinaryOp::Min | BinaryOp::Max => float_extreme(min, false, &x, &y),
                        BinaryOp::MinNumber | BinaryOp::MaxNumber => {
                            float_extreme(min, true, &x, &y)
                        }
                        _ => {
                            let op = match op {
                                BinaryOp::Add => "+",
                                BinaryOp::Sub => "-",
                                BinaryOp::Mul => "*",
                                BinaryOp::Div => "/",
                                _ => return Err(io::Error::other("invalid float operation")),
                            };
                            format!("{x} {op} {y}")
                        }
                    };
                    self.set(result, &expr)?;
                } else {
                    let t = int_type(ty)?;
                    let bits = size(ty)? * 8;
                    let signed = ty.int().is_some_and(|(s, _)| s);
                    match op {
                        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                            let name = match op {
                                BinaryOp::Add => "add",
                                BinaryOp::Sub => "sub",
                                _ => "mul",
                            };
                            writeln!(self.out, "{{ {t} tmp;").unwrap();
                            self.numeric_failure(
                                &format!("__builtin_{name}_overflow({x},{y},&tmp)"),
                                0,
                                fail,
                                site,
                            );
                            self.set(result, "tmp")?;
                            writeln!(self.out, "}}").unwrap();
                        }
                        BinaryOp::Div | BinaryOp::Rem => {
                            self.numeric_failure(&format!("{y} == 0"), 2, fail, site);
                            let overflow = format!(
                                "{} == (1ull << {}) && {y} == -1",
                                self.registers.value(left),
                                bits - 1
                            );
                            if op == BinaryOp::Div && signed {
                                self.numeric_failure(&overflow, 0, fail, site);
                            }
                            let expr = if op == BinaryOp::Div {
                                format!("{x} / {y}")
                            } else if signed {
                                format!("{y} == -1 ? 0 : {x} % {y}")
                            } else {
                                format!("{x} % {y}")
                            };
                            self.set(result, &expr)?;
                        }
                        BinaryOp::Shl | BinaryOp::Shr => {
                            self.numeric_failure(
                                &format!("{} >= {bits}", self.registers.value(right)),
                                0,
                                fail,
                                site,
                            );
                            let expr = if op == BinaryOp::Shl {
                                format!("{} << {y}", self.registers.value(left))
                            } else {
                                format!("{x} >> {y}")
                            };
                            self.set(result, &expr)?;
                        }
                        _ => {
                            let expr = match op {
                                BinaryOp::BitAnd => format!("{x} & {y}"),
                                BinaryOp::BitOr => format!("{x} | {y}"),
                                BinaryOp::BitXor => format!("{x} ^ {y}"),
                                BinaryOp::Min => format!("{x} < {y} ? {x} : {y}"),
                                BinaryOp::Max => format!("{x} > {y} ? {x} : {y}"),
                                BinaryOp::Rotl => format!("__builtin_rotateleft{bits}({x},{y})"),
                                BinaryOp::MulHigh => {
                                    format!("(word)(((unsigned __int128){x} * {y}) >> 64)")
                                }
                                _ => {
                                    return Err(io::Error::other(format!(
                                        "unavailable compute binary {op:?}"
                                    )));
                                }
                            };
                            self.set(result, &expr)?;
                        }
                    }
                }
            }
            Inst::MulAdd {
                result,
                left,
                right,
                addend,
            } => {
                let name = if self.body.values[result.index()] == Ty::Scalar(Scalar::F32) {
                    "fmaf"
                } else {
                    "fma"
                };
                self.set(
                    result,
                    &format!(
                        "{name}({}, {}, {})",
                        self.value(left)?,
                        self.value(right)?,
                        self.value(addend)?
                    ),
                )?;
            }
            Inst::Compare {
                result,
                op,
                left,
                right,
            } => {
                let op = match op {
                    CompareOp::Eq => "==",
                    CompareOp::Ne => "!=",
                    CompareOp::Lt => "<",
                    CompareOp::Le => "<=",
                    CompareOp::Gt => ">",
                    CompareOp::Ge => ">=",
                };
                self.set(
                    result,
                    &format!("{} {op} {}", self.value(left)?, self.value(right)?),
                )?;
            }
            Inst::Convert {
                result,
                operand,
                flag,
                mode,
            } => {
                let src = self.body.values[operand.index()];
                let dst = self.body.values[result.index()];
                let x = self.value(operand)?;
                match mode {
                    ConvertMode::Reinterpret if dst.is_float() => self.set(
                        result,
                        &format!("f{}({})", size(dst)? * 8, self.registers.value(operand)),
                    )?,
                    ConvertMode::Reinterpret if src.is_float() => {
                        self.set(result, &format!("bits{}({x})", size(src)? * 8))?;
                    }
                    ConvertMode::Reinterpret => self.set(result, &self.registers.value(operand))?,
                    ConvertMode::FloatToInt => {
                        let (signed, width) = dst.int().unwrap();
                        let high = 2f64.powi((width - u32::from(signed)) as i32);
                        let (low, strict) =
                            float_to_int_floor(if signed { -high } else { 0.0 }, size(src)? == 4);
                        let ok = format!(
                            "{x} {} {low:e} && {x} < {high:e}",
                            if strict { ">" } else { ">=" }
                        );
                        self.set(
                            flag.unwrap(),
                            &format!("__builtin_isnan({x}) ? 1 : ({ok}) ? 0 : 2"),
                        )?;
                        self.set(result, &format!("({ok}) ? ({}){x} : 0", int_type(dst)?))?;
                    }
                    ConvertMode::TryNarrow => {
                        let ok = if dst == Ty::Scalar(Scalar::Char) {
                            format!("{x} <= 0x10ffff && !({x} >= 0xd800 && {x} <= 0xdfff)")
                        } else {
                            let (sign, w) = dst.int().unwrap();
                            let max = u64::MAX >> (64 - w + u32::from(sign));
                            let signed = src.int().is_some_and(|(s, _)| s);
                            let lower = if signed && sign {
                                format!("{x} >= (-{}ll - 1) && ", max)
                            } else if signed {
                                format!("{x} >= 0 && ")
                            } else {
                                String::new()
                            };
                            let upper = if signed && max <= i64::MAX as u64 {
                                format!("{x} <= {max}ll")
                            } else if signed {
                                "1".into()
                            } else {
                                format!("{x} <= {max}ull")
                            };
                            format!("{lower}{upper}")
                        };
                        self.set(flag.unwrap(), &ok)?;
                        self.set(result, &format!("({ok}) ? {x} : 0"))?;
                    }
                    _ => self.set(result, &x)?,
                }
            }
            Inst::ScalarUnary {
                result,
                op,
                operand,
            } => self.scalar_unary(result, op, operand)?,
            Inst::IntArith {
                result,
                flag,
                mode,
                op,
                left,
                right,
            } => self.int_arithmetic(result, flag, mode, op, left, right)?,
            Inst::UpdateMask {
                result,
                mask,
                field,
                initialized,
            } => {
                let bit = 1u64
                    .checked_shl(field)
                    .ok_or_else(|| io::Error::other("mask field exceeds its width"))?;
                let expr = if initialized {
                    format!("{} | {bit}ull", self.registers.value(mask))
                } else {
                    format!("{} & ~{bit}ull", self.registers.value(mask))
                };
                self.set(result, &expr)?;
            }
            Inst::Unary {
                result,
                op,
                operand,
                fail,
            } => {
                let ty = self.body.values[result.index()];
                let x = self.value(operand)?;
                if matches!(op, UnaryOp::Neg) && !ty.is_float() {
                    self.numeric_failure(
                        &format!(
                            "{} == (1ull << {})",
                            self.registers.value(operand),
                            size(ty)? * 8 - 1
                        ),
                        0,
                        fail,
                        site,
                    );
                }
                let op = match op {
                    UnaryOp::Neg => "-",
                    UnaryOp::Not => "!",
                    UnaryOp::BitNot => "~",
                };
                self.set(result, &format!("{op}({x})"))?;
            }
            _ => {
                return Err(io::Error::other(format!(
                    "unavailable compute instruction {inst:?}"
                )));
            }
        }
        Ok(())
    }
}
