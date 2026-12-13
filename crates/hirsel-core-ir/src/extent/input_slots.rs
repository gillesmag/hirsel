use super::*;
use hirsel_core_layout::{Layout, RecipeRow, Repr};
use std::borrow::Cow;

pub fn forward_inputs<'a>(mut module: Cow<'a, Module>, recipes: &[RecipeRow]) -> Cow<'a, Module> {
    for index in 0..module.functions.len() {
        let f = &module.functions[index];
        let Some(body) = &f.body else { continue };
        let signature = &module.signatures[f.signature.index()];
        if let Some(rewritten) = forward_body_with_mode(&module, recipes, signature, body, true) {
            module.to_mut().functions[index].body = Some(rewritten);
        }
    }
    module
}

pub(super) fn forward_body(
    m: &Module,
    recipes: &[RecipeRow],
    sig: &Signature,
    body: &Body,
) -> Option<Body> {
    forward_body_with_mode(m, recipes, sig, body, false)
}

fn call_view_only(b: &Body, signatures: &[Signature], call: CallId, u: usize) -> bool {
    let n = b.values.len();
    if u < n {
        return false;
    }
    let addr = AddressId((u - n) as u32);
    let site = &b.calls[call.index()];
    if matches!(site.callee, Callee::Closure(c) if c == addr) {
        return false;
    }
    let Some(sig) = signatures.get(site.signature.index()) else {
        return false;
    };
    let dest = usize::from(sig.dest.is_some());
    let skip = usize::from(matches!(site.callee, Callee::Closure(_)));
    let args = site.args.get(&b.pools.args).unwrap_or_default();
    let mut matched = false;
    for (i, &arg) in args.iter().enumerate() {
        if arg != Arg::Address(addr) {
            continue;
        }
        if i < dest {
            return false;
        }
        let param_idx = i - dest + skip;
        let Some(Param::Address {
            loan: Loan::View, ..
        }) = sig.params.get(param_idx)
        else {
            return false;
        };
        if sig.returns_pointer() || sig.result_keeps(param_idx) {
            return false;
        }
        matched = true;
    }
    matched
}

fn forward_body_with_mode(
    m: &Module,
    recipes: &[RecipeRow],
    sig: &Signature,
    body: &Body,
    allow_take_inplace: bool,
) -> Option<Body> {
    let entry = body.blocks.first()?;
    let params = entry.params.get(&body.pools.values)?;

    let mut inputs = HashMap::new();
    for (&value, param) in params[usize::from(sig.dest.is_some())..]
        .iter()
        .zip(&sig.params)
    {
        if let Param::Address {
            place: PlaceTy::Declared(ty),
            loan: loan @ (Loan::Take | Loan::View),
        } = *param
            && matches!(m.types[ty.index()].repr, Repr::Own)
            && let Layout::Fixed(f) = &recipes[ty.index()].layout
            && f.size > native_layout::REGISTER_RECORD_BYTES
        {
            inputs.insert(value, (ty, f.size, loan));
        }
    }
    if inputs.is_empty() || body.slots.is_empty() {
        return None;
    }
    if !predecessors(body)[0].is_empty() {
        return None;
    }
    let mut constants = failure::constants(body);
    for inst in &body.insts {
        if let Inst::LayoutConst {
            result,
            query: LayoutQuery::HeldSize(t),
        } = *inst
        {
            constants[result.index()] = Some(LayoutQuery::HeldSize(t).native(&m.types, recipes));
        }
    }
    let mut pointers = vec![None; body.values.len()];
    let mut candidates: HashMap<SlotId, (ValueId, usize, bool)> = HashMap::new();
    let mut dependencies = Vec::new();
    for (j, inst) in entry.insts.get(&body.insts)?.iter().enumerate() {
        match *inst {
            Inst::Pointer { result, address } => pointers[result.index()] = Some(address),
            Inst::Copy { to, from, len, .. } => {
                let source = return_slots::whole_base(body, &pointers, from);
                let (input, parent) = match source {
                    Some(AddressBase::Value(v)) if inputs.contains_key(&v) => (v, None),
                    Some(AddressBase::Slot(s)) => {
                        let Some(&(v, _, _)) = candidates.get(&s) else {
                            continue;
                        };
                        (v, Some(s))
                    }
                    _ => continue,
                };
                let (ty, size, _) = inputs[&input];
                let Some(AddressBase::Slot(slot)) = return_slots::whole_base(body, &pointers, to)
                else {
                    continue;
                };
                let place = PlaceTy::Declared(ty);
                let len_ok = match len {
                    CopyLen::Whole => true,
                    CopyLen::Bytes(bytes) => constants[bytes.index()] == Some(size),
                    CopyLen::Elements(_) => false,
                };
                if body.addresses[from.index()].ty == place
                    && body.addresses[to.index()].ty == place
                    && body.slots[slot.index()] == place
                    && len_ok
                    && !candidates.contains_key(&slot)
                {
                    candidates.insert(
                        slot,
                        (input, entry.insts.start as usize + j, parent.is_none()),
                    );
                    if let Some(parent) = parent {
                        dependencies.push((parent, slot));
                    }
                }
            }
            _ => {}
        }
    }
    if candidates.is_empty() {
        return None;
    }

    // A failure before initialization can enter another block. A forwarded home
    // must dominate every use on failure paths too.
    let earliest_failure = entry
        .insts
        .get(&body.insts)?
        .iter()
        .position(|inst| inst.fail(body).is_some())
        .map(|i| entry.insts.start as usize + i);
    candidates.retain(|_, (_, init, _)| earliest_failure.is_none_or(|fail| *init < fail));

    // Never forward a slot that holds a frame-admitted obligation or is re-begun
    // outside block 0 before its entry copy.
    let mut forbidden = vec![false; body.slots.len()];
    let from = provenance(body, &m.signatures);
    for address in body.frame_obligations() {
        for &s in &from[body.values.len() + address.index()] {
            forbidden[s as usize] = true;
        }
    }
    for (block_index, block) in body.blocks.iter().enumerate() {
        for (offset, inst) in block.insts.get(&body.insts)?.iter().enumerate() {
            let at = block.insts.start as usize + offset;
            if let Inst::StorageLive { slot } = *inst
                && let Some(&(_, init, _)) = candidates.get(&slot)
                && (block_index != 0 || at > init)
            {
                forbidden[slot.index()] = true;
            }
        }
    }
    candidates.retain(|slot, _| !forbidden[slot.index()]);
    if candidates.is_empty() {
        return None;
    }

    let mut exclusive_slots: HashSet<SlotId> = HashSet::new();
    if allow_take_inplace {
        let mut input_candidate_count: HashMap<ValueId, usize> = HashMap::new();
        for &(input, _, _) in candidates.values() {
            *input_candidate_count.entry(input).or_default() += 1;
        }
        for (&slot, &(input, init, direct)) in &candidates {
            if !direct || input_candidate_count[&input] != 1 {
                continue;
            }
            let (ty, _, loan) = inputs[&input];
            if loan != Loan::Take || recipes[ty.index()].plain {
                continue;
            }
            if !input_only_copied_at(body, &m.signatures, input, init) {
                continue;
            }
            if slot_used_before_init(body, &from, slot, init) {
                continue;
            }
            exclusive_slots.insert(slot);
        }
    }

    let mut frozen = HashMap::new();
    candidates.retain(|slot, (input, _, _)| {
        exclusive_slots.contains(slot)
            || *frozen
                .entry(*input)
                .or_insert_with(|| read_only(body, &m.signatures, *input))
    });
    for (block_index, block) in body.blocks.iter().enumerate() {
        for (offset, inst) in block.insts.get(&body.insts)?.iter().enumerate() {
            let at = block.insts.start as usize + offset;
            if let Inst::Address { address, .. } = *inst {
                let info = &body.addresses[address.index()];
                if !info.steps.get(&body.pools.steps)?.contains(&Step::Deref) {
                    continue;
                }
                for &s in &from[body.values.len() + address.index()] {
                    let slot = SlotId(s);
                    if !exclusive_slots.contains(&slot)
                        && candidates
                            .get(&slot)
                            .is_some_and(|&(_, init, _)| block_index == 0 && at < init)
                    {
                        candidates.remove(&slot);
                    }
                }
                continue;
            }
            if matches!(
                inst,
                Inst::Pointer { .. } | Inst::StorageLive { .. } | Inst::StorageDead { .. }
            ) {
                continue;
            }
            visit_operands(
                body,
                inst,
                |u| {
                    for &s in &from[u] {
                        let slot = SlotId(s);
                        if exclusive_slots.contains(&slot) {
                            continue;
                        }
                        if let Some(&(input, init, _)) = candidates.get(&slot) {
                            let (_, _, loan) = inputs[&input];
                            let read = match *inst {
                                Inst::Read {
                                    address,
                                    mode: ReadMode::Bits,
                                    ..
                                }
                                | Inst::Case { address, .. } => {
                                    u == body.values.len() + address.index()
                                }
                                Inst::Copy { from, to, .. } => {
                                    from != to && u == body.values.len() + from.index()
                                }
                                Inst::Call { call } => call_view_only(body, &m.signatures, call, u),
                                Inst::Drop { address, .. } => {
                                    loan == Loan::Take && u == body.values.len() + address.index()
                                }
                                _ => false,
                            };
                            if init != at && (!read || (block_index == 0 && at < init)) {
                                candidates.remove(&slot);
                            }
                        }
                    }
                },
                |_| {},
            );
        }
        visit_terminator_uses(body, block_index, |u| {
            for &s in &from[u] {
                let slot = SlotId(s);
                if !exclusive_slots.contains(&slot) {
                    candidates.remove(&slot);
                }
            }
        });
    }
    if candidates.is_empty() {
        return None;
    }
    for (parent, child) in dependencies {
        if !candidates.contains_key(&parent) {
            candidates.remove(&child);
        }
    }
    if candidates.is_empty() {
        return None;
    }

    let mut b = body.clone();
    let mut root_addrs: HashMap<ValueId, AddressId> = HashMap::new();
    let mut entry_prefix: Vec<Inst> = Vec::new();
    let mut next_addr = b.addresses.len() as u32;
    for address in &mut b.addresses {
        if let AddressBase::Slot(slot) = address.base
            && let Some(&(input, _, _)) = candidates.get(&slot)
        {
            if address.steps.len == 0 {
                address.base = AddressBase::Value(input);
            } else {
                let root = *root_addrs.entry(input).or_insert_with(|| {
                    let id = AddressId(next_addr);
                    next_addr += 1;
                    entry_prefix.push(Inst::Address {
                        address: id,
                        fail: None,
                    });
                    id
                });
                address.base = AddressBase::Address(root);
            }
        }
    }
    if !root_addrs.is_empty() {
        let mut ordered: Vec<(AddressId, ValueId)> =
            root_addrs.iter().map(|(&v, &a)| (a, v)).collect();
        ordered.sort_by_key(|&(a, _)| a.0);
        for (expected, input) in ordered {
            debug_assert_eq!(expected.0 as usize, b.addresses.len());
            let ty = inputs[&input].0;
            b.addresses.push(AddressInfo {
                base: AddressBase::Value(input),
                steps: PoolRange::EMPTY,
                ty: PlaceTy::Declared(ty),
            });
        }
    }
    let omit: HashSet<_> = candidates.values().map(|&(_, at, _)| at).collect();
    let mut insts = Vec::with_capacity(b.insts.len() + entry_prefix.len());
    let mut anchors = Vec::with_capacity(b.inst_anchors.len() + entry_prefix.len());
    for (bi, block) in b.blocks.iter_mut().enumerate() {
        let start = insts.len();
        if bi == 0 && !entry_prefix.is_empty() {
            for inst in &entry_prefix {
                insts.push(inst.clone());
                anchors.push(None);
            }
        }
        for j in block.insts.start..block.insts.start + block.insts.len {
            let idx = j as usize;
            if omit.contains(&idx) {
                continue;
            }
            if matches!(
                b.insts[idx],
                Inst::StorageLive { slot } | Inst::StorageDead { slot }
                    if candidates.contains_key(&slot)
            ) {
                continue;
            }
            insts.push(b.insts[idx].clone());
            anchors.push(b.inst_anchors[idx]);
        }
        block.insts = PoolRange::new(start as u32, (insts.len() - start) as u32);
    }
    b.insts = insts;
    b.inst_anchors = anchors;
    Some(b)
}

fn input_only_copied_at(b: &Body, signatures: &[Signature], input: ValueId, init: usize) -> bool {
    let from = provenance_with_result(b, signatures, Some(input));
    let tag = b.slots.len() as u32;
    let names_input = |u: usize| from[u].contains(&tag);
    for (bi, block) in b.blocks.iter().enumerate() {
        let insts = block.insts.get(&b.insts).unwrap_or_default();
        for (offset, inst) in insts.iter().enumerate() {
            let at = block.insts.start as usize + offset;
            if at == init {
                continue;
            }
            if matches!(inst, Inst::Pointer { .. }) {
                continue;
            }
            if let Inst::Address { address, .. } = *inst {
                let has_deref = b.addresses[address.index()]
                    .steps
                    .get(&b.pools.steps)
                    .is_some_and(|s| s.contains(&Step::Deref));
                if has_deref && names_input(b.values.len() + address.index()) {
                    return false;
                }
                continue;
            }
            let mut used = false;
            visit_operands(
                b,
                inst,
                |u| {
                    if names_input(u) {
                        used = true;
                    }
                },
                |_| {},
            );
            if used {
                return false;
            }
        }
        if terminator_uses(b, bi).into_iter().any(names_input) {
            return false;
        }
    }
    true
}

fn slot_used_before_init(b: &Body, from: &[Vec<u32>], slot: SlotId, init: usize) -> bool {
    let block = &b.blocks[0];
    let insts = block.insts.get(&b.insts).unwrap_or_default();
    for (offset, inst) in insts.iter().enumerate() {
        let at = block.insts.start as usize + offset;
        if at >= init {
            break;
        }
        if matches!(inst, Inst::StorageLive { .. } | Inst::Pointer { .. }) {
            continue;
        }
        if let Inst::Address { address, .. } = *inst {
            let has_deref = b.addresses[address.index()]
                .steps
                .get(&b.pools.steps)
                .is_some_and(|s| s.contains(&Step::Deref));
            if has_deref && from[b.values.len() + address.index()].contains(&slot.0) {
                return true;
            }
            continue;
        }
        let mut used = false;
        visit_operands(
            b,
            inst,
            |u| {
                if from[u].contains(&slot.0) {
                    used = true;
                }
            },
            |_| {},
        );
        if used {
            return true;
        }
    }
    false
}

pub(super) fn read_only(b: &Body, signatures: &[Signature], formal: ValueId) -> bool {
    let from = provenance_with_result(b, signatures, Some(formal));
    let names_formal = |u: usize| from[u].contains(&(b.slots.len() as u32));
    let n = b.values.len();
    for inst in &b.insts {
        if matches!(inst, Inst::Pointer { .. } | Inst::Address { .. }) {
            continue;
        }
        let mut valid = true;
        visit_operands(
            b,
            inst,
            |u| {
                if names_formal(u) {
                    valid &= match *inst {
                        Inst::Read {
                            address,
                            mode: ReadMode::Bits,
                            ..
                        }
                        | Inst::Case { address, .. } => u == n + address.index(),
                        Inst::Copy { from, to, .. } => u == n + from.index() && from != to,
                        Inst::Call { call } => call_view_only(b, signatures, call, u),
                        _ => false,
                    };
                }
            },
            |_| {},
        );
        if !valid {
            return false;
        }
    }
    b.terminators.iter().enumerate().all(|(bi, t)| {
        matches!(
            t,
            Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. }
        ) || !terminator_uses(b, bi).into_iter().any(names_formal)
    })
}
