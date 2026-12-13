use super::*;
use hirsel_core_layout::FieldTy;

pub(super) fn paid(
    m: &Module,
    b: &Body,
    f: &bulk::Facts<'_>,
    layouts: &mut repeat::Layouts<'_, '_>,
    c: &Cursor,
    pre: usize,
    budget: &Debit<'_>,
) -> Result<bool, Error> {
    let [
        Inst::Address {
            address,
            fail: None,
        },
        Inst::Const {
            result: one,
            bits: 1,
        },
        Inst::IntArith {
            result: next,
            op: ArithOp::Add,
            mode: ArithMode::Wrapping,
            left,
            right,
            ..
        },
        Inst::Store {
            address: slot,
            value,
        },
        Inst::Drop {
            address: dropped,
            ty,
            fail: None,
        },
    ] = rows(b, c.yes)
    else {
        return Ok(false);
    };
    let place = &b.addresses[address.index()];
    let Some((carrier_addr, place_idx)) = carrier_index_target(b, *address) else {
        return Ok(false);
    };
    if place_idx != c.index
        || address != dropped
        || slot != &c.address
        || left != &c.index
        || right != one
        || value != next
        || place.ty != PlaceTy::Declared(*ty)
        || f.incoming(c.yes) != 1
        || f.incoming(c.head) != 2
        || f.incoming(pre) != 1
        || !rows(b, pre).is_empty()
        || !matches!(b.terminators[c.yes], Terminator::Jump(e) if b.edges[e.index()].target.index() == c.head)
        || !matches!(b.terminators[c.no], Terminator::Propagate)
    {
        return Ok(false);
    }
    let AddressBase::Slot(carrier_slot) = b.addresses[carrier_addr.index()].base else {
        return Ok(false);
    };
    if b.addresses[carrier_addr.index()].steps.len != 0 {
        return Ok(false);
    }
    for (success, term) in b.terminators.iter().enumerate() {
        budget.check()?;
        let init = rows(b, success);
        let (before, transferred) = match (term, init) {
            (
                Terminator::Raise {
                    cleanup: Some(t), ..
                },
                [before @ .., transfer],
            ) if t.index() == pre => (before, transfer),
            (_, [before @ .., transfer, Inst::Step { fail: Some(t) }]) if t.index() == pre => {
                (before, transfer)
            }
            _ => continue,
        };
        let Inst::Move { to, len, .. } = *transferred else {
            return Ok(false);
        };
        let bytes_val = match len {
            CopyLen::Bytes(bytes) => Some(bytes),
            CopyLen::Elements(count) if count == c.bound => None,
            _ => return Ok(false),
        };
        let dst = &b.addresses[to.index()];
        let Some((dst_carrier, dst_idx)) = carrier_index_target(b, to) else {
            return Ok(false);
        };
        if dst_carrier != carrier_addr || f.constant(dst_idx) != Some(0) || dst.ty != place.ty {
            return Ok(false);
        }
        let mut bound_data = None;
        for row in before {
            budget.check()?;
            match *row {
                Inst::Const { .. } | Inst::Address { .. } => {}
                Inst::Carrier {
                    to: c_to,
                    kind: CarrierKind::Block { block, .. },
                } if c_to == carrier_addr => {
                    bound_data = Some(block);
                }
                Inst::Call { call }
                    if b.calls[call.index()].callee == Callee::Runtime(RtOp::WorkSteps) => {}
                _ => return Ok(false),
            }
        }
        let Some(data) = bound_data else {
            return Ok(false);
        };
        if f.definition(data).is_some()
            || !unique_carrier_slot(b, carrier_slot, carrier_addr, c.no, budget)?
        {
            return Ok(false);
        }
        let Some(alloc) = f.predecessor(success) else {
            return Ok(false);
        };
        let Terminator::Branch { condition, yes, no } = b.terminators[alloc] else {
            return Ok(false);
        };
        let [
            prefix @ ..,
            Inst::Alloc {
                result,
                size,
                charge,
                kind: AllocKind::Own { edge },
                ..
            },
            Inst::Compare {
                result: ok,
                op,
                left: pointer,
                right: null,
            },
        ] = rows(b, alloc)
        else {
            return Ok(false);
        };
        let nonnull = match op {
            CompareOp::Ne => yes,
            CompareOp::Eq => no,
            _ => return Ok(false),
        };
        if *result != data
            || *size != AllocSize::Capacity(c.bound)
            || *pointer != data
            || *ok != condition
            || f.constant(*null) != Some(0)
            || b.edges[nonnull.index()].target.index() != success
            || !matches!(edge.as_ref(), FieldTy::Seq(item) if matches!(item.as_ref(), FieldTy::Inline(t) if t.0 == ty.0))
            || !matches!(rows(b,c.no), [Inst::Address {address, fail: None}, Inst::Read {address: src, result, mode: ReadMode::Take}, Inst::Free {block, charge: refund}] if address == src && result == block && refund == charge && data_word_of(b, *src, carrier_addr))
            || layouts.logical(m, *ty)?.unwrap_or(0) == 0
        {
            return Ok(false);
        }
        let (sized, needed) = match bytes_val {
            Some(bytes) => {
                let mut sized = false;
                for row in prefix {
                    budget.check()?;
                    if let Inst::Binary {
                        result,
                        op: BinaryOp::Mul,
                        left,
                        right,
                        ..
                    } = *row
                        && result == bytes
                        && left == c.bound
                        && matches!(f.definition(right), Some(Inst::LayoutConst {query: LayoutQuery::HeldSize(t), ..}) if t == ty)
                    {
                        sized = true;
                    }
                }
                (sized, f.bytes(bytes))
            }
            None => {
                let mut checked_bytes = None;
                for row in prefix {
                    budget.check()?;
                    if let Inst::Binary {
                        result,
                        op: BinaryOp::Mul,
                        left,
                        right,
                        ..
                    } = *row
                        && left == c.bound
                        && matches!(f.definition(right), Some(Inst::LayoutConst {query: LayoutQuery::HeldSize(t), ..}) if t == ty)
                    {
                        checked_bytes = Some(result);
                    }
                }
                if let Some(bytes) = checked_bytes {
                    (true, f.bytes(bytes))
                } else {
                    return Ok(false);
                }
            }
        };
        return Ok(sized
            && starts_at_zero(b, f, c, alloc, prefix, budget)?
            && f.prepaid(b, alloc, prefix.len(), needed, None, table::COPY, budget)?
            && c.private(b, budget)?);
    }
    Ok(false)
}

fn starts_at_zero<'b>(
    b: &'b Body,
    f: &bulk::Facts<'_>,
    c: &Cursor,
    mut block: usize,
    mut instructions: &'b [Inst],
    budget: &Debit<'_>,
) -> Result<bool, Error> {
    for _ in 0..=b.blocks.len() {
        budget.check()?;
        for row in instructions.iter().rev() {
            budget.check()?;
            match *row {
                Inst::Store { address, value } if address == c.address => {
                    return Ok(f.constant(value) == Some(0));
                }
                Inst::StorageLive { slot } | Inst::StorageDead { slot } if slot == c.slot => {
                    return Ok(false);
                }
                Inst::Read {
                    address,
                    mode: ReadMode::Take,
                    ..
                } if address == c.address => {
                    return Ok(false);
                }
                _ => {}
            }
        }
        let Some(pred) = f.predecessor(block) else {
            return Ok(false);
        };
        block = pred;
        instructions = rows(b, block);
    }
    Ok(false)
}

fn carrier_index_target(b: &Body, a: AddressId) -> Option<(AddressId, ValueId)> {
    let info = b.addresses.get(a.index())?;
    let AddressBase::Address(carrier) = info.base else {
        return None;
    };
    let steps = info.steps.get(&b.pools.steps)?;
    match steps {
        [Step::Deref, Step::Index(idx)] | [Step::Field(0), Step::Deref, Step::Index(idx)] => {
            Some((carrier, *idx))
        }
        _ => None,
    }
}

fn data_word_of(b: &Body, word: AddressId, carrier: AddressId) -> bool {
    let a = &b.addresses[word.index()];
    a.base == AddressBase::Address(carrier)
        && matches!(
            a.steps.get(&b.pools.steps),
            Some([Step::Seq(SeqWord::Data)] | [Step::Field(0), Step::Seq(SeqWord::Data)])
        )
}

fn unique_carrier_slot(
    b: &Body,
    slot: SlotId,
    carrier_addr: AddressId,
    done: usize,
    budget: &Debit<'_>,
) -> Result<bool, Error> {
    let n = b.values.len();
    let in_place = |a: usize| -> bool {
        let mut a = AddressId(a as u32);
        loop {
            let info = &b.addresses[a.index()];
            if info
                .steps
                .get(&b.pools.steps)
                .unwrap_or_default()
                .contains(&Step::Deref)
            {
                return false;
            }
            match info.base {
                AddressBase::Slot(s) => return s == slot,
                AddressBase::Address(x) => a = x,
                AddressBase::Value(_) => return false,
            }
        }
    };
    let mut writes = 0usize;
    for (index, inst) in b.insts.iter().enumerate() {
        budget.check()?;
        let mut touched = false;
        crate::extent::visit_operands(b, inst, |u| touched |= u >= n && in_place(u - n), |_| {});
        if !touched {
            continue;
        }
        match *inst {
            Inst::Carrier { to, .. } if to == carrier_addr => writes += 1,
            Inst::Address { .. } => {}
            Inst::Read { mode, .. } if mode != ReadMode::Take => {}
            Inst::Read {
                address,
                mode: ReadMode::Take,
                ..
            } if data_word_of(b, address, carrier_addr)
                && b.blocks.iter().enumerate().any(|(i, block)| {
                    (block.insts.start as usize..(block.insts.start + block.insts.len) as usize)
                        .contains(&index)
                        && (i == done || matches!(b.terminators[i], Terminator::Propagate))
                        && matches!(
                            rows(b, i),
                            [Inst::Address { .. }, Inst::Read { .. }, Inst::Free { .. }]
                        )
                }) => {}
            _ => return Ok(false),
        }
    }
    Ok(writes == 1)
}
