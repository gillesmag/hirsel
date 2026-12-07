//! Several loop headers may spend a single entry charge by advancing the same
//! private cursor. Its progress survives phase changes and failure transfers.
use super::*;

fn payment(
    b: &Body,
    f: &bulk::Facts<'_>,
    budget: &Debit<'_>,
) -> Result<Option<(usize, ValueId)>, Error> {
    for (i, inst) in rows(b, 0).iter().enumerate() {
        budget.check()?;
        match *inst {
            Inst::Call { call } => {
                let call = &b.calls[call.index()];
                if call.callee == Callee::Runtime(RtOp::WorkSteps)
                    && let Some([Arg::Value(units), Arg::Value(shift), Arg::Value(weight)]) =
                        call.args.get(&b.pools.args)
                    && f.constant(*shift) == Some(table::BASE64.shift.into())
                    && f.constant(*weight) == Some(table::BASE64.weight)
                    && f.constant(*units) != Some(0)
                {
                    return Ok(Some((i, *units)));
                }
                break;
            }
            Inst::Store { address, value }
                if matches!(b.addresses[address.index()].base, AddressBase::Slot(_))
                    && b.addresses[address.index()].steps.len == 0
                    && f.constant(value) == Some(0) => {}
            Inst::StackCheck { .. }
            | Inst::Address { .. }
            | Inst::Read {
                mode: ReadMode::Bits,
                ..
            }
            | Inst::Const { .. }
            | Inst::LayoutConst { .. }
            | Inst::StorageLive { .. }
            | Inst::BuiltinUse { .. } => {}
            _ => break,
        }
    }
    Ok(None)
}

// A strict comparison with a saturated subtraction leaves this much room
// for an addition, including the one unit implied by the comparison.
fn room(f: &bulk::Facts<'_>, bound: ValueId, units: ValueId) -> Option<u64> {
    if bound == units {
        return Some(1);
    }
    match f.definition(bound) {
        Some(Inst::IntArith {
            op: ArithOp::Sub,
            mode: ArithMode::Saturating,
            left,
            right,
            ..
        }) if *left == units => Some(f.constant(*right)?.saturating_add(1)),
        _ => None,
    }
}

fn advances(c: &Cursor, b: &Body, f: &bulk::Facts<'_>, latch: &[Inst], room: u64) -> bool {
    let Some(Inst::Store { address, value }) = latch.last() else {
        return false;
    };
    if *address != c.address {
        return false;
    }
    matches!(
        f.definition(*value),
        Some(Inst::IntArith {
            op: ArithOp::Add,
            mode: ArithMode::Wrapping,
            left,
            right,
            ..
        }) if c.compared(b, *left) && f.constant(*right).is_some_and(|k| (1..=room).contains(&k))
    )
}

fn writes_only_on_latches(
    b: &Body,
    f: &bulk::Facts<'_>,
    c: &Cursor,
    latches: &[bool],
    budget: &Debit<'_>,
) -> Result<bool, Error> {
    let mut initialized = false;
    for (block, &latch) in latches.iter().enumerate() {
        let instructions = rows(b, block);
        for (at, inst) in instructions.iter().enumerate() {
            budget.check()?;
            match *inst {
                Inst::Store { address, value } if address == c.address => {
                    if block == 0 && !initialized && f.constant(value) == Some(0) {
                        initialized = true;
                    } else if !latch || at + 1 != instructions.len() {
                        return Ok(false);
                    }
                }
                Inst::StorageLive { slot } if slot == c.slot && (block != 0 || initialized) => {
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
    }
    Ok(initialized)
}

// The entry's normal terminator runs after payment. All earlier failure
// transfers are conservatively treated as unpaid, including cleanup joins.
fn paid_entries(
    b: &Body,
    charge: usize,
    latches: &[bool],
    budget: &Debit<'_>,
) -> Result<bool, Error> {
    let mut pending = Vec::new();
    let mut seen = Vec::new();
    budget.reserve(&mut pending, b.blocks.len())?;
    budget.reserve(&mut seen, b.blocks.len())?;
    seen.resize(b.blocks.len(), false);
    let enqueue = |pending: &mut Vec<_>, seen: &mut [bool], next: BlockId| {
        let index = next.index();
        if !seen[index] {
            seen[index] = true;
            pending.push(index);
        }
    };
    for inst in &rows(b, 0)[..=charge] {
        budget.check()?;
        if let Some(next) = inst.fail(b) {
            enqueue(&mut pending, &mut seen, next);
        }
    }
    while let Some(block) = pending.pop() {
        budget.check()?;
        if latches[block] {
            return Ok(false);
        }
        let mut status = Ok(());
        crate::ir::for_each_successor(b, block, |next| {
            if status.is_ok() {
                status = budget.check();
                enqueue(&mut pending, &mut seen, next);
            }
        });
        status?;
    }
    Ok(true)
}

pub(super) fn paid(
    b: &Body,
    f: &bulk::Facts<'_>,
    paid: &mut [bool],
    budget: &Debit<'_>,
) -> Result<(), Error> {
    let Some((charge, units)) = payment(b, f, budget)? else {
        return Ok(());
    };
    if f.incoming(0) != 1 {
        return Ok(());
    }
    for call in &b.calls {
        budget.check()?;
        if matches!(
            call.callee,
            Callee::Runtime(
                RtOp::StepEnter | RtOp::StepEnterClamped | RtOp::StepCatch | RtOp::StepLeave
            )
        ) {
            return Ok(());
        }
    }
    let mut cursor = None;
    let mut latches = Vec::new();
    for head in 0..b.blocks.len() {
        budget.check()?;
        let Some(c) = Cursor::header(b, head) else {
            continue;
        };
        if cursor
            .as_ref()
            .is_some_and(|first: &Cursor| first.address != c.address)
        {
            continue;
        }
        let Some(room) = room(f, c.bound, units) else {
            continue;
        };
        let scratch = budget.scratch();
        let Some(phase) = c.latches(b, f, None, &scratch, |latch| {
            Ok(advances(&c, b, f, latch, room))
        })?
        else {
            continue;
        };
        if phase.is_empty() {
            continue;
        }
        if latches.is_empty() {
            budget.reserve(&mut latches, b.blocks.len())?;
            latches.resize(b.blocks.len(), false);
        }
        for block in phase {
            latches[block] = true;
        }
        cursor = Some(c);
    }
    let Some(c) = cursor else { return Ok(()) };
    if !c.private(b, budget)?
        || !writes_only_on_latches(b, f, &c, &latches, budget)?
        || !paid_entries(b, charge, &latches, budget)?
    {
        return Ok(());
    }
    for (paid, latch) in paid.iter_mut().zip(latches) {
        budget.check()?;
        *paid |= latch;
    }
    Ok(())
}
