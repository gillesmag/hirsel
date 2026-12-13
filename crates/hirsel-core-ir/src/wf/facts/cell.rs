//! A bounded induction over one private scalar cell. At a block boundary
//! retain only the upper bound. Rebuild all SSA snapshots inside the block.
//! Every incoming edge, including a failure, has to preserve the bound.
use super::*;

pub(super) fn proves(analysis: &Analysis<'_>, at: usize, debit: &Debit<'_>) -> Result<bool, Error> {
    let b = analysis.b;
    let Inst::Binary {
        op: BinaryOp::Add,
        left,
        right,
        ..
    } = b.insts[at]
    else {
        return Ok(false);
    };
    if b.insts.len() > 256
        || b.blocks.len() > 64
        || b.addresses.len() > 128
        || b.pools.arms.len() > 256
        || b.pools.args.len() > 256
        || b.pools.values.len() > 512
    {
        return Ok(false);
    }
    let Some((false, bits)) = b.values[left.index()].int() else {
        return Ok(false);
    };
    let ty = b.values[left.index()];
    let max = u64::MAX >> (64 - bits);
    let Some(stride) = analysis.init_consts[right.index()] else {
        return Ok(false);
    };
    debit.charge_members(b.insts.len() + b.addresses.len())?;
    let Some(slot) = b.insts.iter().find_map(|i| match *i {
        Inst::Read {
            result,
            address,
            mode: ReadMode::Bits,
        } if result == left => match b.addresses[address.index()].base {
            AddressBase::Slot(s) => Some(s),
            _ => None,
        },
        _ => None,
    }) else {
        return Ok(false);
    };
    if !analysis.slot_private[slot.index()]
        || b.slots[slot.index()] != PlaceTy::Value(b.values[left.index()])
    {
        return Ok(false);
    }
    let cell = |a: AddressId| analysis.addr_pl[a.index()].root == slot.index();
    for (i, a) in b.addresses.iter().enumerate() {
        if cell(AddressId(i as u32))
            && (a.steps.len != 0
                || a.base != AddressBase::Slot(slot)
                || a.ty != b.slots[slot.index()])
        {
            return Ok(false);
        }
    }
    for i in &b.insts {
        if matches!(
            i,
            Inst::Read {
                mode: ReadMode::Bits,
                ..
            } | Inst::Store { .. }
                | Inst::Address { .. }
        ) {
            continue;
        }
        let mut escape = false;
        extent::visit_operands(
            b,
            i,
            |n| {
                if n >= b.values.len() && cell(AddressId((n - b.values.len()) as u32)) {
                    escape = true
                }
            },
            |_| {},
        );
        if escape {
            return Ok(false);
        }
    }
    let mut entry = vec![None; b.blocks.len()];
    let mut queued = vec![false; b.blocks.len()];
    let mut queue = VecDeque::from([0usize]);
    entry[0] = Some(max);
    let mut seen = false;
    for _ in 0..b.blocks.len() * 16 {
        let Some(bi) = queue.pop_front() else {
            return Ok(seen);
        };
        queued[bi] = false;
        let mut upper = entry[bi].unwrap();
        let mut send = |target: BlockId, bound: u64| {
            let prev = &mut entry[target.index()];
            if prev.is_none_or(|old| old < bound) {
                *prev = Some(bound);
                if !queued[target.index()] {
                    queued[target.index()] = true;
                    queue.push_back(target.index());
                }
            }
        };
        let block = &b.blocks[bi];
        debit.charge_members(1 + block.insts.len as usize)?;
        let mut values = BTreeMap::<ValueId, u64>::new();
        let mut current = None;
        let mut test = None;
        for (k, i) in block.insts.get(&b.insts).unwrap().iter().enumerate() {
            if let Some(failure) = i.fail(b) {
                send(failure, upper)
            }
            let bound = |v: ValueId| {
                analysis.init_consts[v.index()]
                    .or_else(|| values.get(&v).copied())
                    .unwrap_or(max)
            };
            if block.insts.start as usize + k == at {
                if bound(left).checked_add(stride).is_none_or(|z| z > max) {
                    return Ok(false);
                }
                seen = true;
            }
            match *i {
                Inst::StorageLive { slot: s } | Inst::StorageDead { slot: s } if s == slot => {
                    upper = max;
                    current = None;
                    test = None;
                }
                Inst::Read {
                    result, address, ..
                } if cell(address) => {
                    values.insert(result, upper);
                    current = Some(result);
                }
                Inst::Store { value, address } if cell(address) => {
                    upper = bound(value);
                    current = Some(value);
                    test = None;
                }
                Inst::Binary {
                    op: BinaryOp::Add,
                    left,
                    right,
                    result,
                    ..
                } if b.values[result.index()] == ty => {
                    values.insert(result, bound(left).saturating_add(bound(right)).min(max));
                }
                Inst::Compare {
                    result,
                    op: CompareOp::Eq,
                    left,
                    right,
                } if current == Some(left) => {
                    test = analysis.init_consts[right.index()].map(|k| (result, k));
                }
                _ => {}
            }
        }
        if let Terminator::Branch { condition, yes, no } = b.terminators[bi]
            && let Some((v, k)) = test
            && condition == v
        {
            send(b.edges[yes.index()].target, upper.min(k));
            send(
                b.edges[no.index()].target,
                if upper == k {
                    upper.saturating_sub(1)
                } else {
                    upper
                },
            );
        } else {
            crate::ir::terminator_successors(b, bi, |target| send(target, upper));
        }
    }
    Ok(false)
}
