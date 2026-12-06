//! The shared scalar lowering's hooks on a D or F function (`Scalars`).

use super::*;

impl Scalars for Dfn<'_, '_> {
    fn vty(&self, v: ValueId) -> Ty {
        self.body.values[v.index()]
    }
    fn numeric(&mut self, v: ValueId) -> Value {
        let t = ty(self.vty(v));
        self.load(&t, &Local::Value(v.index()).into(), 0)
    }
    fn put(&mut self, v: ValueId, x: &Value) {
        let t = ty(self.vty(v));
        self.store(&t, x, &Local::Value(v.index()).into(), 0);
    }
    fn fail_if(&mut self, flag: &Value, fail: Option<BlockId>, cause: u8) -> Result<()> {
        self.branch_failure(flag, fail, Some(cause));
        Ok(())
    }
    fn constant(&self, v: ValueId) -> Option<u64> {
        self.input.failures.constants[self.f.index()][v.index()]
    }

    // W10: no i128 and no libcall on wasm32.
    fn try_narrow(&mut self, from: Ty, to: Ty, x: &Value, flag: ValueId) -> Value {
        let ft = ty(from);
        let (fs, fw) = from.int().unwrap();
        let (ts, tw) = to.int().unwrap();
        let range = |signed: bool, w: u32| -> (i128, i128) {
            if signed {
                (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
            } else {
                (0, (1i128 << w) - 1)
            }
        };
        let (flo, fhi) = range(fs, fw);
        let (tlo, thi) = range(ts, tw);
        let (ge, le) = if fs {
            (Predicate::Sge, Predicate::Sle)
        } else {
            (Predicate::Uge, Predicate::Ule)
        };
        let mut ok: Value = true.into();
        if tlo > flo {
            let a = self.cmp(ge, &ft, x, &int(tlo));
            ok = self.bin(Binary::And, &Type::I1, &ok, &a);
        }
        if thi < fhi {
            let b = self.cmp(le, &ft, x, &int(thi));
            ok = self.bin(Binary::And, &Type::I1, &ok, &b);
        }
        let status = self.zext(&Type::I1, &ok, &Type::I8);
        self.put(flag, &status);
        let tt = ty(to);
        if tw < fw {
            self.cast(Cast::Trunc, &ft, x, &tt)
        } else if tw > fw {
            let op = if fs { Cast::SExt } else { Cast::ZExt };
            self.cast(op, &ft, x, &tt)
        } else {
            x.clone()
        }
    }
    fn checked_mul(&mut self, t: Ty, a: &Value, b: &Value) -> (Value, Value) {
        let (signed, w) = t.int().unwrap();
        let tt = ty(t);
        if w == 64 {
            let low = self.bin(Binary::Mul, &tt, a, b);
            let entry = if signed {
                "hirsel_rt_mulhi_s64"
            } else {
                "hirsel_rt_mulhi_u64"
            };
            let high = self
                .code
                .rt(entry, &[(a.clone(), Type::I64), (b.clone(), Type::I64)])
                .unwrap();
            let flag = if signed {
                let sign = self.bin(Binary::AShr, &tt, &low, &int(63));
                self.cmp(Predicate::Ne, &tt, &high, &sign)
            } else {
                self.cmp(Predicate::Ne, &tt, &high, &int(0))
            };
            return (low, flag);
        }
        // Both operands fit in 32 bits, so their i64 product is exact.
        let ext = if signed { Cast::SExt } else { Cast::ZExt };
        let wa = self.cast(ext, &tt, a, &Type::I64);
        let wb = self.cast(ext, &tt, b, &Type::I64);
        let product = self.bin(Binary::Mul, &Type::I64, &wa, &wb);
        let low = self.cast(Cast::Trunc, &Type::I64, &product, &tt);
        let back = self.cast(ext, &tt, &low, &Type::I64);
        let flag = self.cmp(Predicate::Ne, &Type::I64, &back, &product);
        (low, flag)
    }
    fn unsigned_product_halves(&mut self, a: &Value, b: &Value) -> [Value; 2] {
        let low = self.bin(Binary::Mul, &Type::I64, a, b);
        let high = self
            .code
            .rt(
                "hirsel_rt_mulhi_u64",
                &[(a.clone(), Type::I64), (b.clone(), Type::I64)],
            )
            .unwrap();
        [low, high]
    }
    fn fma(&mut self, name: &str, lt: Type, [a, b, c]: [Value; 3]) -> Value {
        let entry = if name.ends_with("f32") {
            "hirsel_rt_fma_f32"
        } else {
            "hirsel_rt_fma_f64"
        };
        self.code
            .rt(entry, &[(a, lt.clone()), (b, lt.clone()), (c, lt)])
            .unwrap()
    }
    /// Half away from zero: `trunc(x)`, one further from zero when the dropped
    /// fraction is at least a half.
    fn round(&mut self, t: Ty, x: &Value) -> Value {
        let lt = ty(t);
        let suffix = if size(t) == 4 { "f32" } else { "f64" };
        let float = |f: f64| {
            if size(t) == 4 {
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
        let whole = self.intrinsic(
            &format!("llvm.trunc.{suffix}"),
            lt.clone(),
            &[arg(lt.clone(), x.clone())],
        );
        let fraction = self.bin(Binary::FSub, &lt, x, &whole);
        let fraction = self.intrinsic(
            &format!("llvm.fabs.{suffix}"),
            lt.clone(),
            &[arg(lt.clone(), fraction)],
        );
        let half = self.cmp(Predicate::OGe, &lt, &fraction, &float(0.5));
        let one = self.intrinsic(
            &format!("llvm.copysign.{suffix}"),
            lt.clone(),
            &[arg(lt.clone(), float(1.0)), arg(lt.clone(), x.clone())],
        );
        let away = self.bin(Binary::FAdd, &lt, &whole, &one);
        self.select(&lt, &half, &away, &whole)
    }
}
