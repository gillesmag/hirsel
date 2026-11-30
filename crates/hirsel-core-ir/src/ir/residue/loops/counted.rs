use super::*;

pub(super) struct Counted {
    pub(super) header: usize,
    pub(super) path: Vec<usize>,
    pub(super) back: EdgeId,
    pub(super) early: Option<(ValueId, bool, EdgeId)>,
    pub(super) index: ValueId,
    pub(super) slot: Option<AddressId>,
    pub(super) limit: ValueId,
    pub(super) next: ValueId,
    pub(super) steps: u64,
    pub(super) stride: u64,
    pub(super) inner: BTreeMap<usize, (ValueId, ValueId)>,
}

impl Counted {
    pub(super) fn catalog(
        b: &Body,
        constants: &[Option<u64>],
        locals: &[Option<SlotId>],
        membership: &[Vec<usize>],
    ) -> BTreeMap<usize, Self> {
        let mut candidates: Vec<_> = (0..b.blocks.len())
            .filter(|&h| membership[h].contains(&h))
            .collect();
        candidates.sort_by_key(|&h| std::cmp::Reverse(membership[h].len()));
        let mut children = BTreeMap::new();
        for h in candidates {
            if let Some(q) = Self::one(b, h, constants, locals, membership, &children) {
                children.insert(h, q);
            }
        }
        children
    }

    fn one(
        b: &Body,
        header: usize,
        constants: &[Option<u64>],
        locals: &[Option<SlotId>],
        membership: &[Vec<usize>],
        children: &BTreeMap<usize, Self>,
    ) -> Option<Self> {
        let (test, reads) = b.blocks[header].insts.get(&b.insts)?.split_last()?;
        let Inst::Compare {
            result,
            op: CompareOp::Lt,
            left: index,
            right: limit,
        } = test
        else {
            return None;
        };
        let params = b.blocks[header].params.get(&b.pools.values)?;
        let slot = match reads {
            [] if params.contains(index) => None,
            [
                Inst::Read {
                    result,
                    address,
                    mode: ReadMode::Bits,
                },
            ] if result == index && locals[address.index()].is_some() => Some(*address),
            _ => return None,
        };
        if b.values[index.index()] != WORD || params.contains(limit) || limit == index {
            return None;
        }
        let Terminator::Branch { condition, yes, no } = b.terminators[header] else {
            return None;
        };
        let mut entry = yes;
        let yes = &b.edges[yes.index()];
        if condition != *result
            || yes.args.len != 0
            || yes.target.index() == header
            || b.edges[no.index()].target.index() == header
        {
            return None;
        }
        let mut block = yes.target.index();
        let mut path = Vec::new();
        let mut seen = BTreeSet::new();
        let mut own = Vec::new();
        let mut previous = header;
        let mut inner = BTreeMap::new();
        let mut steps = 0u64;
        let (back_id, early) = loop {
            if !membership[block].contains(&header)
                || !seen.insert(block)
                || block == b.edges[no.index()].target.index()
            {
                return None;
            }
            path.push(block);
            if let Some(child) = children.get(&block) {
                if child.early.is_some() {
                    return None;
                }
                let start = if let Some(slot) = child.slot {
                    let stores = b.blocks[previous].insts.get(&b.insts)?;
                    stores.iter().rev().find_map(|i| match *i {
                        Inst::Store { address, value }
                            if locals[address.index()] == locals[slot.index()] =>
                        {
                            Some(value)
                        }
                        _ => None,
                    })?
                } else {
                    let n = b.blocks[block]
                        .params
                        .get(&b.pools.values)?
                        .iter()
                        .position(|v| *v == child.index)?;
                    *b.edges[entry.index()].args.get(&b.pools.values)?.get(n)?
                };
                let start = constants[start.index()]?;
                let end = constants[child.limit.index()]?;
                let trips = end.saturating_sub(start).div_ceil(child.stride);
                start.checked_add(trips.checked_mul(child.stride)?)?;
                steps = steps.checked_add(trips.checked_mul(child.steps)?)?;
                inner.insert(block, (child.index, child.limit));
                inner.extend(child.inner.iter().map(|(&h, &range)| (h, range)));
                for &nested in &child.path {
                    if !seen.insert(nested) {
                        return None;
                    }
                    path.push(nested);
                }
                let Terminator::Branch { no: exit, .. } = b.terminators[block] else {
                    return None;
                };
                previous = block;
                entry = exit;
                block = b.edges[exit.index()].target.index();
                if block == header {
                    return None;
                }
                continue;
            }
            if b.blocks[block].params.len != 0 {
                return None;
            }
            own.push(block);
            let count = b.blocks[block]
                .insts
                .get(&b.insts)?
                .iter()
                .filter(|i| matches!(i, Inst::Step { .. }))
                .count();
            steps = steps.checked_add(count as u64)?;
            let edge = match b.terminators[block] {
                Terminator::Jump(e) => e,
                Terminator::Branch { condition, yes, no } => {
                    if let Some(value) = constants[condition.index()] {
                        if value != 0 { yes } else { no }
                    } else {
                        let on_yes = b.edges[yes.index()].target.index() == header;
                        let (back, exit) = if on_yes { (yes, no) } else { (no, yes) };
                        if b.edges[back.index()].target.index() != header
                            || seen.contains(&b.edges[exit.index()].target.index())
                            || b.edges[exit.index()].target.index() == header
                        {
                            return None;
                        }
                        break (back, Some((condition, !on_yes, exit)));
                    }
                }
                _ => return None,
            };
            let e = &b.edges[edge.index()];
            if e.target.index() == header {
                break (edge, None);
            }
            if e.args.len != 0 && !children.contains_key(&e.target.index()) {
                return None;
            }
            previous = block;
            entry = edge;
            block = e.target.index();
        };
        let back = &b.edges[back_id.index()];
        let body = || {
            path.iter()
                .flat_map(|&block| b.blocks[block].insts.get(&b.insts).unwrap())
        };
        let next = if let Some(slot) = slot {
            let mut stores = body().filter_map(|row| match *row {
                Inst::Store { address, value }
                    if locals[address.index()] == locals[slot.index()] =>
                {
                    Some(value)
                }
                _ => None,
            });
            let next = stores.next()?;
            if stores.next().is_some() {
                return None;
            }
            next
        } else {
            back.args.get(&b.pools.values)?[params.iter().position(|p| p == index)?]
        };
        let stride = own
            .iter()
            .flat_map(|&block| b.blocks[block].insts.get(&b.insts).unwrap())
            .find_map(|i| match *i {
                Inst::Binary {
                    result,
                    op: BinaryOp::Add,
                    left,
                    right,
                    ..
                }
                | Inst::IntArith {
                    result,
                    op: ArithOp::Add,
                    mode: ArithMode::Wrapping,
                    flag: None,
                    left,
                    right,
                } if result == next && left == *index => constants[right.index()],
                _ => None,
            })?;
        if stride == 0 {
            return None;
        }
        // A write in a child can execute zero or many times per outer trip.
        if let Some(slot) = slot
            && !own.iter().any(|&i| b.blocks[i].insts.get(&b.insts).unwrap().iter().any(|row|
                matches!(*row, Inst::Store { address, value } if value == next && locals[address.index()] == locals[slot.index()])))
        {
            return None;
        }
        (steps != 0).then_some(Self {
            header,
            path,
            back: back_id,
            early,
            index: *index,
            slot,
            limit: *limit,
            next,
            steps,
            inner,
            stride,
        })
    }
}
