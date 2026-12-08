use super::*;

/// A `const`: its bits fit its type, a NaN is the canonical one, and a pointer
/// constant is null (no integer becomes a pointer).
pub(super) fn constant(c: &mut Ctx, result: ValueId, bits: u64) -> R {
    c.def(result)?;
    let fits = match c.ty(result)? {
        Ty::Scalar(Scalar::Bool) => bits <= 1,
        Ty::Scalar(Scalar::Char) => u32::try_from(bits).ok().and_then(char::from_u32).is_some(),
        Ty::Scalar(Scalar::F32) => bits <= u64::from(u32::MAX),
        Ty::Vector(_) => false,
        t => t.int().is_none_or(|(_, w)| w == 64 || bits >> w == 0),
    };
    need(fits, || {
        format!("const v{} does not fit its type", result.0)
    })?;
    // No integer becomes a pointer: the only `ptr` constant is null.
    need(!matches!(c.ty(result)?, Ty::Ptr(_)) || bits == 0, || {
        format!("v{}: a pointer constant is null", result.0)
    })?;
    // One spelling per constant, whatever NaN the producer's host computed (#97).
    let other_nan = match c.ty(result)? {
        Ty::Scalar(Scalar::F32) => f32::from_bits(bits as u32).is_nan() && bits != 0x7fc0_0000,
        Ty::Scalar(Scalar::F64) => f64::from_bits(bits).is_nan() && bits != 0x7ff8_0000_0000_0000,
        _ => false,
    };
    need(!other_nan, || {
        format!("const v{} is a NaN other than the canonical one", result.0)
    })
}
