use super::{bits, bits32, fit, int, is_f32, mask, width};
use hirsel_core_ir::{BinaryOp, Ty};

pub(super) fn mul_high(a: u64, b: u64) -> u64 {
    ((u128::from(a) * u128::from(b)) >> 64) as u64
}

pub(super) fn int_binary(t: Ty, op: BinaryOp, a: u64, c: u64) -> Option<u64> {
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
