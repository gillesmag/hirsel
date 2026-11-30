//! The words a header writes after its result (`waits`, `noalloc`) and the finalizer
//! that may carry one (LANG-8).
use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    /// One optional header word, kept as its own leaf node.
    pub(super) fn mark(&mut self, c: &mut Nodes, word: Symbol, kind: NodeKind) -> Parsed<()> {
        if self.eat(word) {
            c.push(self.node(self.pos - 1, kind, None, &[])?);
        }
        Ok(())
    }

    /// `drop(x) [noalloc] { .. }`: the finalizer's `noalloc` stands where a header's
    /// does, and the body stays its last child.
    pub(super) fn finalizer(&mut self) -> Parsed<NodeId> {
        let st = self.pos;
        self.bump();
        self.expect(sym::LPAREN)?;
        let n = self.name()?;
        self.expect(sym::RPAREN)?;
        let mut parts: Nodes = smallvec![];
        self.mark(&mut parts, sym::NOALLOC, NodeKind::Noalloc)?;
        parts.push(self.block()?);
        self.node(st, NodeKind::Drop, Some(n), &parts)
    }
}
