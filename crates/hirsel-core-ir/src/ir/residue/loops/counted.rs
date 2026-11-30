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
}

impl Counted {
    pub(super) fn recognize(
        b: &Body,
        header: usize,
        constants: &[Option<u64>],
        locals: &[Option<SlotId>],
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
        let (back_id, early) = loop {
            if !seen.insert(block)
                || b.blocks[block].params.len != 0
                || block == b.edges[no.index()].target.index()
            {
                return None;
            }
            path.push(block);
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
            if e.args.len != 0 {
                return None;
            }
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
        if !body().any(|i| match *i {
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
            } => result == next && left == *index && constants[right.index()] == Some(1),
            _ => false,
        }) {
            return None;
        }
        let steps = body().filter(|i| matches!(i, Inst::Step { .. })).count() as u64;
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
        })
    }
}
