use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn loop_tail(
        &mut self,
        s: usize,
        kind: NodeKind,
        mut c: Vec<NodeId>,
    ) -> Parsed<NodeId> {
        if let Some(bound) = self.loop_bound()? {
            c.push(bound);
        }
        c.push(self.block()?);
        self.node(s, kind, None, &c)
    }

    /// `limit` and `forever` are contextual: `{` after `loop` omits the bound, and no identifier continues a `while` condition.
    fn loop_bound(&mut self) -> Parsed<Option<NodeId>> {
        let s = self.pos;
        if self.eat(sym::FOREVER) {
            return self.node(s, NodeKind::LoopForever, None, &[]).map(Some);
        }
        if !self.eat(sym::LIMIT) {
            return Ok(None);
        }
        let n = self.expr(0)?;
        self.subject(n)?;
        self.node(s, NodeKind::LoopLimit, None, &[n]).map(Some)
    }
}
