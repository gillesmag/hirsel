//! Integer bounds are mathematical integers. A wrapping operation that crosses
//! the type boundary loses its interval. A failing operation narrows only its
//! successful result.
use crate::{BinaryOp, CompareOp, Ty};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub fn of(ty: Ty) -> Option<Self> {
        let (signed, width) = ty.int()?;
        let end = 1i128 << (width - u32::from(signed));
        Some(Self {
            lo: if signed { -end } else { 0 },
            hi: end - 1,
        })
    }

    pub fn literal(bits: u64, ty: Ty) -> Option<Self> {
        let range = Self::of(ty)?;
        let modulus = range.hi - range.lo + 1;
        let raw = i128::from(bits) % modulus;
        let n = if raw > range.hi { raw - modulus } else { raw };
        Some(Self { lo: n, hi: n })
    }

    pub fn contains(self, r: Self) -> bool {
        self.lo <= r.lo && self.hi >= r.hi
    }

    pub fn join(self, r: Self) -> Self {
        Self {
            lo: self.lo.min(r.lo),
            hi: self.hi.max(r.hi),
        }
    }

    pub fn intersect(self, r: Self) -> Option<Self> {
        let result = Self {
            lo: self.lo.max(r.lo),
            hi: self.hi.min(r.hi),
        };
        (result.lo <= result.hi).then_some(result)
    }

    pub fn widen(self, r: Self, ty: Self) -> Self {
        Self {
            lo: if r.lo < self.lo { ty.lo } else { self.lo },
            hi: if r.hi > self.hi { ty.hi } else { self.hi },
        }
    }

    pub fn implies(self, op: CompareOp, rhs: Self) -> bool {
        match op {
            CompareOp::Lt => self.hi < rhs.lo,
            CompareOp::Le => self.hi <= rhs.lo,
            CompareOp::Gt => rhs.implies(CompareOp::Lt, self),
            CompareOp::Ge => rhs.implies(CompareOp::Le, self),
            CompareOp::Eq => self.lo == self.hi && self == rhs,
            CompareOp::Ne => self.hi < rhs.lo || rhs.hi < self.lo,
        }
    }

    pub fn binary(self, op: BinaryOp, rhs: Self) -> Option<Self> {
        let (a, b, c, d) = (self.lo, self.hi, rhs.lo, rhs.hi);
        let (lo, hi) = match op {
            BinaryOp::Add => (a + c, b + d),
            BinaryOp::Sub => (a - d, b - c),
            BinaryOp::Mul => {
                let products = [
                    a.checked_mul(c)?,
                    a.checked_mul(d)?,
                    b.checked_mul(c)?,
                    b.checked_mul(d)?,
                ];
                (*products.iter().min()?, *products.iter().max()?)
            }
            BinaryOp::Div if c > 0 => (
                a / if a < 0 { c } else { d },
                b / if b >= 0 { c } else { d },
            ),
            BinaryOp::Shr if c == d && (0..64).contains(&c) => (a >> c, b >> c),
            BinaryOp::Shl if c == d && (0..64).contains(&c) => {
                (a.checked_mul(1i128 << c)?, b.checked_mul(1i128 << c)?)
            }
            BinaryOp::Rem if c == d && c != 0 => {
                let bound = c.abs() - 1;
                (a.min(0).max(-bound), b.max(0).min(bound))
            }
            BinaryOp::BitAnd if c >= 0 => (0, d),
            BinaryOp::BitAnd if a >= 0 => (0, b),
            BinaryOp::Min | BinaryOp::MinNumber => (a.min(c), b.min(d)),
            BinaryOp::Max | BinaryOp::MaxNumber => (a.max(c), b.max(d)),
            _ => return None,
        };
        Some(Self { lo, hi })
    }
}

/// The planner's decision that a checked `op` on `ty` operands in `a` and `b`
/// never fails, so it may run wrapping. `ordered` says whether the state proves
/// left >= right, which keeps an unsigned subtraction at or above zero.
pub fn unchecked(
    ty: Ty,
    op: BinaryOp,
    a: Option<Interval>,
    b: Option<Interval>,
    ordered: impl FnOnce() -> bool,
) -> bool {
    let Some(range) = Interval::of(ty) else {
        return false;
    };
    a.zip(b)
        .and_then(|(a, b)| a.binary(op, b))
        .is_some_and(|r| range.contains(r))
        || (op == BinaryOp::Sub && range.lo == 0 && ordered())
}

impl std::fmt::Display for Interval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}, {}]", self.lo, self.hi)
    }
}

pub(super) fn invert(op: CompareOp) -> CompareOp {
    match op {
        CompareOp::Lt => CompareOp::Ge,
        CompareOp::Le => CompareOp::Gt,
        CompareOp::Gt => CompareOp::Le,
        CompareOp::Ge => CompareOp::Lt,
        CompareOp::Eq => CompareOp::Ne,
        CompareOp::Ne => CompareOp::Eq,
    }
}
