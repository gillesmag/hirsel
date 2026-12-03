//! A body's instructions in canonical order.
use super::*;

/// Lay out emitted instructions in block order after control-flow construction.
pub(super) fn order_instructions(b: &mut Body) {
    order_with_entry(b, &mut Vec::new(), None);
}

/// Prepend entry setup as the block table is flattened so its old instructions
/// and source anchors need only be moved once.
pub(super) fn order_with_entry(b: &mut Body, setup: &mut Vec<Inst>, anchor: Option<Anchor>) {
    let mut start = 0;
    if setup.is_empty()
        && b.blocks.iter().all(|block| {
            let ordered = block.insts.start as usize == start;
            start += block.insts.len as usize;
            ordered
        })
        && start == b.insts.len()
    {
        return;
    }
    thread_local! {
        static SCRATCH: std::cell::RefCell<(Vec<Inst>, Vec<Option<Anchor>>)> =
            const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    SCRATCH.with_borrow_mut(|(insts, anchors)| {
        insts.clear();
        anchors.clear();
        let setup_len = setup.len();
        insts.reserve(b.insts.len() + setup_len);
        anchors.reserve(b.insts.len() + setup_len);
        insts.append(setup);
        anchors.resize(setup_len, anchor);
        for block in &mut b.blocks {
            let (start, len) = (block.insts.start as usize, block.insts.len as usize);
            let at = insts.len() as u32;
            // The emitter gives every instruction to one block. Move it once rather
            // than dispatching Inst::clone for every variant during this permutation.
            insts.extend(b.insts[start..start + len].iter_mut().map(|inst| {
                std::mem::replace(
                    inst,
                    Inst::Const {
                        result: ValueId(0),
                        bits: 0,
                    },
                )
            }));
            anchors.extend_from_slice(&b.inst_anchors[start..start + len]);
            block.insts = PoolRange::new(at, len as u32);
        }
        if setup_len != 0 {
            let entry = &mut b.blocks[0].insts;
            *entry = PoolRange::new(0, entry.len + setup_len as u32);
        }
        std::mem::swap(&mut b.insts, insts);
        std::mem::swap(&mut b.inst_anchors, anchors);
        insts.clear();
        anchors.clear();
    });
}

impl Cx<'_, '_, '_> {
    pub(super) fn new_block(&mut self, tys: &[Ty]) -> BlockId {
        crate::cost_scope!("phase", "CoreIR emission");
        let first = self.b.values.len() as u32;
        self.b.values.extend_from_slice(tys);
        let params = PoolRange::push(
            &mut self.b.pools.values,
            (first..self.b.values.len() as u32).map(ValueId),
        );
        self.b.blocks.push(Block {
            params,
            insts: PoolRange::EMPTY,
            anchor: None,
            decision: false,
        });
        // Replaced when the block ends; every block made is started and ended.
        self.b.terminators.push(Terminator::Propagate);
        BlockId(self.b.blocks.len() as u32 - 1)
    }
    pub(super) fn start(&mut self, blk: BlockId) {
        if !self.broken {
            debug_assert!(self.cur.is_none());
            self.cur = Some(blk);
        }
    }
    pub(super) fn end(&mut self, term: Terminator, n: Option<NodeId>) {
        self.end_block(term, n, false);
    }
    /// End the block with a source decision at `n` (`Block::decision`).
    pub(crate) fn decide(&mut self, term: Terminator, n: NodeId) {
        self.end_block(term, Some(n), true);
    }
    fn end_block(&mut self, term: Terminator, n: Option<NodeId>, decision: bool) {
        crate::cost_scope!("phase", "CoreIR emission");
        let Some(c) = self.cur.take() else { return };
        let insts = PoolRange::new(self.b.insts.len() as u32, self.open.len() as u32);
        self.b.insts.append(&mut self.open);
        self.b.inst_anchors.append(&mut self.open_anchors);
        let anchor = n.and_then(|n| self.anchor(n));
        let blk = &mut self.b.blocks[c.index()];
        blk.insts = insts;
        blk.decision = decision && anchor.is_some();
        blk.anchor = anchor;
        self.b.terminators[c.index()] = term;
    }
    /// Blocks end in visit order, which is not block order (a join is made before the
    /// arms that reach it end); a body's instructions are laid out in block order.
    pub(super) fn block_order(&mut self) {
        let anchor = self.anchor(self.header);
        order_with_entry(&mut self.b, &mut self.entry_setup, anchor);
    }
}
