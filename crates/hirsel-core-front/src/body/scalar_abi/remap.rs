use super::*;

pub(super) fn values(inst: &mut Inst, definitions: bool, f: &mut impl FnMut(&mut ValueId)) {
    match inst {
        Inst::Simd {
            result,
            first,
            second,
            ..
        } => {
            if definitions {
                f(result);
            }
            f(first);
            if let Some(second) = second {
                f(second);
            }
        }
        Inst::PutLanes { vector, count, .. } => {
            f(vector);
            f(count);
        }
        Inst::Const { result, .. }
        | Inst::LayoutConst { result, .. }
        | Inst::ReadStatic { result, .. }
        | Inst::FunctionRef { result, .. }
        | Inst::DescriptorRef { result, .. }
        | Inst::Read { result, .. }
        | Inst::Pointer { result, .. }
        | Inst::RegionOpen { result } => {
            if definitions {
                f(result)
            }
        }
        Inst::SimdExtract {
            result, operand, ..
        }
        | Inst::Unary {
            result, operand, ..
        }
        | Inst::CompactWidth {
            result,
            word: operand,
            ..
        }
        | Inst::ScalarUnary {
            result, operand, ..
        } => {
            if definitions {
                f(result)
            }
            f(operand)
        }
        Inst::SimdShuffle {
            result,
            left,
            right,
            ..
        }
        | Inst::Binary {
            result,
            left,
            right,
            ..
        }
        | Inst::Compare {
            result,
            left,
            right,
            ..
        } => {
            if definitions {
                f(result)
            }
            f(left);
            f(right)
        }
        Inst::IntArith {
            result,
            flag,
            left,
            right,
            ..
        } => {
            if definitions {
                f(result);
                if let Some(flag) = flag {
                    f(flag)
                }
            }
            f(left);
            f(right)
        }
        Inst::Convert {
            result,
            flag,
            operand,
            ..
        } => {
            if definitions {
                f(result);
                if let Some(flag) = flag {
                    f(flag)
                }
            }
            f(operand)
        }
        Inst::SimdTernary {
            result,
            left,
            right,
            third: addend,
            ..
        }
        | Inst::MulAdd {
            result,
            left,
            right,
            addend,
        } => {
            if definitions {
                f(result)
            }
            f(left);
            f(right);
            f(addend)
        }
        Inst::Store { value, .. } => f(value),
        Inst::UpdateMask { result, mask, .. } => {
            if definitions {
                f(result)
            }
            f(mask)
        }
        Inst::Alloc {
            result,
            available,
            region_entry,
            charge,
            overflow,
            size,
            place,
            ..
        } => {
            if definitions {
                f(result);
                f(available);
                if let Some(v) = region_entry {
                    f(v)
                }
            }
            f(charge);
            if let Some(v) = overflow {
                f(v)
            }
            f(size.value_mut());
            match place {
                AllocPlace::Like(v)
                | AllocPlace::Region(v)
                | AllocPlace::ByteTail(v)
                | AllocPlace::FilePartner(v) => f(v),
                _ => {}
            }
        }
        Inst::Free { block, charge } => {
            f(block);
            f(charge)
        }
        Inst::FrameAdmit {
            admitted,
            available,
            charge,
            overflow,
            ..
        } => {
            f(admitted);
            f(available);
            f(charge);
            if let Some(v) = overflow {
                f(v);
            }
        }
        Inst::FrameActive { result, .. } => f(result),
        Inst::FrameRefund { .. } => {}
        Inst::Copy { len, .. } | Inst::Move { len, .. } => match len {
            hirsel_core_ir::CopyLen::Whole => {}
            hirsel_core_ir::CopyLen::Elements(v) | hirsel_core_ir::CopyLen::Bytes(v) => f(v),
        },
        Inst::Prefetch { data, offset } => {
            f(data);
            f(offset);
        }
        Inst::Grow {
            result,
            available,
            charge,
            overflow,
            capacity,
            moved,
            refund,
            ..
        } => {
            if definitions {
                f(result);
                f(available);
            }
            f(charge);
            if let Some(v) = overflow {
                f(v)
            }
            f(capacity);
            f(moved);
            f(refund)
        }
        Inst::RegionClose { region } => f(region),
        Inst::Trim {
            block,
            region,
            entry,
            previous,
            charge,
        } => {
            f(block);
            f(region);
            f(entry);
            f(previous);
            f(charge)
        }
        Inst::LimitEnter {
            admitted,
            available,
            bytes,
        } => {
            if definitions {
                f(admitted);
                f(available)
            }
            f(bytes)
        }
        Inst::Share { to, node, .. } => {
            if definitions {
                f(to)
            }
            f(node)
        }
        Inst::Release { node, .. } => f(node),
        Inst::TryUnwrap { result, node, .. } => {
            if definitions {
                f(result)
            }
            f(node)
        }
        Inst::Case { result, .. } => {
            if definitions {
                f(result)
            }
        }
        Inst::Address { .. }
        | Inst::StorageLive { .. }
        | Inst::StorageDead { .. }
        | Inst::Call { .. }
        | Inst::SetCase { .. }
        | Inst::Step { .. }
        | Inst::StackCheck { .. }
        | Inst::PromoteFrame { .. }
        | Inst::BuiltinUse { .. }
        | Inst::LoopIteration
        | Inst::LimitExit
        | Inst::Drop { .. }
        | Inst::SeqPush { .. }
        | Inst::SeqPop { .. }
        | Inst::Exchange { .. } => {}
        Inst::SeqTruncate { to, .. } => f(to),
        Inst::Closure { code, env, .. } => {
            f(code);
            f(env);
        }
        Inst::Carrier { kind, .. } => match kind {
            hirsel_core_ir::CarrierKind::Empty
            | hirsel_core_ir::CarrierKind::MapStrongEmpty
            | hirsel_core_ir::CarrierKind::Column { .. }
            | hirsel_core_ir::CarrierKind::MapGroups { .. }
            | hirsel_core_ir::CarrierKind::LocatorWindow { .. }
            | hirsel_core_ir::CarrierKind::FrozenView { .. }
            | hirsel_core_ir::CarrierKind::Static { .. }
            | hirsel_core_ir::CarrierKind::StaticLocator { .. }
            | hirsel_core_ir::CarrierKind::StaticComputed { .. } => {}
            hirsel_core_ir::CarrierKind::Block {
                block,
                len,
                capacity,
            } => {
                f(block);
                f(len);
                f(capacity);
            }
            hirsel_core_ir::CarrierKind::Slice { lo, hi, .. } => {
                f(lo);
                f(hi);
            }
            hirsel_core_ir::CarrierKind::DescriptorIdentity { descriptor }
            | hirsel_core_ir::CarrierKind::DescriptorRevision { descriptor } => f(descriptor),
            hirsel_core_ir::CarrierKind::Frame { len, capacity, .. } => {
                f(len);
                f(capacity);
            }
        },
    }
}
pub(super) fn addresses(inst: &mut Inst, f: &mut impl FnMut(&mut AddressId)) {
    match inst {
        Inst::FrameAdmit { storage, .. }
        | Inst::FrameActive { storage, .. }
        | Inst::FrameRefund { storage }
        | Inst::PromoteFrame { carrier: storage }
        | Inst::Alloc {
            place: AllocPlace::LentFrame(storage),
            ..
        }
        | Inst::Closure { to: storage, .. } => f(storage),
        Inst::Carrier { to, kind } => {
            f(to);
            match kind {
                hirsel_core_ir::CarrierKind::Slice { from, .. }
                | hirsel_core_ir::CarrierKind::Column { from, .. }
                | hirsel_core_ir::CarrierKind::MapGroups { from }
                | hirsel_core_ir::CarrierKind::LocatorWindow { from }
                | hirsel_core_ir::CarrierKind::FrozenView { from }
                | hirsel_core_ir::CarrierKind::Frame { storage: from, .. } => f(from),
                _ => {}
            }
        }
        Inst::Address { address, .. }
        | Inst::Read { address, .. }
        | Inst::Store { address, .. }
        | Inst::PutLanes { to: address, .. }
        | Inst::Pointer { address, .. }
        | Inst::Case { address, .. }
        | Inst::SetCase { address, .. }
        | Inst::Drop { address, .. }
        | Inst::SeqTruncate {
            carrier: address, ..
        }
        | Inst::Grow {
            carrier: address, ..
        } => f(address),
        Inst::Copy { to, from, .. }
        | Inst::Move { to, from, .. }
        | Inst::SeqPush { carrier: to, from }
        | Inst::SeqPop { carrier: from, to }
        | Inst::Exchange { a: to, b: from } => {
            f(to);
            f(from)
        }
        _ => {}
    }
}
pub(super) fn alias(aliases: &[ValueId], mut v: ValueId) -> ValueId {
    while aliases[v.index()] != v {
        v = aliases[v.index()]
    }
    v
}

fn mark_values(body: &mut Body, aliases: &[ValueId], used: &mut [bool]) {
    let mut use_value = |v: ValueId| used[alias(aliases, v).index()] = true;
    for inst in &mut body.insts {
        values(inst, false, &mut |v| use_value(*v))
    }
    for address in &body.addresses {
        if let AddressBase::Value(v) = address.base {
            use_value(v)
        }
        for s in address.steps.get(&body.pools.steps).unwrap() {
            if let Step::Index(v) | Step::Element(v) | Step::Byte(v) = s {
                use_value(*v)
            }
        }
    }
    for call in &body.calls {
        if let Callee::Indirect(v) | Callee::PackExport(v) = call.callee {
            use_value(v)
        }
        for arg in call.args.get(&body.pools.args).unwrap() {
            if let Arg::Value(v) = arg {
                use_value(*v)
            }
        }
    }
    for edge in &body.edges {
        for &v in edge.args.get(&body.pools.values).unwrap() {
            use_value(v)
        }
    }
    for term in &body.terminators {
        match term {
            Terminator::Return(v) => {
                for &v in v.get(&body.pools.values).unwrap() {
                    use_value(v)
                }
            }
            Terminator::Branch { condition, .. } => use_value(*condition),
            Terminator::Switch { value, .. } => use_value(*value),
            Terminator::Raise {
                cause:
                    hirsel_core_ir::RaiseCause::Capacity {
                        requested,
                        available,
                    },
                ..
            } => {
                use_value(*requested);
                use_value(*available)
            }
            _ => {}
        }
    }
}

pub(super) fn compact(
    module: &Module,
    body: &mut Body,
    aliases: &[ValueId],
    dead_values: &[bool],
    promoted: &[bool],
    prune_reads: bool,
) {
    calls(body);
    let old_values = std::mem::take(&mut body.pools.values);
    body.pools.values.reserve_exact(old_values.len());
    let mut range = |r: &mut PoolRange<ValueId>| {
        *r = PoolRange::push(
            &mut body.pools.values,
            r.get(&old_values).unwrap().iter().copied(),
        );
    };
    for block in &mut body.blocks {
        range(&mut block.params);
    }
    for call in &mut body.calls {
        range(&mut call.results);
    }
    for edge in &mut body.edges {
        range(&mut edge.args);
    }
    for term in &mut body.terminators {
        if let Terminator::Return(r) = term {
            range(r);
        }
    }
    let mut used = vec![false; body.values.len()];
    let mut dead = dead_values.to_vec();
    if prune_reads {
        mark_values(body, aliases, &mut used);
        for inst in &body.insts {
            if let Inst::Read {
                result,
                mode: ReadMode::Bits,
                ..
            } = inst
                && !used[result.index()]
            {
                dead[result.index()] = true;
            }
        }
    }
    let mut failing = vec![false; body.addresses.len()];
    for inst in &body.insts {
        if let Inst::Address {
            address,
            fail: Some(_),
        } = inst
        {
            failing[address.index()] = true;
        }
    }
    for i in 0..body.addresses.len() {
        if body.addresses[i].steps.len == 0
            && let AddressBase::Address(parent) = body.addresses[i].base
            && !failing[parent.index()]
            && !body.addresses[parent.index()]
                .steps
                .get(&body.pools.steps)
                .unwrap()
                .iter()
                .any(|s| matches!(s, Step::Element(_)))
        {
            let base = body.addresses[parent.index()].base;
            let steps = body.addresses[parent.index()].steps;
            body.addresses[i].base = base;
            body.addresses[i].steps = steps;
        }
    }
    let mut address_alias = Vec::new();
    let mut canonical = vec![None; body.slots.len()];
    if body.slots.iter().enumerate().any(|(i, t)| {
        !promoted[i] && matches!(t, PlaceTy::Declared(_)) && place_scalar(module, *t).is_some()
    }) {
        let mut begun = vec![false; body.slots.len()];
        for inst in &body.insts {
            if let Inst::StorageLive { slot } = inst {
                begun[slot.index()] = true;
            }
        }
        address_alias = (0..body.addresses.len())
            .map(|i| AddressId(i as u32))
            .collect::<Vec<_>>();
        for inst in &body.insts {
            if let Inst::Address {
                address,
                fail: None,
            } = inst
            {
                let info = &body.addresses[address.index()];
                if info.steps.len == 0
                    && let AddressBase::Slot(slot) = info.base
                    && begun[slot.index()]
                    && matches!(body.slots[slot.index()], PlaceTy::Declared(_))
                    && place_scalar(module, body.slots[slot.index()])
                        .is_some_and(|ty| info.ty == PlaceTy::Value(ty))
                {
                    if let Some(first) = canonical[slot.index()] {
                        address_alias[address.index()] = first;
                    } else {
                        canonical[slot.index()] = Some(*address);
                    }
                }
            }
        }
        for info in &mut body.addresses {
            if let AddressBase::Address(parent) = &mut info.base {
                *parent = address_alias[parent.index()];
            }
        }
    }
    let mut live = vec![false; body.addresses.len()];
    let mut work = Vec::new();
    let mut root = |a: AddressId| {
        let a = address_alias.get(a.index()).copied().unwrap_or(a);
        if !std::mem::replace(&mut live[a.index()], true) {
            work.push(a)
        }
    };
    for inst in &mut body.insts {
        match inst {
            Inst::Address {
                address,
                fail: Some(_),
            } => root(*address),
            Inst::Address { .. } => {}
            Inst::Read {
                result,
                mode: ReadMode::Bits,
                ..
            } if dead[result.index()] => {}
            _ => addresses(inst, &mut |a| root(*a)),
        }
    }
    for call in &body.calls {
        if let Callee::Closure(a) = call.callee {
            root(a)
        }
        for &arg in call.args.get(&body.pools.args).unwrap() {
            if let Arg::Address(a) = arg {
                root(a)
            }
        }
    }
    for term in &body.terminators {
        if let Terminator::Raise { cause, .. } = term {
            cause.addresses().for_each(&mut root)
        }
    }
    while let Some(a) = work.pop() {
        if let AddressBase::Address(parent) = body.addresses[a.index()].base
            && !std::mem::replace(&mut live[parent.index()], true)
        {
            work.push(parent)
        }
    }
    let mut address_map = vec![AddressId(0); live.len()];
    let mut kept = Vec::with_capacity(live.len());
    for (i, address) in std::mem::take(&mut body.addresses).into_iter().enumerate() {
        if live[i] {
            address_map[i] = AddressId(kept.len() as u32);
            kept.push(address)
        }
    }
    body.addresses = kept;
    for (i, &a) in address_alias.iter().enumerate() {
        address_map[i] = address_map[a.index()];
    }
    let old_steps = std::mem::take(&mut body.pools.steps);
    body.pools.steps.reserve_exact(old_steps.len());
    for address in &mut body.addresses {
        address.steps = PoolRange::push(
            &mut body.pools.steps,
            address.steps.get(&old_steps).unwrap().iter().copied(),
        );
    }
    for a in &mut body.addresses {
        if let AddressBase::Address(parent) = &mut a.base {
            *parent = address_map[parent.index()]
        }
    }
    for call in &mut body.calls {
        if let Callee::Closure(a) = &mut call.callee {
            *a = address_map[a.index()];
        }
    }
    for a in &mut body.pools.args {
        if let Arg::Address(a) = a {
            *a = address_map[a.index()]
        }
    }
    for term in &mut body.terminators {
        if let Terminator::Raise { cause, .. } = term {
            cause.addresses_mut(|a| *a = address_map[a.index()])
        }
    }
    used.fill(false);
    mark_values(body, aliases, &mut used);
    for inst in &body.insts {
        if let Inst::Const { result, .. } | Inst::LayoutConst { result, .. } = inst
            && !used[result.index()]
        {
            dead[result.index()] = true;
        }
    }
    let mut value_map = vec![ValueId(0); body.values.len()];
    let mut kept = Vec::with_capacity(body.values.len());
    for (i, t) in std::mem::take(&mut body.values).into_iter().enumerate() {
        if !dead[i] && aliases[i] == ValueId(i as u32) {
            value_map[i] = ValueId(kept.len() as u32);
            kept.push(t)
        }
    }
    body.values = kept;
    for i in 0..value_map.len() {
        value_map[i] = value_map[alias(aliases, ValueId(i as u32)).index()];
    }
    body.debug.map_locations(|location| match location {
        hirsel_core_ir::debug_bundle::DebugLocation::Value(v) => {
            let v = alias(aliases, v);
            (!dead[v.index()])
                .then(|| hirsel_core_ir::debug_bundle::DebugLocation::Value(value_map[v.index()]))
        }
        hirsel_core_ir::debug_bundle::DebugLocation::Address(a) => {
            let a = address_alias.get(a.index()).copied().unwrap_or(a);
            live[a.index()].then(|| {
                hirsel_core_ir::debug_bundle::DebugLocation::Address(address_map[a.index()])
            })
        }
    });
    let map = |v: &mut ValueId| *v = value_map[v.index()];
    let mut established = vec![false; live.len()];
    for a in canonical.iter().flatten() {
        established[a.index()] = true;
    }
    let len = body.insts.len();
    let old = std::mem::replace(&mut body.insts, Vec::with_capacity(len));
    let anchors = std::mem::replace(&mut body.inst_anchors, Vec::with_capacity(len));
    for block in &mut body.blocks {
        let start = body.insts.len() as u32;
        for i in block.insts.start as usize..(block.insts.start + block.insts.len) as usize {
            if matches!(old[i], Inst::Address {address,..} if !live[address.index()])
                || matches!(old[i], Inst::Const {result,..} | Inst::LayoutConst {result,..} | Inst::Read {result,mode:ReadMode::Bits,..} if dead[result.index()])
                || matches!(old[i], Inst::Address {address,..} if established[address.index()])
            {
                continue;
            }
            if let Inst::StorageLive { slot } = old[i]
                && let Some(address) = canonical[slot.index()]
                && live[address.index()]
            {
                body.insts.push(old[i].clone());
                body.inst_anchors.push(anchors[i]);
                body.insts.push(Inst::Address {
                    address: address_map[address.index()],
                    fail: None,
                });
                body.inst_anchors.push(anchors[i]);
                continue;
            }
            let mut inst = old[i].clone();
            addresses(&mut inst, &mut |a| *a = address_map[a.index()]);
            values(&mut inst, true, &mut |v| map(v));
            body.insts.push(inst);
            body.inst_anchors.push(anchors[i]);
        }
        block.insts = PoolRange::new(start, body.insts.len() as u32 - start);
    }
    for v in &mut body.callable_parameters {
        map(v);
    }
    for v in &mut body.pools.values {
        map(v)
    }
    for arg in &mut body.pools.args {
        if let Arg::Value(v) = arg {
            map(v)
        }
    }
    for call in &mut body.calls {
        if let Callee::Indirect(v) | Callee::PackExport(v) = &mut call.callee {
            map(v)
        }
    }
    for address in &mut body.addresses {
        if let AddressBase::Value(v) = &mut address.base {
            map(v)
        }
    }
    for step in &mut body.pools.steps {
        if let Step::Index(v) | Step::Element(v) | Step::Byte(v) = step {
            map(v)
        }
    }
    for term in &mut body.terminators {
        match term {
            Terminator::Branch { condition, .. } => map(condition),
            Terminator::Switch { value, .. } => map(value),
            Terminator::Raise {
                cause:
                    hirsel_core_ir::RaiseCause::Capacity {
                        requested,
                        available,
                    },
                ..
            } => {
                map(requested);
                map(available)
            }
            _ => {}
        }
    }
    let mut slots = Vec::with_capacity(body.slots.len());
    let mut slot_map = vec![SlotId(0); body.slots.len()];
    for (i, ty) in std::mem::take(&mut body.slots).into_iter().enumerate() {
        if !promoted[i] {
            slot_map[i] = SlotId(slots.len() as u32);
            slots.push(ty)
        }
    }
    body.slots = slots;
    for address in &mut body.addresses {
        if let AddressBase::Slot(s) = &mut address.base {
            *s = slot_map[s.index()]
        }
    }
    for inst in &mut body.insts {
        if let Inst::StorageLive { slot } | Inst::StorageDead { slot } = inst {
            *slot = slot_map[slot.index()]
        }
    }
}

pub(super) fn calls(body: &mut Body) {
    if body.calls.is_empty() {
        body.pools.args.clear();
        return;
    }
    let mut live = vec![false; body.calls.len()];
    for inst in &body.insts {
        if let Inst::Call { call } = inst {
            live[call.index()] = true;
        }
    }
    let mut call_map = vec![CallId(0); body.calls.len()];
    let mut kept = Vec::new();
    for (i, c) in std::mem::take(&mut body.calls).into_iter().enumerate() {
        if live[i] {
            call_map[i] = CallId(kept.len() as u32);
            kept.push(c);
        }
    }
    body.calls = kept;
    let old_args = std::mem::take(&mut body.pools.args);
    body.pools.args.reserve_exact(old_args.len());
    for call in &mut body.calls {
        call.args = PoolRange::push(
            &mut body.pools.args,
            call.args.get(&old_args).unwrap().iter().copied(),
        );
    }
    for inst in &mut body.insts {
        if let Inst::Call { call } = inst {
            *call = call_map[call.index()];
        }
    }
}

#[cfg(test)]
#[path = "remap_tests.rs"]
mod tests;
