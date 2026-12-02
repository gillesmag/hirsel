//! A snapshot of a frozen incoming carrier can read the carrier directly until return.
use super::*;
use hirsel_core_layout::{Layout, RecipeRow, Repr};
use std::borrow::Cow;

/// Remove whole-record loads into private read-only homes before native ABI lowering.
pub fn forward_inputs<'a>(mut module: Cow<'a, Module>, recipes: &[RecipeRow]) -> Cow<'a, Module> {
    for index in 0..module.functions.len() {
        let f = &module.functions[index];
        let Some(body) = &f.body else { continue };
        let signature = &module.signatures[f.signature.index()];
        if let Some(rewritten) = forward_body(&module, recipes, signature, body) {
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
    let entry = body.blocks.first()?;
    let params = entry.params.get(&body.pools.values)?;

    let mut inputs = HashMap::new();
    for (&value, param) in params[usize::from(sig.dest.is_some())..]
        .iter()
        .zip(&sig.params)
    {
        if let Param::Address {
            place: PlaceTy::Declared(ty),
            loan: Loan::Take | Loan::View,
        } = *param
            && matches!(m.types[ty.index()].repr, Repr::Own)
            && let Layout::Fixed(f) = &recipes[ty.index()].layout
            && f.size > native_layout::REGISTER_RECORD_BYTES
        {
            inputs.insert(value, (ty, f.size));
        }
    }
    if inputs.is_empty() || body.slots.is_empty() {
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
    let mut candidates = HashMap::new();
    let mut dependencies = Vec::new();
    for (j, inst) in entry.insts.get(&body.insts)?.iter().enumerate() {
        match *inst {
            Inst::Pointer { result, address } => pointers[result.index()] = Some(address),
            Inst::Copy { to, from, bytes } => {
                let source = return_slots::whole_base(body, &pointers, from);
                let (input, parent) = match source {
                    Some(AddressBase::Value(v)) if inputs.contains_key(&v) => (v, None),
                    Some(AddressBase::Slot(s)) => {
                        let Some(&(v, _)) = candidates.get(&s) else {
                            continue;
                        };
                        (v, Some(s))
                    }
                    _ => continue,
                };
                let (ty, size) = inputs[&input];
                let Some(AddressBase::Slot(slot)) = return_slots::whole_base(body, &pointers, to)
                else {
                    continue;
                };
                let place = PlaceTy::Declared(ty);
                if body.addresses[from.index()].ty == place
                    && body.addresses[to.index()].ty == place
                    && body.slots[slot.index()] == place
                    && constants[bytes.index()] == Some(size)
                {
                    candidates.insert(slot, (input, entry.insts.start as usize + j));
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
    // A value-rooted address carries its declared row at the empty projection.
    // Keep slot roots which form compound projections directly.
    for address in &body.addresses {
        if address.steps.len != 0
            && let AddressBase::Slot(slot) = address.base
        {
            candidates.remove(&slot);
        }
    }
    if candidates.is_empty() || !predecessors(body)[0].is_empty() {
        return None;
    }
    let mut frozen = HashMap::new();
    candidates.retain(|_, (input, _)| {
        *frozen
            .entry(*input)
            .or_insert_with(|| read_only(body, &m.signatures, *input))
    });
    let from = provenance(body, &m.signatures);
    for (block_index, block) in body.blocks.iter().enumerate() {
        for (offset, inst) in block.insts.get(&body.insts)?.iter().enumerate() {
            let at = block.insts.start as usize + offset;
            // Address formation and edge arguments preserve provenance. Every other use
            // must read bytes. A call, stored pointer or finalizer may observe the address.
            if let Inst::Address { address, .. } = *inst {
                let info = &body.addresses[address.index()];
                if !info.steps.get(&body.pools.steps)?.contains(&Step::Deref) {
                    continue;
                }
                for &s in &from[body.values.len() + address.index()] {
                    if candidates
                        .get(&SlotId(s))
                        .is_some_and(|&(_, init)| block_index == 0 && at < init)
                    {
                        candidates.remove(&SlotId(s));
                    }
                }
                continue;
            }
            if matches!(inst, Inst::Pointer { .. }) {
                continue;
            }
            visit_operands(
                body,
                inst,
                |u| {
                    for &s in &from[u] {
                        let slot = SlotId(s);
                        if let Some(&(_, init)) = candidates.get(&slot) {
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
                candidates.remove(&SlotId(s));
            }
        });
    }
    if candidates.is_empty() {
        return None;
    }
    // A failure before initialization can enter another block. A reusable carrier must
    // dominate every read on that path too.
    let earliest_failure = entry
        .insts
        .get(&body.insts)?
        .iter()
        .position(|inst| inst.fail(body).is_some())
        .map(|i| entry.insts.start as usize + i);
    candidates.retain(|_, (_, init)| earliest_failure.is_none_or(|fail| *init < fail));
    for (parent, child) in dependencies {
        if !candidates.contains_key(&parent) {
            candidates.remove(&child);
        }
    }
    if candidates.is_empty() {
        return None;
    }
    let mut b = body.clone();
    for address in &mut b.addresses {
        if let AddressBase::Slot(slot) = address.base
            && let Some(&(input, _)) = candidates.get(&slot)
        {
            address.base = AddressBase::Value(input);
        }
    }
    let omit: HashSet<_> = candidates.values().map(|&(_, at)| at).collect();
    let mut insts = Vec::with_capacity(b.insts.len());
    let mut anchors = Vec::with_capacity(b.inst_anchors.len());
    for block in &mut b.blocks {
        let start = insts.len();
        for j in block.insts.start..block.insts.start + block.insts.len {
            if !omit.contains(&(j as usize)) {
                insts.push(b.insts[j as usize].clone());
                anchors.push(b.inst_anchors[j as usize]);
            }
        }
        block.insts = PoolRange::new(start as u32, (insts.len() - start) as u32);
    }
    b.insts = insts;
    b.inst_anchors = anchors;
    Some(b)
}

/// Every derived address of this formal is used only to access its bytes.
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
        // Edge arguments are followed through their parameters by provenance.
        matches!(
            t,
            Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. }
        ) || !terminator_uses(b, bi).into_iter().any(names_formal)
    })
}
