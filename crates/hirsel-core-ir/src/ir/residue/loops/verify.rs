use super::*;

pub(crate) fn verify(m: &Module, b: &Body) -> Result<(), String> {
    let invalid = || "loop reservation does not cover its fast path".to_string();
    let constants = failure::constants(b);
    let locals = body::isolated_locals(b);
    let membership = headers(b);
    let catalog = Counted::catalog(b, &constants, &locals, &membership);
    let mut incoming = vec![BTreeSet::new(); b.blocks.len()];
    let mut guards = BTreeMap::new();
    let mut refunds = BTreeSet::new();
    for (i, block) in b.blocks.iter().enumerate() {
        for_each_successor(b, i, |j| {
            incoming[j.index()].insert(i);
        });
        for inst in block.insts.get(&b.insts).unwrap() {
            if let Inst::Call { call } = inst
                && matches!(
                    b.calls[call.index()].callee,
                    Callee::Runtime(RtOp::ReserveSteps | RtOp::RefundSteps)
                )
                && guards.insert(*call, i).is_some()
            {
                return Err(invalid());
            }
        }
    }
    for (i, call) in b.calls.iter().enumerate() {
        if call.callee != Callee::Runtime(RtOp::ReserveSteps) {
            continue;
        }
        let call_id = CallId(i as u32);
        let admission = *guards.get(&call_id).ok_or_else(invalid)?;
        let [grant] = call.results.get(&b.pools.values).ok_or_else(invalid)? else {
            return Err(invalid());
        };
        let mut dispatches = b.terminators.iter().enumerate().filter_map(|(i, t)|
            matches!(t, Terminator::Branch {condition,yes,..} if condition == grant && b.edges[yes.index()].target.index() == i+1).then_some(i));
        let g = dispatches.next().ok_or_else(invalid)?;
        if dispatches.next().is_some() {
            return Err(invalid());
        }
        let fast = g + 1;
        let Terminator::Branch { no, .. } = b.terminators[g] else {
            return Err(invalid());
        };
        let slow = &b.edges[no.index()];
        let Some(Inst::IntArith { result, .. } | Inst::Read { result, .. }) =
            b.blocks[g].insts.get(&b.insts).and_then(|r| r.first())
        else {
            return Err(invalid());
        };
        let first_address = b.blocks[fast..]
            .iter()
            .flat_map(|block| block.insts.get(&b.insts).unwrap())
            .find_map(|i| {
                if let Inst::Address { address, .. } = i {
                    Some(address.0)
                } else {
                    None
                }
            })
            .unwrap_or(0);
        let p = Placement {
            guard: g,
            first_value: result.0,
            first_address,
            call: call_id,
        };
        let direct = call.args.get(&b.pools.args);
        let (v, checked): (Version, BTreeSet<usize>) =
            if let Some(q) = catalog.get(&slow.target.index()) {
                if !confined(b, q) {
                    return Err(invalid());
                }
                let mut v = Version::derive(
                    m,
                    b,
                    q,
                    slow.args.get(&b.pools.values).unwrap(),
                    &constants,
                    &p,
                )
                .ok_or_else(invalid)?;
                if g != admission {
                    prefix::verify(m, b, q, g, admission, call_id, &v, &constants)
                        .ok_or_else(invalid)?;
                    v.blocks[0].rows.pop();
                } else if direct != Some(&[Arg::Value(v.count), Arg::Value(v.eligible)][..]) {
                    return Err(invalid());
                }
                (v, q.path.iter().copied().chain([q.header]).collect())
            } else {
                let header = slow.target.index();
                let t = Triangle::find(b, header, &constants, &locals, &membership, &catalog)
                    .ok_or_else(invalid)?;
                let v = t
                    .derive(m, b, &constants, &locals, &p)
                    .ok_or_else(invalid)?;
                let checked = t.blocks();
                if g != admission
                    || !private(b, &checked)
                    || direct != Some(&[Arg::Value(v.count), Arg::Value(v.eligible)][..])
                {
                    return Err(invalid());
                }
                (v, checked)
            };
        let end = g + v.blocks.len();
        if end > b.blocks.len() || checked.iter().any(|i| (g..end).contains(i)) {
            return Err(invalid());
        }
        for (k, &(block, amount)) in v.refunds.iter().enumerate() {
            let refund = CallId(call_id.0 + 1 + k as u32);
            let call = b.calls.get(refund.index()).ok_or_else(invalid)?;
            if guards.get(&refund) != Some(&(g + block))
                || call.callee != Callee::Runtime(RtOp::RefundSteps)
                || call.args.get(&b.pools.args) != Some(&[Arg::Value(amount)][..])
                || !refunds.insert(refund)
            {
                return Err(invalid());
            }
        }
        let mut expected = vec![BTreeSet::new(); v.blocks.len()];
        for (i, block) in v.blocks.iter().enumerate() {
            let mut record = |edge: &EdgeTo| {
                if let Some(offset) = edge.target.index().checked_sub(g)
                    && let Some(pred) = expected.get_mut(offset)
                {
                    pred.insert(g + i);
                }
            };
            match &block.end {
                End::Jump(e) => record(e),
                End::Branch(_, y, n) => {
                    record(y);
                    record(n);
                }
                End::Unreachable => {}
            }
        }
        if incoming.get(fast..end) != Some(&expected[1..]) {
            return Err(invalid());
        }
        let first = p.first_value as usize;
        if b.values.get(first..first + v.values.len()) != Some(&v.values[..])
            || call.results.get(&b.pools.values) != Some(&[v.granted][..])
            || !v
                .blocks
                .iter()
                .enumerate()
                .all(|(i, p)| p.matches(b, g + i))
        {
            return Err(invalid());
        }
        for (i, (base, steps, ty)) in v.addresses.iter().enumerate() {
            let id = AddressId(first_address + i as u32);
            let a = b.addresses.get(id.index()).ok_or_else(invalid)?;
            if a.base != *base
                || a.ty != *ty
                || a.steps.get(&b.pools.steps) != Some(steps.as_slice())
            {
                return Err(invalid());
            }
            for (j, block) in b.blocks.iter().enumerate() {
                if (g..end).contains(&j) {
                    continue;
                }
                let name = b.values.len() + id.index();
                if block.insts.get(&b.insts).unwrap().iter().any(|i| {
                    let (uses, defs) = extent::operands(b, i);
                    uses.contains(&name) || defs.contains(&name)
                }) || extent::terminator_uses(b, j).contains(&name)
                {
                    return Err(invalid());
                }
            }
        }
    }
    if b.calls.iter().enumerate().any(|(i, c)| {
        c.callee == Callee::Runtime(RtOp::RefundSteps) && !refunds.contains(&CallId(i as u32))
    }) {
        return Err(invalid());
    }
    Ok(())
}

/// Each checked loop header already guarded by a CoreIR reservation, with
/// its prepaid header. The native batching pass must leave the checked copy
/// available for a short window or a failing range.
pub fn guarded_loops(b: &Body) -> impl Iterator<Item = (usize, usize)> + '_ {
    let grants: BTreeSet<_> = b
        .calls
        .iter()
        .filter(|call| call.callee == Callee::Runtime(RtOp::ReserveSteps))
        .flat_map(|call| {
            call.results
                .get(&b.pools.values)
                .unwrap_or_default()
                .iter()
                .copied()
        })
        .collect();
    b.terminators
        .iter()
        .enumerate()
        .filter_map(move |(g, term)| {
            let Terminator::Branch { condition, yes, no } = *term else {
                return None;
            };
            let target = |e: EdgeId| b.edges[e.index()].target.index();
            (grants.contains(&condition) && target(yes) == g + 1).then(|| (target(no), g + 1))
        })
}
