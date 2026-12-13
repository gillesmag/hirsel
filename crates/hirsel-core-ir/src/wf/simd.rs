use super::*;

pub(super) fn simd(
    c: &mut Ctx,
    result: ValueId,
    op: SimdOp,
    first: ValueId,
    second: Option<ValueId>,
    fail: Option<BlockId>,
) -> R {
    let bool_ty = Ty::Scalar(Scalar::Bool);
    c.def(result)?;
    c.fail(fail, op.can_fail())?;
    let (from, to) = (c.ty(first)?, c.ty(result)?);
    let second = second.map(|v| c.ty(v)).transpose()?;
    let vector = |t| match t {
        Ty::Vector(v) => Some(v),
        _ => None,
    };
    use SimdOp::*;
    let ok = match op {
        WrappingAdd | WrappingSub | WrappingMul | SaturatingAdd | SaturatingSub | BitAnd
        | BitOr | BitXor => {
            vector(to).is_some_and(Vector::is_integer) && from == to && second == Some(to)
        }
        MulhiI16 => {
            vector(to).is_some_and(|v| v.lane() == Scalar::I16) && from == to && second == Some(to)
        }
        MaddI16 => vector(from).zip(vector(to)).is_some_and(|(a, b)| {
            a.lane() == Scalar::I16
                && second == Some(from)
                && Vector::new(Scalar::I32, a.lanes() / 2) == Some(b)
        }),
        PackSaturating => vector(from).zip(vector(to)).is_some_and(|(a, b)| {
            second == Some(from)
                && a.size() == b.size()
                && matches!(
                    (a.lane(), b.lane()),
                    (Scalar::I16, Scalar::I8 | Scalar::U8)
                        | (Scalar::I32, Scalar::I16 | Scalar::U16)
                )
        }),
        BitNot => vector(to).is_some_and(Vector::is_integer) && from == to,
        Shl | Shr => {
            vector(to).is_some_and(|v| v.is_integer() && second == Some(Ty::Scalar(v.lane())))
                && from == to
        }
        Splat => vector(to).is_some_and(|v| from == Ty::Scalar(v.lane())),
        From | Lanes => {
            let ptr_ok = match from {
                Ty::Ptr(pt) => match c.m.pointees.get(pt.index()) {
                    Some(Pointee::Place(p)) => crate::ir::runtime_types::is_plain_place(c.m, *p),
                    Some(Pointee::Static(d)) => matches!(
                        c.m.statics.get(d.index()),
                        Some(Static::Bytes { bytes, .. })
                            if vector(to).is_some_and(|v| bytes.len() as u64 >= v.size())
                    ),
                    _ => false,
                },
                _ => false,
            };
            ptr_ok && vector(to).is_some()
        }
        Cast => vector(from)
            .zip(vector(to))
            .is_some_and(|(a, b)| a.is_integer() && b.is_integer() && a.size() == b.size()),
        Swizzle => vector(from).zip(vector(to)).is_some_and(|(a, b)| {
            matches!(a.lane(), Scalar::U8 | Scalar::I8)
                && a.lane() == b.lane()
                && second == Vector::new(Scalar::U8, b.lanes()).map(Ty::Vector)
        }),
        Any => vector(from).is_some_and(Vector::is_integer) && to == bool_ty,
        Bitmask => vector(from).is_some_and(Vector::is_integer) && to == Ty::Scalar(Scalar::U64),
        _ => {
            vector(from).and_then(|shape| op.packet_result(shape, vector(to))) == Some(to)
                && (!op.binary() || second == Some(from))
        }
    };
    need(ok && op.binary() == second.is_some(), || {
        "vector operand types".into()
    })
}

pub(super) fn instruction(c: &mut Ctx, inst: &Inst) -> R {
    match *inst {
        Inst::Simd {
            result,
            op,
            first,
            second,
            fail,
        } => simd(c, result, op, first, second, fail),
        Inst::SimdTernary {
            result,
            op,
            left,
            right,
            third,
        } => {
            c.def(result)?;
            let to = c.ty(result)?;
            let Ty::Vector(v) = to else {
                return Err("expected float vector".into());
            };
            let mask = v.float_mask().ok_or("expected float vector")?;
            c.is(
                left,
                if op == SimdTernaryOp::Select {
                    Ty::Vector(mask)
                } else {
                    to
                },
            )?;
            c.is(right, to)?;
            c.is(third, to)
        }
        Inst::SimdShuffle {
            result,
            left,
            right,
            ref lanes,
        } => {
            c.def(result)?;
            let ty = c.ty(result)?;
            c.is(left, ty)?;
            c.is(right, ty)?;
            need(lanes.fits(ty), || "invalid vector shuffle".into())
        }
        Inst::SimdExtract {
            result,
            operand,
            index,
        } => {
            c.def(result)?;
            let Ty::Vector(v) = c.ty(operand)? else {
                return Err("expected vector".into());
            };
            c.is(result, Ty::Scalar(v.lane()))?;
            need(!v.is_integer() && u64::from(index) < v.lanes(), || {
                "invalid vector index".into()
            })
        }
        Inst::PutLanes { to, vector, count } => {
            c.writes(to)?;
            c.is(count, Ty::Scalar(Scalar::U64))?;
            let Ty::Vector(v) = c.ty(vector)? else {
                return Err("put_lanes operand types".into());
            };
            let place = c.place(to)?;
            need(
                place == PlaceTy::Value(Ty::Scalar(Scalar::U8))
                    || place == PlaceTy::Value(Ty::Scalar(v.lane())),
                || "put_lanes operand types".into(),
            )
        }
        _ => unreachable!("the instruction verifier dispatches only SIMD instructions here"),
    }
}
