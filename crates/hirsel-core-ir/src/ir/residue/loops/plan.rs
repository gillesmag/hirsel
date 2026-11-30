//! Planned blocks and the fresh values a loop version defines.
use super::*;

#[derive(PartialEq, Eq)]
pub(super) struct EdgeTo {
    pub(super) target: BlockId,
    pub(super) args: Vec<ValueId>,
}
impl EdgeTo {
    pub(super) fn new(target: usize, args: Vec<ValueId>) -> Self {
        Self {
            target: BlockId(target as u32),
            args,
        }
    }
    pub(super) fn matches(&self, b: &Body, id: EdgeId) -> bool {
        let edge = &b.edges[id.index()];
        self.target == edge.target && Some(&self.args[..]) == edge.args.get(&b.pools.values)
    }
    pub(super) fn emit(self, b: &mut Body, cold: bool) -> EdgeId {
        let id = EdgeId(b.edges.len() as u32);
        b.edges.push(Edge {
            target: self.target,
            args: PoolRange::push(&mut b.pools.values, self.args),
            cold,
        });
        id
    }
}

pub(super) enum End {
    Jump(EdgeTo),
    Branch(ValueId, EdgeTo, EdgeTo),
    /// After a row repeated only because its flagged form reported failure.
    Unreachable,
}
pub(super) type Row = (Inst, Option<Anchor>);
pub(super) struct BlockPlan {
    pub(super) params: Vec<ValueId>,
    pub(super) rows: Vec<(Inst, Option<Anchor>)>,
    pub(super) end: End,
    pub(super) anchor: Option<Anchor>,
}
impl BlockPlan {
    pub(super) fn emit(self, b: &mut Body) {
        let params = PoolRange::push(&mut b.pools.values, self.params);
        let start = b.insts.len() as u32;
        for (inst, anchor) in self.rows {
            b.insts.push(inst);
            b.inst_anchors.push(anchor);
        }
        let insts = PoolRange::new(start, b.insts.len() as u32 - start);
        b.blocks.push(Block {
            params,
            insts,
            anchor: self.anchor,
            decision: false,
        });
        let term = match self.end {
            End::Jump(edge) => Terminator::Jump(edge.emit(b, false)),
            End::Branch(condition, yes, no) => Terminator::Branch {
                condition,
                yes: yes.emit(b, false),
                no: no.emit(b, false),
            },
            End::Unreachable => Terminator::Unreachable,
        };
        b.terminators.push(term);
    }
    pub(super) fn matches(&self, b: &Body, id: usize) -> bool {
        let block = &b.blocks[id];
        if Some(self.params.as_slice()) != block.params.get(&b.pools.values)
            || block.insts.len as usize != self.rows.len()
            || block.anchor != self.anchor
        {
            return false;
        }
        for (i, (inst, anchor)) in self.rows.iter().enumerate() {
            let i = block.insts.start as usize + i;
            if b.insts[i] != *inst || b.inst_anchors[i] != *anchor {
                return false;
            }
        }
        match (&self.end, &b.terminators[id]) {
            (End::Jump(edge), Terminator::Jump(e)) => edge.matches(b, *e),
            (End::Branch(c, y, n), Terminator::Branch { condition, yes, no }) => {
                c == condition && y.matches(b, *yes) && n.matches(b, *no)
            }
            (End::Unreachable, Terminator::Unreachable) => true,
            _ => false,
        }
    }
}

pub(super) struct Fresh {
    pub(super) first: u32,
    pub(super) types: Vec<Ty>,
    pub(super) rename: BTreeMap<ValueId, ValueId>,
}
impl Fresh {
    pub(super) fn value(&mut self, ty: Ty) -> ValueId {
        let v = ValueId(self.first + self.types.len() as u32);
        self.types.push(ty);
        v
    }
    pub(super) fn define(&mut self, b: &Body, src: ValueId) -> ValueId {
        let dst = self.value(b.values[src.index()]);
        self.rename.insert(src, dst);
        dst
    }
    pub(super) fn get(&self, v: ValueId) -> ValueId {
        self.rename.get(&v).copied().unwrap_or(v)
    }
}
