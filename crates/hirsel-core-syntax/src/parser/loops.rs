//! LANG-16: a `loop` or `while` bound, `limit n` or `forever`, before the body.
use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    /// The rest of a `loop`, or of a `while` after its condition: the bound, if any,
    /// then the body.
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

    /// `loop-bound`: `limit` with its expression, or `forever`. Both words are
    /// contextual: after `loop` a `{` means no bound, and after a `while` condition an
    /// identifier cannot continue the expression.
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
