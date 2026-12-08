use super::*;

/// Indices into two consecutive packets, in result-lane order.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum LaneMap {
    Two([u8; 2]),
    Four([u8; 4]),
    Eight([u8; 8]),
    Sixteen([u8; 16]),
    ThirtyTwo([u8; 32]),
}

impl LaneMap {
    pub fn new(indices: &[u8]) -> Option<Self> {
        if indices.iter().any(|&i| usize::from(i) >= 2 * indices.len()) {
            return None;
        }
        match indices.len() {
            2 => indices.try_into().ok().map(Self::Two),
            4 => indices.try_into().ok().map(Self::Four),
            8 => indices.try_into().ok().map(Self::Eight),
            16 => indices.try_into().ok().map(Self::Sixteen),
            32 => indices.try_into().ok().map(Self::ThirtyTwo),
            _ => None,
        }
    }

    pub fn indices(&self) -> &[u8] {
        match self {
            Self::Two(a) => a,
            Self::Four(a) => a,
            Self::Eight(a) => a,
            Self::Sixteen(a) => a,
            Self::ThirtyTwo(a) => a,
        }
    }

    pub fn fits(&self, ty: super::Ty) -> bool {
        matches!(ty, super::Ty::Vector(v) if v.lanes() == self.indices().len() as u64
            && self.indices().iter().all(|&i| u64::from(i) < 2 * v.lanes()))
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SimdTernaryOp {
    FMulAdd,
    Select,
}

/// The vector value operations of SEM-11.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SimdOp {
    WrappingAdd,
    WrappingSub,
    SaturatingAdd,
    SaturatingSub,
    Eq,
    Lt,
    Splat,
    From,
    Swizzle,
    Cast,
    Any,
    Bitmask,
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    Shl,
    Shr,
    Lanes,
    WrappingMul,
    MaddI16,
    MulhiI16,
    PackSaturating,
    FNeg,
    FAbs,
    FSqrt,
    IsNan,
    IsFinite,
    Sum,
    ReduceMin,
    ReduceMax,
    ToBits,
    FromBits,
    FWiden,
    FWidenLow,
    FWidenHigh,
    FNarrow,
    FromInt,
    FAdd,
    FSub,
    FMul,
    FDiv,
    MinNumber,
    MaxNumber,
    Ne,
    Le,
    Gt,
    Ge,
    Dot,
    FNarrowPair,
}
impl SimdOp {
    pub const ALL: [Self; 50] = [
        Self::WrappingAdd,
        Self::WrappingSub,
        Self::SaturatingAdd,
        Self::SaturatingSub,
        Self::Eq,
        Self::Lt,
        Self::Splat,
        Self::From,
        Self::Swizzle,
        Self::Cast,
        Self::Any,
        Self::Bitmask,
        Self::BitAnd,
        Self::BitOr,
        Self::BitXor,
        Self::BitNot,
        Self::Shl,
        Self::Shr,
        Self::Lanes,
        Self::WrappingMul,
        Self::MaddI16,
        Self::MulhiI16,
        Self::PackSaturating,
        Self::FNeg,
        Self::FAbs,
        Self::FSqrt,
        Self::IsNan,
        Self::IsFinite,
        Self::Sum,
        Self::ReduceMin,
        Self::ReduceMax,
        Self::ToBits,
        Self::FromBits,
        Self::FWiden,
        Self::FWidenLow,
        Self::FWidenHigh,
        Self::FNarrow,
        Self::FromInt,
        Self::FAdd,
        Self::FSub,
        Self::FMul,
        Self::FDiv,
        Self::MinNumber,
        Self::MaxNumber,
        Self::Ne,
        Self::Le,
        Self::Gt,
        Self::Ge,
        Self::Dot,
        Self::FNarrowPair,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::WrappingAdd => "wrapping_add",
            Self::WrappingSub => "wrapping_sub",
            Self::SaturatingAdd => "saturating_add",
            Self::SaturatingSub => "saturating_sub",
            Self::Eq => "eq",
            Self::Lt => "lt",
            Self::Splat => "splat",
            Self::From => "from",
            Self::Swizzle => "swizzle",
            Self::Cast => "cast",
            Self::Any => "any",
            Self::Bitmask => "bitmask",
            Self::BitAnd => "bit_and",
            Self::BitOr => "bit_or",
            Self::BitXor => "bit_xor",
            Self::BitNot => "bit_not",
            Self::Shl => "shl",
            Self::Shr => "shr",
            Self::Lanes => "lanes",
            Self::WrappingMul => "wrapping_mul",
            Self::MaddI16 => "madd_i16",
            Self::MulhiI16 => "mulhi_i16",
            Self::FNeg => "neg",
            Self::FAbs => "abs",
            Self::FSqrt => "sqrt",
            Self::IsNan => "is_nan",
            Self::IsFinite => "is_finite",
            Self::Sum => "sum",
            Self::ReduceMin => "reduce_min",
            Self::ReduceMax => "reduce_max",
            Self::ToBits => "to_bits",
            Self::FromBits => "from_bits",
            Self::FWiden => "widen",
            Self::FWidenLow => "widen_low",
            Self::FWidenHigh => "widen_high",
            Self::FNarrow => "narrow",
            Self::FromInt => "from_int",
            Self::FAdd => "add",
            Self::FSub => "sub",
            Self::FMul => "mul",
            Self::FDiv => "div",
            Self::MinNumber => "min",
            Self::MaxNumber => "max",
            Self::Ne => "ne",
            Self::Le => "le",
            Self::Gt => "gt",
            Self::Ge => "ge",
            Self::Dot => "dot",
            Self::FNarrowPair => "narrow_pair",
            Self::PackSaturating => "pack_saturating",
        }
    }

    pub const fn binary(self) -> bool {
        matches!(
            self,
            Self::WrappingAdd
                | Self::WrappingSub
                | Self::SaturatingAdd
                | Self::SaturatingSub
                | Self::Eq
                | Self::Lt
                | Self::Swizzle
                | Self::BitAnd
                | Self::BitOr
                | Self::BitXor
                | Self::Shl
                | Self::Shr
                | Self::WrappingMul
                | Self::MaddI16
                | Self::MulhiI16
                | Self::PackSaturating
                | Self::FAdd
                | Self::FSub
                | Self::FMul
                | Self::FDiv
                | Self::MinNumber
                | Self::MaxNumber
                | Self::Ne
                | Self::Le
                | Self::Gt
                | Self::Ge
                | Self::Dot
                | Self::FNarrowPair
        )
    }

    /// Result of a register operation typed from its first packet. For
    /// from_int the destination precision comes from the expected type.
    pub fn packet_result(
        self,
        input: super::Vector,
        expected: Option<super::Vector>,
    ) -> Option<super::Ty> {
        use super::{Scalar, Ty, Vector};
        use SimdOp::*;
        let mask = input.float_mask();
        let n = input.lanes();
        match self {
            Eq | Lt => Some(Ty::Vector(mask.unwrap_or(input))),
            FAdd | FSub | FMul | FDiv | MinNumber | MaxNumber | FNeg | FAbs | FSqrt => {
                mask.map(|_| Ty::Vector(input))
            }
            IsNan | IsFinite | Ne | Le | Gt | Ge | ToBits => mask.map(Ty::Vector),
            Sum | ReduceMin | ReduceMax | Dot => mask.map(|_| Ty::Scalar(input.lane())),
            FromBits => Vector::new(
                match input.lane() {
                    Scalar::U32 => Scalar::F32,
                    Scalar::U64 => Scalar::F64,
                    _ => return None,
                },
                n,
            )
            .map(Ty::Vector),
            FWiden if input == Vector::F32x4 => Some(Ty::Vector(Vector::F64x4)),
            FNarrow if input == Vector::F64x4 => Some(Ty::Vector(Vector::F32x4)),
            FWidenLow | FWidenHigh if input.lane() == Scalar::F32 => {
                Vector::new(Scalar::F64, n / 2).map(Ty::Vector)
            }
            FNarrowPair if input.lane() == Scalar::F64 => {
                Vector::new(Scalar::F32, n * 2).map(Ty::Vector)
            }
            FromInt if input.is_integer() => expected
                .filter(|v| !v.is_integer() && v.lanes() == n)
                .map(Ty::Vector),
            _ => None,
        }
    }

    pub const fn can_fail(self) -> bool {
        matches!(self, Self::Shl | Self::Shr)
    }
}
