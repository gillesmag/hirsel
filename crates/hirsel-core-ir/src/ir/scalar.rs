use super::*;

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReadMode {
    Bits,
    DescriptorCode,
    Take,
    PackEntry,
    LocatorAt,
    LocatorWidth,
}

impl ReadMode {
    pub const fn locator_offset(self) -> Option<u64> {
        match self {
            Self::LocatorAt => Some(16),
            Self::LocatorWidth => Some(24),
            _ => None,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum UnaryOp {
    Neg,
    Not,
    BitNot,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Shl,
    Shr,
    BitAnd,
    BitOr,
    BitXor,
    Min,
    Max,
    MinNumber,
    MaxNumber,
    Rotl,
    MulHigh,
}
impl BinaryOp {
    pub fn can_fail(self, ty: Ty) -> bool {
        ty.int().is_some()
            && matches!(
                self,
                Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Rem | Self::Shl | Self::Shr
            )
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ConvertMode {
    Widen,
    Truncate,
    TryNarrow,
    FloatToInt,
    IntToFloat,
    Reinterpret,
    FloatResize,
    PtrToInt,
}

/// The lower-bound test of `FloatToInt` on the operand itself, so a backend needs no
/// trunc: for an integer `low`, trunc(x) >= low iff x > low - 1, and where low - 1 is
/// not representable no float lies strictly between it and `low`, so iff x >= low.
/// Returns the bound and whether the test is strict. `single`: an f32 operand.
pub fn float_to_int_floor(low: f64, single: bool) -> (f64, bool) {
    let below = low - 1.0;
    if below != low && (!single || f64::from(below as f32) == below) {
        (below, true)
    } else {
        (low, false)
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ArithMode {
    Wrapping,
    Saturating,
    Checked,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ScalarUnaryOp {
    Sqrt,
    Floor,
    Ceil,
    Trunc,
    Round,
    RoundEven,
    Abs,
    LeadingZeros,
    TrailingZeros,
    CountOnes,
    SwapBytes,
    ReverseBits,
}
impl ScalarUnaryOp {
    pub const fn is_float(self) -> bool {
        matches!(
            self,
            Self::Sqrt
                | Self::Floor
                | Self::Ceil
                | Self::Trunc
                | Self::Round
                | Self::RoundEven
                | Self::Abs
        )
    }
}
