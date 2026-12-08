//! Coalesce private aggregate construction slots with the FORM result loan.
use super::*;

/// Slots constructed in the result loan and the whole-slot copies this removes.
#[derive(Default)]
pub struct ReturnSlots {
    pub slots: Vec<bool>,
    pub copies: Vec<bool>,
}

/// The base of a whole place, following only address-preserving definitions.
/// In particular a block parameter may also receive a non-slot pointer.
pub(super) fn whole_base(
    b: &Body,
    pointers: &[Option<AddressId>],
    mut a: AddressId,
) -> Option<AddressBase> {
    for _ in 0..b.addresses.len() {
        let info = &b.addresses[a.index()];
        if info.steps.len != 0 {
            break;
        }
        a = match info.base {
            s @ AddressBase::Slot(_) => return Some(s),
            AddressBase::Address(a) => a,
            AddressBase::Value(v) => match pointers[v.index()] {
                Some(a) => a,
                None => return Some(info.base),
            },
        };
    }
    None
}

impl ReturnSlots {
    /// FORM lends an exclusive result place. Other inputs cannot reach it
    /// unless the body passes its pointer on. An escape keeps the temporary.
    /// A read or write through a known alias between construction and return
    /// also keeps it: an early field store could change a later operand.
    pub fn new(
        b: &Body,
        signatures: &[Signature],
        ty: TypeId,
        bytes: u64,
        constants: &[Option<u64>],
        order: &[usize],
    ) -> Self {
        let place = PlaceTy::Declared(ty);
        if b.edges.iter().any(|e| e.target.index() == 0) {
            return Self::default();
        }
        let dest = b.blocks[0].params.get(&b.pools.values).unwrap()[0];
        let mut ends = Vec::new();
        for (bi, block) in b.blocks.iter().enumerate() {
            if !matches!(b.terminators[bi], Terminator::Return(_)) {
                continue;
            }
            let code = block.insts.get(&b.insts).unwrap();
            let last = code
                .iter()
                .rposition(|i| !matches!(i, Inst::StorageDead { .. }));
            if let Some(j) = last
                && let Inst::Copy {
                    to,
                    from,
                    bytes: size,
                } = code[j]
                && b.addresses[to.index()].ty == place
                && b.addresses[from.index()].ty == place
                && constants[size.index()] == Some(bytes)
            {
                ends.push((block.insts.start as usize + j, to, from));
            }
        }
        if ends.is_empty() {
            return Self::default();
        }
        let mut pointers = vec![None; b.values.len()];
        for inst in &b.insts {
            if let Inst::Pointer { result, address } = *inst {
                pointers[result.index()] = Some(address);
            }
        }
        let mut publication = vec![None; b.insts.len()];
        let mut slots = vec![false; b.slots.len()];
        for (at, to, from) in ends {
            if whole_base(b, &pointers, to) == Some(AddressBase::Value(dest))
                && let Some(AddressBase::Slot(slot)) = whole_base(b, &pointers, from)
                && b.slots[slot.index()] == place
            {
                slots[slot.index()] = true;
                publication[at] = Some(slot);
            }
        }
        if !slots.contains(&true) {
            return Self::default();
        }
        let n = b.values.len();
        let out = b.slots.len() as u32;
        let from = provenance_with_result(b, signatures, Some(dest));
        let mut next = vec![None; b.blocks.len()];
        for &bi in order.iter().rev() {
            // A write may use the result place only if every continuation
            // publishes that slot. A different return, failure or backedge
            // keeps potentially interfering constructions in their own slots.
            let targets = targets(b, bi);
            let mut pending = targets.first().and_then(|&t| next[t]);
            if !targets.iter().all(|&t| next[t] == pending) {
                pending = None;
            }
            let mut escapes = false;
            if !matches!(
                b.terminators[bi],
                Terminator::Jump(_) | Terminator::Branch { .. } | Terminator::Switch { .. }
            ) {
                // Edge arguments stay in provenance through their block parameters.
                visit_terminator_uses(b, bi, |u| {
                    for &s in &from[u] {
                        if s == out {
                            escapes = true;
                        } else {
                            slots[s as usize] = false;
                        }
                    }
                });
            }
            let block = &b.blocks[bi];
            for (j, inst) in block.insts.get(&b.insts).unwrap().iter().enumerate().rev() {
                if let Some(s) = publication[block.insts.start as usize + j] {
                    pending = Some(s);
                    continue;
                }
                if inst.can_fail(b) {
                    pending = None;
                }
                let write = match *inst {
                    Inst::Pointer { .. } => continue,
                    Inst::Address { address, .. } => {
                        // Dereferencing reads the original place before the
                        // projected address starts naming the pointee.
                        if b.addresses[address.index()]
                            .steps
                            .get(&b.pools.steps)
                            .unwrap()
                            .contains(&Step::Deref)
                            && from[n + address.index()].contains(&out)
                        {
                            pending = None;
                        }
                        continue;
                    }
                    Inst::Store { address, .. } | Inst::SetCase { address, .. } => Some(address),
                    Inst::Copy { to, .. }
                    | Inst::Move { to, .. }
                    | Inst::PutLanes { to, .. }
                    | Inst::Closure { to, .. }
                    | Inst::Carrier { to, .. } => Some(to),
                    _ => None,
                };
                let to = write.map(|a| n + a.index());
                let memory_access =
                    to.is_some() || matches!(inst, Inst::Read { .. } | Inst::Case { .. });
                visit_operands(
                    b,
                    inst,
                    |u| {
                        for &s in &from[u] {
                            if s == out {
                                pending = None;
                                // An address operand of a load/store is consumed
                                // here. A stored pointer or call argument may escape.
                                escapes |= u < n
                                    || !memory_access
                                    || (Some(u) != to
                                        && matches!(
                                            inst,
                                            Inst::Carrier {
                                                kind: CarrierKind::Frame { .. }
                                                    | CarrierKind::Slice { .. },
                                                ..
                                            }
                                        ));
                            } else if Some(u) != to {
                                slots[s as usize] = false;
                            }
                        }
                    },
                    |_| {},
                );
                if let Some(u) = to {
                    for &s in &from[u] {
                        if s != out && pending != Some(SlotId(s)) {
                            slots[s as usize] = false;
                        }
                    }
                }
            }
            if escapes {
                return Self::default();
            }
            next[bi] = pending;
        }
        let copies = publication
            .into_iter()
            .map(|s| s.is_some_and(|s| slots[s.index()]))
            .collect();
        Self { slots, copies }
    }
}
