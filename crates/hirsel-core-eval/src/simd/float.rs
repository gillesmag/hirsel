use super::{ResultValue, VectorBytes, get_lane, make_vector, shape};
use crate::scalar::{
    canonical_float, float_abs, float_binary, float_compare, float_mul_add, float_neg, float_sqrt,
};
use crate::{BinaryOp, CompareOp, LaneMap, SimdOp, SimdTernaryOp, Ty, Vector, convert, float};
use hirsel_core_ir::ConvertMode;

pub(super) fn apply(
    op: SimdOp,
    result: Ty,
    first: Ty,
    a: VectorBytes,
    b: VectorBytes,
    scalar: u64,
) -> ResultValue {
    use SimdOp::*;
    if op == Splat {
        return ResultValue::Vector(make_vector(shape(result), |_| {
            canonical_float(first, scalar)
        }));
    }
    let input = shape(first);
    let lane = Ty::Scalar(input.lane());
    let left = |i| get_lane(&a, input, i);
    let right = |i| get_lane(&b, input, i);
    match op {
        Sum | ReduceMin | ReduceMax | Dot => {
            let binary = match op {
                ReduceMin => BinaryOp::MinNumber,
                ReduceMax => BinaryOp::MaxNumber,
                _ => BinaryOp::Add,
            };
            let mut words = [0; 8];
            let mut count = input.lanes() as usize;
            for (i, word) in words[..count].iter_mut().enumerate() {
                *word = if op == Dot {
                    float_binary(lane, BinaryOp::Mul, left(i), right(i))
                } else {
                    left(i)
                };
            }
            while count > 1 {
                count /= 2;
                for i in 0..count {
                    words[i] = float_binary(lane, binary, words[2 * i], words[2 * i + 1]);
                }
            }
            ResultValue::Scalar(words[0])
        }
        FWiden | FWidenLow | FWidenHigh | FNarrow | FNarrowPair => {
            let output = shape(result);
            let target = Ty::Scalar(output.lane());
            let half = input.lanes() as usize / 2;
            let count = input.lanes() as usize;
            ResultValue::Vector(make_vector(output, |i| {
                let word = match op {
                    FWidenHigh => left(i + half),
                    FNarrowPair if i >= count => right(i - count),
                    _ => left(i),
                };
                convert(ConvertMode::FloatResize, lane, target, word).0
            }))
        }
        FromInt | ToBits | FromBits => {
            let output = shape(result);
            let target = Ty::Scalar(output.lane());
            let mode = if op == FromInt {
                ConvertMode::IntToFloat
            } else {
                ConvertMode::Reinterpret
            };
            ResultValue::Vector(make_vector(output, |i| {
                convert(mode, lane, target, left(i)).0
            }))
        }
        Eq | Ne | Lt | Le | Gt | Ge => {
            let comparison = match op {
                Eq => CompareOp::Eq,
                Ne => CompareOp::Ne,
                Lt => CompareOp::Lt,
                Le => CompareOp::Le,
                Gt => CompareOp::Gt,
                Ge => CompareOp::Ge,
                _ => unreachable!(),
            };
            ResultValue::Vector(make_vector(shape(result), |i| {
                predicate_mask(float_compare(lane, comparison, left(i), right(i)))
            }))
        }
        IsNan | IsFinite | FNeg | FAbs | FSqrt => {
            ResultValue::Vector(make_vector(shape(result), |i| {
                let word = left(i);
                match op {
                    IsNan => predicate_mask(float(lane, word).is_nan()),
                    IsFinite => predicate_mask(float(lane, word).is_finite()),
                    FNeg => float_neg(lane, word),
                    FAbs => float_abs(lane, word),
                    FSqrt => float_sqrt(lane, word),
                    _ => unreachable!(),
                }
            }))
        }
        FAdd | FSub | FMul | FDiv | MinNumber | MaxNumber => {
            let binary = match op {
                FAdd => BinaryOp::Add,
                FSub => BinaryOp::Sub,
                FMul => BinaryOp::Mul,
                FDiv => BinaryOp::Div,
                MinNumber => BinaryOp::MinNumber,
                MaxNumber => BinaryOp::MaxNumber,
                _ => unreachable!(),
            };
            ResultValue::Vector(make_vector(shape(result), |i| {
                float_binary(lane, binary, left(i), right(i))
            }))
        }
        _ => unreachable!("verified float SIMD operation"),
    }
}

fn predicate_mask(set: bool) -> u64 {
    if set { u64::MAX } else { 0 }
}

pub(super) fn ternary(
    op: SimdTernaryOp,
    shape: Vector,
    left: VectorBytes,
    right: VectorBytes,
    third: VectorBytes,
) -> VectorBytes {
    let lane = Ty::Scalar(shape.lane());
    match op {
        SimdTernaryOp::FMulAdd => make_vector(shape, |i| {
            float_mul_add(
                lane,
                get_lane(&left, shape, i),
                get_lane(&right, shape, i),
                get_lane(&third, shape, i),
            )
        }),
        SimdTernaryOp::Select => {
            let mask = shape.float_mask().unwrap();
            let sign = 1 << (mask.lane().size() * 8 - 1);
            make_vector(shape, |i| {
                let selected = if get_lane(&left, mask, i) & sign != 0 {
                    &right
                } else {
                    &third
                };
                get_lane(selected, shape, i)
            })
        }
    }
}

pub(super) fn shuffle(
    shape: Vector,
    left: VectorBytes,
    right: VectorBytes,
    lanes: LaneMap,
) -> VectorBytes {
    let count = shape.lanes() as usize;
    make_vector(shape, |i| {
        let index = usize::from(lanes.indices()[i]);
        if index < count {
            get_lane(&left, shape, index)
        } else {
            get_lane(&right, shape, index - count)
        }
    })
}

pub(super) fn extract(shape: Vector, bytes: VectorBytes, index: u8) -> u64 {
    canonical_float(
        Ty::Scalar(shape.lane()),
        get_lane(&bytes, shape, usize::from(index)),
    )
}
