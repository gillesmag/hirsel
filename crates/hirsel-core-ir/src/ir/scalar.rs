use super::*;

/// How a read uses its place.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReadMode {
    /// Plain bits; the place is unchanged.
    Bits,
    /// Read the entry pointer of a checked StaticFn descriptor.
    DescriptorCode,
    /// Move out: the place is uninitialized afterwards (its owner moved).
    Take,
    /// Read the PACK-15 export entry pointer of a `Code[F]` (`Pointee::Pack(g)`) handle.
    PackEntry,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum UnaryOp {
    /// Integer negation fails on signed MIN and is refused on unsigned kinds;
    /// float negation flips the sign bit.
    Neg,
    /// Boolean not.
    Not,
    BitNot,
}

/// Scalar binary operations (LIR `BinaryOp` without the comparisons, which are
/// `CompareOp`). Integer `Add`..`Shr` fail as SEM-1 says: `Overflow` on an
/// out-of-range result, on signed `MIN / -1` and on a shift count outside
/// `0..width`; `Division` on a zero divisor. `Div` truncates toward zero and `Rem`
/// takes the dividend's sign; `MIN rem -1` is 0 and does not fail. Float forms are
/// exact IEEE.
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
    /// IEEE 754-2019 minimum/maximum/minimumNumber/maximumNumber on floats;
    /// the ordinary minimum/maximum on integers.
    Min,
    Max,
    MinNumber,
    MaxNumber,
    /// Rotates an integer left by the unsigned count modulo its width. Never fails.
    Rotl,
    /// Upper 64 bits of the exact product of two u64 operands. Never fails.
    MulHigh,
}
impl BinaryOp {
    /// Whether the op on operands of `ty` can fail and so names a failure block.
    pub fn can_fail(self, ty: Ty) -> bool {
        ty.int().is_some()
            && matches!(
                self,
                Self::Add | Self::Sub | Self::Mul | Self::Div | Self::Rem | Self::Shl | Self::Shr
            )
    }
}

/// Comparison of two scalars of one kind, or two pointers (Eq/Ne only). Floats
/// compare by IEEE: an unordered pair makes every op but `Ne` false.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CompareOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// LIR `ConvertMode`; see its documentation for each mode's exact result. A `char`
/// converts to and from `u32` only (`char.to_u32`, `char.from_u32`), by `Widen` and
/// `TryNarrow`; no other mode takes a `char`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ConvertMode {
    /// The same value at a type that holds every value of the operand; `char` to
    /// `u32` is its code point.
    Widen,
    Truncate,
    /// `flag` (bool) is true exactly when the operand is representable. `u32` to
    /// `char`: true exactly for a Unicode scalar value (0..=0xD7FF, 0xE000..=0x10FFFF),
    /// and the value is then the operand, else 0, so no invalid `char` exists.
    TryNarrow,
    /// `float.to_<int>` (SEM-2) to any integer type: the value truncated toward
    /// zero, and `flag` (u8): 0 in range, 1 NaN, 2 out of range (infinities
    /// included). The value is 0 unless the flag is 0.
    FloatToInt,
    IntToFloat,
    Reinterpret,
    FloatResize,
    /// One-way pointer-to-`u64` conversion for identity/handle/runner words (no `IntToPtr`).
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

/// Overflow behaviour of `IntArith` (LIR `ArithMode`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ArithMode {
    Wrapping,
    Saturating,
    /// The wrapped result and a bool flag, true exactly on overflow.
    Checked,
}

/// The ops `IntArith` admits (LIR used `BinaryOp` and a validator rule).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ArithOp {
    Add,
    Sub,
    Mul,
    /// Checked only (`int.checked_div`): the flag is set on a zero divisor or
    /// `MIN / -1`, and the value is then 0.
    Div,
}

/// LIR `ScalarUnaryOp`, plus `RoundEven`: IEEE 754 roundToIntegralTiesToEven
/// (`float.round_even`); `Round` rounds ties away from zero (`float.round`).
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
