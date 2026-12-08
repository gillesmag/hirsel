use super::*;

fn invalid() -> String {
    "step room does not cover its paid steps".to_string()
}

fn window_op(b: &Body, call: CallId) -> Option<RtOp> {
    match b.calls.get(call.index())?.callee {
        Callee::Runtime(op @ (RtOp::StepRoom | RtOp::StepPaid)) => Some(op),
        _ => None,
    }
}

/// What a path knows about one `StepRoom` answer.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Grant {
    /// The answer was false on this path, so its yes edge cannot be taken.
    False,
    /// Nothing has touched the step account since the answer.
    Live,
    /// The account may have changed since the answer.
    Dead,
}

#[derive(Clone, PartialEq, Eq)]
struct Cover {
    grants: BTreeMap<ValueId, Grant>,
    /// A live grant was taken and the account is untouched since.
    paid: bool,
}

impl Cover {
    fn settle(&mut self) {
        self.paid = false;
        for grant in self.grants.values_mut() {
            if *grant == Grant::Live {
                *grant = Grant::Dead;
            }
        }
    }
    fn join(&mut self, other: &Self) -> bool {
        let before = self.clone();
        self.paid &= other.paid;
        // A grant one side never saw has no answer the join can rely on.
        self.grants.retain(|v, _| other.grants.contains_key(v));
        for (v, grant) in &mut self.grants {
            *grant = (*grant).max(other.grants[v]);
        }
        *self != before
    }
}

/// Whether the row can let the runtime read or change the step account.
fn settles(b: &Body, row: &Inst) -> bool {
    match *row {
        Inst::Step { .. } | Inst::Drop { .. } => true,
        Inst::Call { call } => match b.calls[call.index()].callee {
            Callee::Runtime(RtOp::StepRoom | RtOp::StepPaid) => false,
            Callee::Runtime(
                RtOp::StepEnter
                | RtOp::StepEnterClamped
                | RtOp::StepLeave
                | RtOp::StepCatch
                | RtOp::WorkSteps
                | RtOp::IsolateEnter
                | RtOp::IsolateLeave
                | RtOp::IsolateCatch,
            ) => true,
            Callee::Runtime(op) => op.fails(),
            Callee::Direct(_)
            | Callee::Indirect(_)
            | Callee::PackExport(_)
            | Callee::Closure(_) => true,
        },
        _ => false,
    }
}

/// Every paid step runs after a `StepRoom` said yes, with nothing between
/// the answer and the step that touches the account. This holds for any
/// shape; the plan check below supplies the bound.
fn cover(b: &Body) -> Result<(), String> {
    let mut entry: Vec<Option<Cover>> = vec![None; b.blocks.len()];
    entry[0] = Some(Cover {
        grants: BTreeMap::new(),
        paid: false,
    });
    let mut pending = vec![0usize];
    while let Some(i) = pending.pop() {
        let mut state = entry[i].clone().unwrap();
        let mut conjunct = BTreeMap::new();
        let mut reach = |state: &Cover, to: BlockId, pending: &mut Vec<usize>| {
            let to = to.index();
            let changed = match &mut entry[to] {
                Some(known) => known.join(state),
                slot => {
                    *slot = Some(state.clone());
                    true
                }
            };
            if changed {
                pending.push(to);
            }
        };
        for row in b.blocks[i].insts.get(&b.insts).unwrap() {
            if let Some(fail) = row.fail(b) {
                let mut failed = state.clone();
                failed.settle();
                reach(&failed, fail, &mut pending);
            }
            match *row {
                Inst::Call { call } if window_op(b, call) == Some(RtOp::StepRoom) => {
                    let [room] = b.calls[call.index()]
                        .results
                        .get(&b.pools.values)
                        .ok_or_else(invalid)?
                    else {
                        return Err(invalid());
                    };
                    state.grants.insert(*room, Grant::Live);
                }
                Inst::Call { call } if window_op(b, call) == Some(RtOp::StepPaid) => {
                    if !state.paid {
                        return Err(invalid());
                    }
                }
                Inst::Binary {
                    result,
                    op: BinaryOp::BitAnd,
                    left,
                    right,
                    ..
                } => {
                    if let Some(room) = [left, right]
                        .into_iter()
                        .find(|v| state.grants.contains_key(v))
                    {
                        conjunct.insert(result, room);
                    }
                }
                _ if settles(b, row) => state.settle(),
                _ => {}
            }
        }
        match b.terminators[i] {
            Terminator::Branch { condition, yes, no } => {
                let room = conjunct.get(&condition).copied().unwrap_or(condition);
                let mut taken = state.clone();
                let mut refused = state.clone();
                match state.grants.get(&room) {
                    Some(Grant::Live | Grant::False) => {
                        taken.paid = true;
                        if room == condition {
                            refused.grants.insert(room, Grant::False);
                        }
                    }
                    Some(Grant::Dead) | None => {}
                }
                reach(&taken, b.edges[yes.index()].target, &mut pending);
                reach(&refused, b.edges[no.index()].target, &mut pending);
            }
            _ => crate::ir::flow::terminator_successors(b, i, |to| reach(&state, to, &mut pending)),
        }
    }
    Ok(())
}

pub(crate) fn verify(m: &Module, b: &Body) -> Result<(), String> {
    cover(b)?;
    let constants = failure::constants(b);
    let locals = body::isolated_locals(b);
    let membership = headers(b);
    let catalog = Counted::catalog(b, &constants, &locals, &membership);
    let mut incoming = vec![BTreeSet::new(); b.blocks.len()];
    let mut guards = BTreeMap::new();
    let mut claimed = BTreeSet::new();
    for (i, block) in b.blocks.iter().enumerate() {
        for_each_successor(b, i, |j| {
            incoming[j.index()].insert(i);
        });
        for inst in block.insts.get(&b.insts).unwrap() {
            if let Inst::Call { call } = inst
                && window_op(b, *call).is_some()
                && guards.insert(*call, i).is_some()
            {
                return Err(invalid());
            }
        }
    }
    for (i, call) in b.calls.iter().enumerate() {
        if call.callee != Callee::Runtime(RtOp::StepRoom) {
            continue;
        }
        let call_id = CallId(i as u32);
        let admission = *guards.get(&call_id).ok_or_else(invalid)?;
        let [room] = call.results.get(&b.pools.values).ok_or_else(invalid)? else {
            return Err(invalid());
        };
        // The guard branches on the answer, or on its conjunction with the
        // range predicates computed last in the guard block.
        let selects = |i: usize, condition: ValueId| {
            condition == *room
                || matches!(
                    b.blocks[i].insts.get(&b.insts).and_then(|rows| rows.last()),
                    Some(Inst::Binary { result, op: BinaryOp::BitAnd, right, .. })
                        if *result == condition && right == room
                )
        };
        let mut dispatches = b.terminators.iter().enumerate().filter_map(|(i, t)|
            matches!(t, Terminator::Branch {condition,yes,..} if selects(i, *condition) && b.edges[yes.index()].target.index() == i+1).then_some(i));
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
        let (v, checked): (Version, BTreeSet<usize>) = if let Some(q) =
            catalog.get(&slow.target.index())
        {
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
                let copy = prefix::verify(m, b, q, g, admission, call_id, &v, &constants)
                    .ok_or_else(invalid)?;
                if !claimed.insert(copy) {
                    return Err(invalid());
                }
                v.blocks[0].rows.pop();
            } else if direct != Some(&[Arg::Value(v.count)][..]) {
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
            if g != admission || !private(b, &checked) || direct != Some(&[Arg::Value(v.count)][..])
            {
                return Err(invalid());
            }
            (v, checked)
        };
        let end = g + v.blocks.len();
        if end > b.blocks.len() || checked.iter().any(|i| (g..end).contains(i)) {
            return Err(invalid());
        }
        for k in 1..=v.paid {
            let paid = CallId(call_id.0 + k);
            let call = b.calls.get(paid.index()).ok_or_else(invalid)?;
            if !guards.get(&paid).is_some_and(|at| (fast..end).contains(at))
                || call.callee != Callee::Runtime(RtOp::StepPaid)
                || call.args.get(&b.pools.args) != Some(&[Arg::Value(v.one)][..])
                || !claimed.insert(paid)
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
            || call.results.get(&b.pools.values) != Some(&[v.room][..])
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
        c.callee == Callee::Runtime(RtOp::StepPaid) && !claimed.contains(&CallId(i as u32))
    }) {
        return Err(invalid());
    }
    Ok(())
}

/// Each checked loop header already guarded by a CoreIR `StepRoom`, with its
/// paid header. The native batching pass must leave the checked copy
/// available for a short window or a failing range.
pub fn guarded_loops(b: &Body) -> impl Iterator<Item = (usize, usize)> + '_ {
    let rooms: BTreeSet<_> = b
        .calls
        .iter()
        .filter(|call| call.callee == Callee::Runtime(RtOp::StepRoom))
        .flat_map(|call| {
            call.results
                .get(&b.pools.values)
                .unwrap_or_default()
                .iter()
                .copied()
        })
        .collect();
    let grants: BTreeSet<_> = b
        .insts
        .iter()
        .filter_map(|row| match row {
            Inst::Binary {
                result,
                op: BinaryOp::BitAnd,
                right,
                ..
            } if rooms.contains(right) => Some(*result),
            _ => None,
        })
        .chain(rooms.iter().copied())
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
