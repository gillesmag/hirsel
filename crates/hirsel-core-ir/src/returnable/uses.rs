use super::*;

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
        | Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::Exchange { .. }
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
        Inst::Copy { len, .. } | Inst::Move { len, .. } => match len {
            CopyLen::Whole => {}
            CopyLen::Elements(v) | CopyLen::Bytes(v) => *v = f(*v),
        },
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
        Inst::SeqTruncate { to, .. } => *to = f(*to),
        Inst::Closure { code, env, .. } => {
            *code = f(*code);
            *env = f(*env);
        }
        Inst::Carrier { kind, .. } => match kind {
            CarrierKind::Empty
            | CarrierKind::MapStrongEmpty
            | CarrierKind::Column { .. }
            | CarrierKind::MapGroups { .. }
            | CarrierKind::LocatorWindow { .. }
            | CarrierKind::FrozenView { .. }
            | CarrierKind::Static { .. }
            | CarrierKind::StaticLocator { .. }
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

pub(super) fn rewrite_values(b: &mut Body, f: impl Fn(ValueId) -> ValueId) {
    let mut map = |v: ValueId| f(v);
    for inst in &mut b.insts {
        *inst = map_uses(inst, &mut map);
    }
    for call in &mut b.calls {
        if let Callee::Indirect(v) | Callee::PackExport(v) = &mut call.callee {
            *v = f(*v);
        }
    }
    for arg in &mut b.pools.args {
        if let Arg::Value(v) = arg {
            *v = f(*v);
        }
    }
    for info in &mut b.addresses {
        if let AddressBase::Value(v) = &mut info.base {
            *v = f(*v);
        }
    }
    for step in &mut b.pools.steps {
        if let Step::Index(x) | Step::Element(x) | Step::Byte(x) = step {
            *x = f(*x);
        }
    }
    for t in &mut b.terminators {
        match t {
            Terminator::Branch { condition, .. } => *condition = f(*condition),
            Terminator::Switch { value, .. } => *value = f(*value),
            Terminator::Raise {
                cause:
                    RaiseCause::Capacity {
                        requested,
                        available,
                    },
                ..
            } => {
                *requested = f(*requested);
                *available = f(*available);
            }
            _ => {}
        }
    }
    for e in 0..b.edges.len() {
        let old = b.edges[e].args.get(&b.pools.values).unwrap_or_default();
        if old.iter().any(|&v| f(v) != v) {
            let args: Vec<ValueId> = old.iter().map(|&v| f(v)).collect();
            b.edges[e].args = PoolRange::push(&mut b.pools.values, args);
        }
    }
    for t in 0..b.terminators.len() {
        if let Terminator::Return(r) = b.terminators[t] {
            let old = r.get(&b.pools.values).unwrap_or_default();
            if old.iter().any(|&v| f(v) != v) {
                let values: Vec<ValueId> = old.iter().map(|&v| f(v)).collect();
                b.terminators[t] = Terminator::Return(PoolRange::push(&mut b.pools.values, values));
            }
        }
    }
}

fn map_defs(inst: &mut Inst, f: impl Fn(ValueId) -> ValueId) {
    match inst {
        Inst::Const { result, .. }
        | Inst::LayoutConst { result, .. }
        | Inst::ReadStatic { result, .. }
        | Inst::FunctionRef { result, .. }
        | Inst::DescriptorRef { result, .. }
        | Inst::RegionOpen { result }
        | Inst::Simd { result, .. }
        | Inst::SimdExtract { result, .. }
        | Inst::Unary { result, .. }
        | Inst::CompactWidth { result, .. }
        | Inst::ScalarUnary { result, .. }
        | Inst::SimdShuffle { result, .. }
        | Inst::Binary { result, .. }
        | Inst::Compare { result, .. }
        | Inst::SimdTernary { result, .. }
        | Inst::MulAdd { result, .. }
        | Inst::Read { result, .. }
        | Inst::Pointer { result, .. }
        | Inst::Case { result, .. }
        | Inst::UpdateMask { result, .. }
        | Inst::FrameActive { result, .. }
        | Inst::Share { to: result, .. }
        | Inst::TryUnwrap { result, .. } => *result = f(*result),
        Inst::Convert { result, flag, .. } | Inst::IntArith { result, flag, .. } => {
            *result = f(*result);
            if let Some(fl) = flag {
                *fl = f(*fl);
            }
        }
        Inst::Alloc {
            result,
            available,
            region_entry,
            ..
        } => {
            *result = f(*result);
            *available = f(*available);
            if let Some(re) = region_entry {
                *re = f(*re);
            }
        }
        Inst::FrameAdmit {
            admitted,
            available,
            ..
        }
        | Inst::LimitEnter {
            admitted,
            available,
            ..
        } => {
            *admitted = f(*admitted);
            *available = f(*available);
        }
        Inst::Grow {
            result, available, ..
        } => {
            *result = f(*result);
            *available = f(*available);
        }
        Inst::PutLanes { .. }
        | Inst::Address { .. }
        | Inst::Store { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::LimitExit
        | Inst::Step { .. }
        | Inst::StackCheck { .. }
        | Inst::Call { .. }
        | Inst::Free { .. }
        | Inst::FrameRefund { .. }
        | Inst::Prefetch { .. }
        | Inst::PromoteFrame { .. }
        | Inst::Copy { .. }
        | Inst::Move { .. }
        | Inst::SetCase { .. }
        | Inst::Drop { .. }
        | Inst::RegionClose { .. }
        | Inst::Trim { .. }
        | Inst::Release { .. }
        | Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::SeqTruncate { .. }
        | Inst::Exchange { .. }
        | Inst::Closure { .. }
        | Inst::Carrier { .. } => {}
    }
}

pub(super) fn compact_values(b: &mut Body, dead: &[bool]) {
    if !dead.iter().any(|&d| d) {
        return;
    }
    let mut remap = vec![ValueId(0); b.values.len()];
    let mut next_values = Vec::with_capacity(b.values.len());
    for (i, &ty) in b.values.iter().enumerate() {
        if !dead[i] {
            remap[i] = ValueId(next_values.len() as u32);
            next_values.push(ty);
        }
    }
    b.values = next_values;
    let map = |v: ValueId| remap[v.index()];
    for v in &mut b.callable_parameters {
        *v = map(*v);
    }
    rewrite_values(b, map);
    for inst in &mut b.insts {
        map_defs(inst, map);
    }
    for bi in 0..b.blocks.len() {
        let old = b.blocks[bi].params.get(&b.pools.values).unwrap_or_default();
        if old.iter().any(|&v| map(v) != v) {
            let params: Vec<ValueId> = old.iter().map(|&v| map(v)).collect();
            b.blocks[bi].params = PoolRange::push(&mut b.pools.values, params);
        }
    }
    for ci in 0..b.calls.len() {
        let old = b.calls[ci].results.get(&b.pools.values).unwrap_or_default();
        if old.iter().any(|&v| map(v) != v) {
            let results: Vec<ValueId> = old.iter().map(|&v| map(v)).collect();
            b.calls[ci].results = PoolRange::push(&mut b.pools.values, results);
        }
    }
}
