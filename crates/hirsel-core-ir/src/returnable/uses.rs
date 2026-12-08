use super::*;

/// The uses of `inst` mapped through `f`; results, addresses and blocks kept.
pub(super) fn map_uses(inst: &Inst, f: &mut impl FnMut(ValueId) -> ValueId) -> Inst {
    let mut i = inst.clone();
    match &mut i {
        Inst::Const { .. }
        | Inst::ReadStatic { .. }
        | Inst::FunctionRef { .. }
        | Inst::DescriptorRef { .. }
        | Inst::RegionOpen { .. }
        | Inst::LayoutConst { .. }
        | Inst::Address { .. }
        | Inst::Read { .. }
        | Inst::Pointer { .. }
        | Inst::Case { .. }
        | Inst::SetCase { .. }
        | Inst::Drop { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::LimitExit
        | Inst::Step { .. }
        | Inst::StackCheck { .. }
        | Inst::PromoteFrame { .. }
        | Inst::Call { .. } => {}
        Inst::Simd { first, second, .. } => {
            *first = f(*first);
            if let Some(s) = second {
                *s = f(*s);
            }
        }
        Inst::PutLanes { vector, count, .. } => {
            *vector = f(*vector);
            *count = f(*count);
        }
        Inst::SimdExtract { operand, .. }
        | Inst::Unary { operand, .. }
        | Inst::CompactWidth { word: operand, .. }
        | Inst::ScalarUnary { operand, .. }
        | Inst::Convert { operand, .. } => *operand = f(*operand),
        Inst::SimdShuffle { left, right, .. }
        | Inst::Binary { left, right, .. }
        | Inst::Compare { left, right, .. }
        | Inst::IntArith { left, right, .. } => {
            *left = f(*left);
            *right = f(*right);
        }
        Inst::SimdTernary {
            left,
            right,
            third: addend,
            ..
        }
        | Inst::MulAdd {
            left,
            right,
            addend,
            ..
        } => {
            *left = f(*left);
            *right = f(*right);
            *addend = f(*addend);
        }
        Inst::Store { value, .. } => *value = f(*value),
        Inst::UpdateMask { mask, .. } => *mask = f(*mask),
        Inst::Alloc {
            place,
            charge,
            overflow,
            size,
            ..
        } => {
            if let AllocPlace::Like(x)
            | AllocPlace::Region(x)
            | AllocPlace::ByteTail(x)
            | AllocPlace::FilePartner(x) = place
            {
                *x = f(*x);
            }
            *charge = f(*charge);
            if let Some(o) = overflow {
                *o = f(*o);
            }
            *size.value_mut() = f(size.value());
        }
        Inst::Free { block, charge } => {
            *block = f(*block);
            *charge = f(*charge);
        }
        Inst::FrameAdmit {
            charge, overflow, ..
        } => {
            *charge = f(*charge);
            if let Some(v) = overflow {
                *v = f(*v);
            }
        }
        Inst::FrameActive { .. } | Inst::FrameRefund { .. } => {}
        Inst::Copy { bytes, .. } | Inst::Move { bytes, .. } => *bytes = f(*bytes),
        Inst::Prefetch { data, offset } => {
            *data = f(*data);
            *offset = f(*offset);
        }
        Inst::Grow {
            charge,
            overflow,
            capacity,
            moved,
            refund,
            ..
        } => {
            for v in [charge, capacity, moved, refund] {
                *v = f(*v);
            }
            if let Some(o) = overflow {
                *o = f(*o);
            }
        }
        Inst::RegionClose { region } => *region = f(*region),
        Inst::Trim {
            block,
            region,
            entry,
            previous,
            charge,
        } => {
            for v in [block, region, entry, previous, charge] {
                *v = f(*v);
            }
        }
        Inst::LimitEnter { bytes, .. } => *bytes = f(*bytes),
        Inst::Share { node, .. } | Inst::Release { node, .. } | Inst::TryUnwrap { node, .. } => {
            *node = f(*node)
        }
        Inst::Mark { count, .. } | Inst::Unmark { count, .. } => *count = f(*count),
        Inst::Closure { code, env, .. } => {
            *code = f(*code);
            *env = f(*env);
        }
        Inst::Carrier { kind, .. } => match kind {
            CarrierKind::Empty
            | CarrierKind::Column { .. }
            | CarrierKind::Static { .. }
            | CarrierKind::StaticComputed { .. } => {}
            CarrierKind::Block {
                block,
                len,
                capacity,
            } => {
                *block = f(*block);
                *len = f(*len);
                *capacity = f(*capacity);
            }
            CarrierKind::Slice { lo, hi, .. } => {
                *lo = f(*lo);
                *hi = f(*hi);
            }
            CarrierKind::DescriptorIdentity { descriptor }
            | CarrierKind::DescriptorRevision { descriptor } => *descriptor = f(*descriptor),
            CarrierKind::Frame { len, capacity, .. } => {
                *len = f(*len);
                *capacity = f(*capacity);
            }
        },
    }
    i
}
