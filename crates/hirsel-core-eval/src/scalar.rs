use super::{Host, Machine, fit, int, mask, width};
use hirsel_core_ir::{BinaryOp, CompareOp, Scalar, Ty};
use std::cmp::Ordering;

pub(super) fn mul_high(a: u64, b: u64) -> u64 {
    ((u128::from(a) * u128::from(b)) >> 64) as u64
}

/// Checked integer semantics: None where the operation fails.
pub fn int_binary(t: Ty, op: BinaryOp, a: u64, c: u64) -> Option<u64> {
    let (x, y) = (int(t, a), int(t, c));
    let w = width(t);
    match op {
        BinaryOp::Add => fit(t, x + y),
        BinaryOp::Sub => fit(t, x - y),
        BinaryOp::Mul => fit(t, x.checked_mul(y)?),
        BinaryOp::Div => fit(t, x.checked_div(y)?),
        BinaryOp::Rem => (y != 0).then(|| mask(t, (x % y) as u64)),
        BinaryOp::Shl | BinaryOp::Shr if !(0..i128::from(w)).contains(&y) => None,
        BinaryOp::Shl => Some(mask(t, a << y)),
        BinaryOp::Shr => Some(mask(t, (x >> y) as u64)),
        BinaryOp::BitAnd => Some(a & c),
        BinaryOp::BitOr => Some(a | c),
        BinaryOp::BitXor => Some(a ^ c),
        BinaryOp::MulHigh => Some(mul_high(a, c)),
        BinaryOp::Rotl => {
            let (x, n) = (mask(t, a), mask(t, c) % u64::from(w));
            Some(mask(t, x << n | x.checked_shr(w - n as u32).unwrap_or(0)))
        }
        BinaryOp::Min => Some(if x <= y { a } else { c }),
        BinaryOp::Max => Some(if x >= y { a } else { c }),
        BinaryOp::MinNumber | BinaryOp::MaxNumber => unreachable!("float only"),
    }
}

pub(super) fn float_binary(t: Ty, op: BinaryOp, a: u64, b: u64) -> u64 {
    if is_f32(t) {
        bits32(binary32(
            op,
            f32::from_bits(a as u32),
            f32::from_bits(b as u32),
        ))
    } else {
        bits(t, binary64(op, f64::from_bits(a), f64::from_bits(b)))
    }
}

macro_rules! float_binary_at_width {
    ($name:ident, $float:ident) => {
        fn $name(op: BinaryOp, x: $float, y: $float) -> $float {
            // IEEE 754-2019 minimum and minimumNumber order -0 before +0.
            let minimum = |a: $float, b: $float, propagate: bool| {
                if a.is_nan() || b.is_nan() {
                    if propagate {
                        $float::NAN
                    } else if a.is_nan() {
                        b
                    } else {
                        a
                    }
                } else if a == b {
                    if a.is_sign_negative() { a } else { b }
                } else {
                    a.min(b)
                }
            };
            match op {
                BinaryOp::Add => x + y,
                BinaryOp::Sub => x - y,
                BinaryOp::Mul => x * y,
                BinaryOp::Div => x / y,
                BinaryOp::Min | BinaryOp::MinNumber => minimum(x, y, op == BinaryOp::Min),
                BinaryOp::Max | BinaryOp::MaxNumber => -minimum(-x, -y, op == BinaryOp::Max),
                _ => unreachable!("integer only"),
            }
        }
    };
}

float_binary_at_width!(binary32, f32);
float_binary_at_width!(binary64, f64);

pub(super) fn float_sqrt(t: Ty, x: u64) -> u64 {
    if is_f32(t) {
        bits32(f32::from_bits(x as u32).sqrt())
    } else {
        bits(t, f64::from_bits(x).sqrt())
    }
}

pub(super) fn float_mul_add(t: Ty, a: u64, b: u64, c: u64) -> u64 {
    if is_f32(t) {
        let f = |x| f32::from_bits(x as u32);
        bits32(f(a).mul_add(f(b), f(c)))
    } else {
        bits(
            t,
            f64::from_bits(a).mul_add(f64::from_bits(b), f64::from_bits(c)),
        )
    }
}

pub(super) fn canonical_float(t: Ty, x: u64) -> u64 {
    if is_f32(t) {
        bits32(f32::from_bits(x as u32))
    } else {
        bits(t, f64::from_bits(x))
    }
}

pub(super) fn float_neg(t: Ty, x: u64) -> u64 {
    canonical_float(t, x ^ (1 << (width(t) - 1)))
}

pub(super) fn float_abs(t: Ty, x: u64) -> u64 {
    canonical_float(t, x & !(1 << (width(t) - 1)))
}

pub(super) fn compare(op: CompareOp, ord: Option<Ordering>) -> bool {
    use Ordering::*;
    match op {
        CompareOp::Eq => ord == Some(Equal),
        CompareOp::Ne => ord != Some(Equal),
        CompareOp::Lt => ord == Some(Less),
        CompareOp::Le => matches!(ord, Some(Less | Equal)),
        CompareOp::Gt => ord == Some(Greater),
        CompareOp::Ge => matches!(ord, Some(Greater | Equal)),
    }
}

pub(super) fn float_compare(t: Ty, op: CompareOp, a: u64, b: u64) -> bool {
    compare(op, float(t, a).partial_cmp(&float(t, b)))
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn float_store_word(&mut self, t: Ty, word: u64) -> u64 {
        if let Some(k) = self.scrambled.as_mut()
            && float(t, word).is_nan()
        {
            let word = scrambled(t, *k);
            *k += 1;
            word
        } else {
            canonical_float(t, word)
        }
    }
}

pub(super) fn is_f32(t: Ty) -> bool {
    t == Ty::Scalar(Scalar::F32)
}
pub(super) fn float(t: Ty, x: u64) -> f64 {
    if is_f32(t) {
        f64::from(f32::from_bits(x as u32))
    } else {
        f64::from_bits(x)
    }
}
/// A binary32 result as bits with the canonical NaN (SEM-2).
pub(super) fn bits32(f: f32) -> u64 {
    if f.is_nan() {
        0x7fc0_0000
    } else {
        u64::from(f.to_bits())
    }
}

/// A float result as bits, a NaN as the kind's one observable NaN (SEM-2).
pub(super) fn bits(t: Ty, f: f64) -> u64 {
    if is_f32(t) {
        bits32(f as f32)
    } else if f.is_nan() {
        0x7ff8_0000_0000_0000
    } else {
        f.to_bits()
    }
}

/// The `k`th NaN [`Nans::Scrambled`] stores: quiet, never canonical, its sign
/// alternating and its payload counting up from 1.
fn scrambled(t: Ty, k: u64) -> u64 {
    if is_f32(t) {
        0x7fc0_0000 | (k & 1) << 31 | (1 + k % ((1 << 22) - 1))
    } else {
        0x7ff8_0000_0000_0000 | (k & 1) << 63 | (1 + k % ((1 << 51) - 1))
    }
}
