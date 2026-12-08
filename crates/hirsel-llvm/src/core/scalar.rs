//! Scalar lowering uses LLVM overflow and numeric intrinsics, with CoreIR types
//! and explicit failure successors.
use super::*;

/// Scalar lowering over [`Build`]. A target overrides the hooks whose LLVM
/// lowering it cannot take (wide products, rounding, fused multiply-add).
pub(super) trait Scalars: Build {
    fn vty(&self, v: ValueId) -> Ty;
    fn numeric(&mut self, v: ValueId) -> Value;
    fn put(&mut self, v: ValueId, x: &Value);
    fn fail_if(&mut self, flag: &Value, fail: Option<BlockId>, cause: u8) -> Result<()>;
    /// The value's constant, where known.
    fn constant(&self, v: ValueId) -> Option<u64>;

    /// Puts whether `x` is in range for the narrower integer `to` in `flag`,
    /// and returns its narrowed value.
    fn try_narrow(&mut self, from: Ty, to: Ty, x: &Value, flag: ValueId) -> Value {
        // Extend to i128 before range comparisons, preserving signedness.
        let i128 = Type::Int(128);
        let signed = from.int().is_some_and(|x| x.0);
        let op = if signed { Cast::SExt } else { Cast::ZExt };
        let wide = self.cast(op, &ty(from), x, &i128);
        let (sign, w) = to.int().unwrap();
        let lo = if sign { -(1i128 << (w - 1)) } else { 0 };
        let hi = if sign {
            (1i128 << (w - 1)) - 1
        } else {
            (1i128 << w) - 1
        };
        let a = self.cmp(Predicate::Sge, &i128, &wide, &int(lo));
        let b = self.cmp(Predicate::Sle, &i128, &wide, &int(hi));
        let ok = self.bin(Binary::And, &Type::I1, &a, &b);
        let status = self.zext(&Type::I1, &ok, &Type::I8);
        self.put(flag, &status);
        // The extended value, so a signed source widened by a narrow keeps its sign.
        self.cast(Cast::Trunc, &i128, &wide, &ty(to))
    }
    /// Checked multiplication: the wrapped product and its overflow flag.
    fn checked_mul(&mut self, t: Ty, a: &Value, b: &Value) -> (Value, Value) {
        let tt = ty(t);
        let sign = if t.int().unwrap().0 { "s" } else { "u" };
        let rt = Type::structure([tt.clone(), Type::I1]);
        let x = self.intrinsic(
            &format!("llvm.{sign}mul.with.overflow.{tt}"),
            rt.clone(),
            &[arg(tt.clone(), a.clone()), arg(tt, b.clone())],
        );
        let v = self.extract(&rt, &x, 0);
        let flag = self.extract(&rt, &x, 1);
        (v, flag)
    }
    /// Rounds half away from zero.
    fn round(&mut self, t: Ty, x: &Value) -> Value {
        let tt = ty(t);
        let suffix = format!("f{}", size(t) * 8);
        self.intrinsic(
            &format!("llvm.round.{suffix}"),
            tt.clone(),
            &[arg(tt, x.clone())],
        )
    }
    /// Lowers a scalar instruction; false if `inst` is not one.
    fn scalar_inst(&mut self, inst: &Inst) -> Result<bool> {
        match *inst {
            Inst::Unary {
                result,
                op,
                operand,
                fail,
            } => {
                let t = self.vty(operand);
                let lt = ty(t);
                let x = self.numeric(operand);
                let r = match op {
                    UnaryOp::Not => self.bin(Binary::Xor, &lt, &x, &int(1)),
                    UnaryOp::BitNot => self.bin(Binary::Xor, &lt, &x, &int(-1)),
                    UnaryOp::Neg if t.is_float() => self.emit(Operation::FNeg(&lt, &x)),
                    UnaryOp::Neg => {
                        let (v, flag) = self.overflow(t, ArithOp::Sub, &int(0), &x);
                        self.fail_if(&flag, fail, 0)?;
                        v
                    }
                };
                self.put(result, &r);
            }
            Inst::Binary {
                result,
                op,
                left,
                right,
                fail,
            } => {
                let t = self.vty(left);
                let a = self.numeric(left);
                let x = self.binary(t, op, &a, right, fail)?;
                self.put(result, &x);
            }
            Inst::Compare {
                result,
                op,
                left,
                right,
            } => {
                let t = self.vty(left);
                let a = self.numeric(left);
                let b = self.numeric(right);
                let signed = t.int().is_some_and(|x| x.0);
                let pred = match (t.is_float(), op) {
                    (true, CompareOp::Eq) => Predicate::OEq,
                    (true, CompareOp::Ne) => Predicate::UNe,
                    (true, CompareOp::Lt) => Predicate::OLt,
                    (true, CompareOp::Le) => Predicate::OLe,
                    (true, CompareOp::Gt) => Predicate::OGt,
                    (true, CompareOp::Ge) => Predicate::OGe,
                    (false, CompareOp::Eq) => Predicate::Eq,
                    (false, CompareOp::Ne) => Predicate::Ne,
                    (false, CompareOp::Lt) if signed => Predicate::Slt,
                    (false, CompareOp::Le) if signed => Predicate::Sle,
                    (false, CompareOp::Gt) if signed => Predicate::Sgt,
                    (false, CompareOp::Ge) if signed => Predicate::Sge,
                    (false, CompareOp::Lt) => Predicate::Ult,
                    (false, CompareOp::Le) => Predicate::Ule,
                    (false, CompareOp::Gt) => Predicate::Ugt,
                    (false, CompareOp::Ge) => Predicate::Uge,
                };
                let x = self.cmp(pred, &ty(t), &a, &b);
                let x = self.zext(&Type::I1, &x, &Type::I8);
                self.put(result, &x);
            }
            Inst::IntArith {
                result,
                flag,
                op,
                mode,
                left,
                right,
            } => {
                let t = self.vty(left);
                let a = self.numeric(left);
                let b = self.numeric(right);
                let (r, over) = self.arith(t, op, mode, &a, &b);
                self.put(result, &r);
                if let Some(flag) = flag {
                    let over = self.zext(&Type::I1, &over, &Type::I8);
                    self.put(flag, &over);
                }
            }
            Inst::Convert {
                result,
                flag,
                operand,
                mode,
            } => self.convert(result, flag, operand, mode),
            Inst::ScalarUnary {
                result,
                op,
                operand,
            } => {
                let t = self.vty(operand);
                let x = self.numeric(operand);
                let x = self.scalar_unary(t, op, &x);
                self.put(result, &x);
            }
            Inst::MulAdd {
                result,
                left,
                right,
                addend,
            } => {
                self.scalar_fma(result, left, right, addend);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    fn overflow(&mut self, t: Ty, op: ArithOp, a: &Value, b: &Value) -> (Value, Value) {
        let tt = ty(t);
        if op == ArithOp::Add && !t.int().unwrap().0 {
            // Keep the value and its overflow condition scalar. A PHI of the
            // intrinsic's aggregate can hide end = index + width from the late
            // constraint pass, even on the edge where overflow was ruled out.
            // Wrapping add is defined on both paths, including checked_add's
            // observable wrapped result. No no-wrap promise is needed here.
            let value = self.bin(Binary::Add, &tt, a, b);
            let flag = self.cmp(Predicate::Ult, &tt, &value, a);
            return (value, flag);
        }
        if op == ArithOp::Sub && !t.int().unwrap().0 {
            let value = self.bin(Binary::Sub, &tt, a, b);
            let flag = self.cmp(Predicate::Ult, &tt, a, b);
            return (value, flag);
        }
        if op == ArithOp::Mul {
            return self.checked_mul(t, a, b);
        }
        let op = match op {
            ArithOp::Add => "add",
            ArithOp::Sub => "sub",
            ArithOp::Mul | ArithOp::Div => unreachable!(
                "checked multiplication and division return before this add/subtract match"
            ),
        };
        let sign = if t.int().unwrap().0 { "s" } else { "u" };
        let rt = Type::structure([tt.clone(), Type::I1]);
        let x = self.intrinsic(
            &format!("llvm.{sign}{op}.with.overflow.{tt}"),
            rt.clone(),
            &[arg(tt.clone(), a.clone()), arg(tt, b.clone())],
        );
        let v = self.extract(&rt, &x, 0);
        let flag = self.extract(&rt, &x, 1);
        (v, flag)
    }
    fn div_overflow(&mut self, t: Ty, a: &Value, b: &Value) -> Value {
        let tt = ty(t);
        let zero = self.cmp(Predicate::Eq, &tt, b, &int(0));
        if !t.int().unwrap().0 {
            return zero;
        }
        let min = 1u64 << (size(t) * 8 - 1);
        let x = self.cmp(Predicate::Eq, &tt, a, &int(min));
        let y = self.cmp(Predicate::Eq, &tt, b, &int(-1));
        let over = self.bin(Binary::And, &Type::I1, &x, &y);
        self.bin(Binary::Or, &Type::I1, &zero, &over)
    }
    fn arith(
        &mut self,
        t: Ty,
        op: ArithOp,
        mode: ArithMode,
        a: &Value,
        b: &Value,
    ) -> (Value, Value) {
        let tt = ty(t);
        if op == ArithOp::Div {
            let over = self.div_overflow(t, a, b);
            let safe = self.select(&tt, &over, &int(1), b);
            let div = if t.int().unwrap().0 {
                Binary::SDiv
            } else {
                Binary::UDiv
            };
            let x = self.bin(div, &tt, a, &safe);
            let x = self.select(&tt, &over, &int(0), &x);
            return (x, over);
        }
        let binary = match op {
            ArithOp::Add => Binary::Add,
            ArithOp::Sub => Binary::Sub,
            ArithOp::Mul => Binary::Mul,
            _ => unreachable!(
                "division and shifts are lowered before wrapping integer arithmetic selection"
            ),
        };
        match mode {
            ArithMode::Checked => self.overflow(t, op, a, b),
            ArithMode::Wrapping => (self.bin(binary, &tt, a, b), FALSE),
            ArithMode::Saturating => {
                let (x, over) = self.overflow(t, op, a, b);
                let (signed, w) = t.int().unwrap();
                let limit = if !signed {
                    if op == ArithOp::Sub { int(0) } else { int(-1) }
                } else {
                    let negative = if op == ArithOp::Mul {
                        let n = self.bin(Binary::Xor, &tt, a, b);
                        self.cmp(Predicate::Slt, &tt, &n, &int(0))
                    } else {
                        self.cmp(Predicate::Slt, &tt, a, &int(0))
                    };
                    self.select(
                        &tt,
                        &negative,
                        &int(1u64 << (w - 1)),
                        &int((1u64 << (w - 1)) - 1),
                    )
                };
                (self.select(&tt, &over, &limit, &x), over)
            }
        }
    }
    /// The low and high words of the full unsigned 64 by 64 product.
    fn unsigned_product_halves(&mut self, a: &Value, b: &Value) -> [Value; 2] {
        let wide = Type::Int(128);
        let a = self.zext(&Type::I64, a, &wide);
        let b = self.zext(&Type::I64, b, &wide);
        let product = self.bin(Binary::Mul, &wide, &a, &b);
        let low = self.cast(Cast::Trunc, &wide, &product, &Type::I64);
        let high = self.bin(Binary::LShr, &wide, &product, &int(64));
        let high = self.cast(Cast::Trunc, &wide, &high, &Type::I64);
        [low, high]
    }

    fn binary(
        &mut self,
        t: Ty,
        op: BinaryOp,
        a: &Value,
        right: ValueId,
        fail: Option<BlockId>,
    ) -> Result<Value> {
        let b = &self.numeric(right);
        let tt = ty(t);
        if t.is_float() {
            let binary = match op {
                BinaryOp::Add => Some(Binary::FAdd),
                BinaryOp::Sub => Some(Binary::FSub),
                BinaryOp::Mul => Some(Binary::FMul),
                BinaryOp::Div => Some(Binary::FDiv),
                _ => None,
            };
            if let Some(binary) = binary {
                return Ok(self.bin(binary, &tt, a, b));
            }
            let name = match op {
                BinaryOp::Min | BinaryOp::MinNumber => "minimum",
                BinaryOp::Max | BinaryOp::MaxNumber => "maximum",
                _ => unreachable!(
                    "this arm handles only floating-point minimum and maximum intrinsics"
                ),
            };
            let ordered = self.intrinsic(
                &format!("llvm.{name}.{}", if size(t) == 4 { "f32" } else { "f64" }),
                tt.clone(),
                &[arg(tt.clone(), a.clone()), arg(tt.clone(), b.clone())],
            );
            if matches!(op, BinaryOp::MinNumber | BinaryOp::MaxNumber) {
                // Retain the existing engine's signed-zero behavior. Its minimumNumber
                // intrinsic had a +0/-0 lowering defect at O0 on x86-64.
                let left_nan = self.cmp(Predicate::Uno, &tt, a, a);
                let right_nan = self.cmp(Predicate::Uno, &tt, b, b);
                let number = self.select(&tt, &right_nan, a, &ordered);
                return Ok(self.select(&tt, &left_nan, b, &number));
            }
            return Ok(ordered);
        }
        let (signed, w) = t.int().unwrap_or((false, (size(t) * 8) as u32));
        let safe = failure::constant_safe(op, t, self.constant(right));
        Ok(match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                let op = match op {
                    BinaryOp::Add => ArithOp::Add,
                    BinaryOp::Sub => ArithOp::Sub,
                    _ => ArithOp::Mul,
                };
                let (x, flag) = self.overflow(t, op, a, b);
                self.fail_if(&flag, fail, 0)?;
                x
            }
            BinaryOp::Rem => {
                if !safe {
                    let zero = self.cmp(Predicate::Eq, &tt, b, &int(0));
                    self.fail_if(&zero, fail, 2)?;
                }
                let safe = if signed {
                    let minus_one = self.cmp(Predicate::Eq, &tt, b, &int(-1));
                    self.select(&tt, &minus_one, &int(1), b)
                } else {
                    b.clone()
                };
                let rem = if signed { Binary::SRem } else { Binary::URem };
                self.bin(rem, &tt, a, &safe)
            }
            BinaryOp::Div => {
                if !safe {
                    let zero = self.cmp(Predicate::Eq, &tt, b, &int(0));
                    self.fail_if(&zero, fail, 2)?;
                    if signed {
                        let over = self.div_overflow(t, a, b);
                        self.fail_if(&over, fail, 0)?;
                    }
                }
                let div = if signed { Binary::SDiv } else { Binary::UDiv };
                self.bin(div, &tt, a, b)
            }
            BinaryOp::Shl | BinaryOp::Shr => {
                if !safe {
                    let outside = self.cmp(Predicate::Uge, &tt, b, &int(w));
                    self.fail_if(&outside, fail, 0)?;
                }
                let shift = if op == BinaryOp::Shl {
                    Binary::Shl
                } else if signed {
                    Binary::AShr
                } else {
                    Binary::LShr
                };
                self.bin(shift, &tt, a, b)
            }
            BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                let bit = match op {
                    BinaryOp::BitAnd => Binary::And,
                    BinaryOp::BitOr => Binary::Or,
                    _ => Binary::Xor,
                };
                self.bin(bit, &tt, a, b)
            }
            BinaryOp::MulHigh => {
                let [_, high] = self.unsigned_product_halves(a, b);
                high
            }
            BinaryOp::Rotl => self.intrinsic(
                &format!("llvm.fshl.{tt}"),
                tt.clone(),
                &[
                    arg(tt.clone(), a.clone()),
                    arg(tt.clone(), a.clone()),
                    arg(tt.clone(), b.clone()),
                ],
            ),
            BinaryOp::Min | BinaryOp::Max => {
                let predicate = match (op == BinaryOp::Min, signed) {
                    (true, true) => Predicate::Slt,
                    (true, false) => Predicate::Ult,
                    (false, true) => Predicate::Sgt,
                    (false, false) => Predicate::Ugt,
                };
                let cmp = self.cmp(predicate, &tt, a, b);
                self.select(&tt, &cmp, a, b)
            }
            _ => unreachable!(
                "the remaining dispatch handles only integer min and max after other operations return"
            ),
        })
    }
    fn canonical(&mut self, t: Ty, x: &Value) -> Value {
        if !t.is_float() {
            return x.clone();
        }
        let lt = ty(t);
        let nan = self.cmp(Predicate::Uno, &lt, x, x);
        let bits = if size(t) == 4 {
            2143289344
        } else {
            9221120237041090560
        };
        let quiet = Value::Bitcast {
            from: bits_ty(t),
            bits,
            to: lt.clone(),
        };
        self.select(&lt, &nan, &quiet, x)
    }

    fn scalar_fma(&mut self, result: ValueId, left: ValueId, right: ValueId, addend: ValueId) {
        let t = self.vty(left);
        let lt = ty(t);
        let a = self.numeric(left);
        let b = self.numeric(right);
        let c = self.numeric(addend);
        let name = if size(t) == 4 {
            "llvm.fma.f32"
        } else {
            "llvm.fma.f64"
        };
        let value = self.fma(name, lt, [a, b, c]);
        self.put(result, &value);
    }
    /// A fused multiply-add through the intrinsic `name`.
    fn fma(&mut self, name: &str, lt: Type, [a, b, c]: [Value; 3]) -> Value {
        self.intrinsic(
            name,
            lt.clone(),
            &[arg(lt.clone(), a), arg(lt.clone(), b), arg(lt, c)],
        )
    }
    fn scalar_unary(&mut self, t: Ty, op: ScalarUnaryOp, x: &Value) -> Value {
        let name = match op {
            ScalarUnaryOp::Sqrt => "sqrt",
            ScalarUnaryOp::Floor => "floor",
            ScalarUnaryOp::Ceil => "ceil",
            ScalarUnaryOp::Trunc => "trunc",
            ScalarUnaryOp::Round => "round",
            ScalarUnaryOp::RoundEven => "roundeven",
            ScalarUnaryOp::Abs => "fabs",
            ScalarUnaryOp::LeadingZeros => "ctlz",
            ScalarUnaryOp::TrailingZeros => "cttz",
            ScalarUnaryOp::CountOnes => "ctpop",
            ScalarUnaryOp::SwapBytes => "bswap",
            ScalarUnaryOp::ReverseBits => "bitreverse",
        };
        if op == ScalarUnaryOp::SwapBytes && size(t) == 1 {
            return x.clone();
        }
        if op == ScalarUnaryOp::Round {
            return self.round(t, x);
        }
        let tt = ty(t);
        let suffix = if t.is_float() {
            format!("f{}", size(t) * 8)
        } else {
            tt.to_string()
        };
        let mut args = vec![arg(tt.clone(), x.clone())];
        if matches!(
            op,
            ScalarUnaryOp::LeadingZeros | ScalarUnaryOp::TrailingZeros
        ) {
            args.push(arg(Type::I1, FALSE));
        }
        self.intrinsic(&format!("llvm.{name}.{suffix}"), tt, &args)
    }
    fn convert(
        &mut self,
        result: ValueId,
        flag: Option<ValueId>,
        operand: ValueId,
        mode: ConvertMode,
    ) {
        let from = self.vty(operand);
        let to = self.vty(result);
        let x = self.numeric(operand);
        let x = if mode == ConvertMode::Reinterpret {
            self.canonical(from, &x)
        } else {
            x
        };
        let ft = ty(from);
        let tt = ty(to);
        let signed = from.int().is_some_and(|x| x.0);
        let r = match mode {
            ConvertMode::Reinterpret => {
                if from == to {
                    x.clone()
                } else if matches!(from, Ty::Ptr(_)) {
                    self.cast(Cast::PtrToInt, &ft, &x, &tt)
                } else if matches!(to, Ty::Ptr(_)) {
                    self.cast(Cast::IntToPtr, &ft, &x, &tt)
                } else {
                    self.cast(Cast::Bitcast, &ft, &x, &tt)
                }
            }
            ConvertMode::PtrToInt => self.cast(Cast::PtrToInt, &ft, &x, &tt),
            ConvertMode::Widen => {
                if size(from) == size(to) {
                    x.clone()
                } else {
                    let op = if signed { Cast::SExt } else { Cast::ZExt };
                    self.cast(op, &ft, &x, &tt)
                }
            }
            ConvertMode::Truncate => {
                if size(from) == size(to) {
                    x.clone()
                } else {
                    self.cast(Cast::Trunc, &ft, &x, &tt)
                }
            }
            ConvertMode::IntToFloat => {
                let op = if signed { Cast::SIToFP } else { Cast::UIToFP };
                self.cast(op, &ft, &x, &tt)
            }
            ConvertMode::FloatResize => {
                if from == to {
                    x.clone()
                } else {
                    let op = if size(from) < size(to) {
                        Cast::FPExt
                    } else {
                        Cast::FPTrunc
                    };
                    self.cast(op, &ft, &x, &tt)
                }
            }
            ConvertMode::TryNarrow if to == Ty::Scalar(Scalar::Char) => {
                // A Unicode scalar value, else 0: no invalid char exists.
                let i32 = Type::I32;
                let a = self.cmp(Predicate::Ult, &i32, &x, &int(55296));
                let b = self.cmp(Predicate::Uge, &i32, &x, &int(57344));
                let c = self.cmp(Predicate::Ule, &i32, &x, &int(1114111));
                let high = self.bin(Binary::And, &Type::I1, &b, &c);
                let ok = self.bin(Binary::Or, &Type::I1, &a, &high);
                let status = self.zext(&Type::I1, &ok, &Type::I8);
                self.put(flag.unwrap(), &status);
                self.select(&i32, &ok, &x, &int(0))
            }
            ConvertMode::TryNarrow => self.try_narrow(from, to, &x, flag.unwrap()),
            ConvertMode::FloatToInt => {
                let (sign, w) = to.int().unwrap();
                let low = if sign {
                    -(2f64).powi(w as i32 - 1)
                } else {
                    0.0
                };
                let high = (2f64).powi(w as i32 - i32::from(sign));
                let single = size(from) == 4;
                // The range check reads x itself, so no trunc (a libm call on baseline
                // x86-64): trunc(x) < high iff x < high, and trunc(x) >= low iff
                // x > low - 1, which is x >= low where low - 1 is not representable.
                let (below, strict) = float_to_int_floor(low, single);
                let constant = |f: f64| {
                    if single {
                        Value::Bitcast {
                            from: Type::I32,
                            bits: u64::from((f as f32).to_bits()),
                            to: Type::Float,
                        }
                    } else {
                        Value::Bitcast {
                            from: Type::I64,
                            bits: f.to_bits(),
                            to: Type::Double,
                        }
                    }
                };
                let at_least = if strict {
                    Predicate::OGt
                } else {
                    Predicate::OGe
                };
                let a = self.cmp(at_least, &ft, &x, &constant(below));
                let b = self.cmp(Predicate::OLt, &ft, &x, &constant(high));
                let ok = self.bin(Binary::And, &Type::I1, &a, &b);
                let safe = self.select(&ft, &ok, &x, &constant(0.0));
                let op = if sign { Cast::FPToSI } else { Cast::FPToUI };
                let r = self.cast(op, &ft, &safe, &tt);
                let nan = self.cmp(Predicate::Uno, &ft, &x, &x);
                let bad = self.select(&Type::I8, &nan, &int(1), &int(2));
                let status = self.select(&Type::I8, &ok, &int(0), &bad);
                self.put(flag.unwrap(), &status);
                r
            }
        };
        self.put(result, &r);
    }
}

impl Scalars for FunctionEmitter<'_> {
    fn vty(&self, v: ValueId) -> Ty {
        self.body.values[v.index()]
    }
    // Moves and numerical operations preserve arbitrary NaN representations.
    // Reinterpret from a float is the sole bit observer (FORM #97).
    fn numeric(&mut self, v: ValueId) -> Value {
        if let Some(Some(x)) = self.literals.get(v.index()) {
            return x.clone();
        }
        if self.value_slots.get(v.index()).copied().unwrap_or(true) {
            self.load(&ty(self.vty(v)), &Local::Value(v.index()).into(), 0)
        } else {
            Local::Value(v.index()).into()
        }
    }
    fn put(&mut self, v: ValueId, x: &Value) {
        let t = ty(self.vty(v));
        if self.value_slots.get(v.index()).copied().unwrap_or(true) {
            self.store(&t, x, &Local::Value(v.index()).into(), 0);
        } else {
            self.copy(Local::Value(v.index()), &t, x);
        }
    }
    fn fail_if(&mut self, flag: &Value, fail: Option<BlockId>, cause: u8) -> Result<()> {
        self.branch_failure(flag, fail, Some(cause));
        Ok(())
    }
    fn constant(&self, v: ValueId) -> Option<u64> {
        self.constants[v.index()]
    }
}
