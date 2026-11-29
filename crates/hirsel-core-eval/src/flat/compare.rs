//! Integer comparison and the cause of a failed integer operation.
use super::*;

/// A failed integer `Binary`'s cause.
pub(super) fn arithmetic(op: BinaryOp, right: u64) -> &'static str {
    if matches!(op, BinaryOp::Div | BinaryOp::Rem) && right == 0 {
        "Division"
    } else {
        "Overflow"
    }
}

/// `Op::Compare`'s result.
#[inline(always)]
pub(super) fn compare(op: CompareOp, signed: bool, shift: u8, a: u64, c: u64) -> bool {
    let ord = if signed {
        ((a << shift) as i64).cmp(&((c << shift) as i64))
    } else {
        a.cmp(&c)
    };
    use std::cmp::Ordering::*;
    match op {
        CompareOp::Eq => ord == Equal,
        CompareOp::Ne => ord != Equal,
        CompareOp::Lt => ord == Less,
        CompareOp::Le => ord != Greater,
        CompareOp::Gt => ord == Greater,
        CompareOp::Ge => ord != Less,
    }
}
