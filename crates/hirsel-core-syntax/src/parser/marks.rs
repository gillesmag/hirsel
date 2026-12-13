use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn mark(&mut self, c: &mut Nodes, word: Symbol, kind: NodeKind) -> Parsed<()> {
        if self.eat(word) {
            c.push(self.node(self.pos - 1, kind, None, &[])?);
        }
        Ok(())
    }

    /// Body stays the last child even when `noalloc` is present.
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
