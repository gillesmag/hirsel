use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn header(&mut self, kind: Header) -> Parsed<Nodes> {
        let mut c: Nodes = smallvec![];
        if kind == Header::Function && self.at(sym::LBRACKET) {
            c.push(self.generics()?);
        }
        let s = self.pos;
        self.expect(sym::LPAREN)?;
        let ps = self.list(sym::RPAREN, |p| p.parameter(kind))?;
        c.push(self.node(s, NodeKind::Parameters, None, &ps)?);
        if self.eat(sym::ARROW) {
            let st = self.pos - 1;
            let t = self.ty()?;
            c.push(self.node(st, NodeKind::ResultType, None, &[t])?);
        }
        self.mark(&mut c, sym::WAITS, NodeKind::Waits)?;
        self.mark(&mut c, sym::NOALLOC, NodeKind::Noalloc)?;
        if kind == Header::Function && self.eat(sym::WHERE) {
            let st = self.pos - 1;
            let mut cs: Nodes = smallvec![];
            loop {
                cs.push(self.path(NodeKind::Path)?);
                self.expect(sym::COLON)?;
                cs.push(self.path(NodeKind::Path)?);
                if !self.eat(sym::COMMA) {
                    break;
                }
            }
            c.push(self.node(st, NodeKind::Outlives, None, &cs)?);
        }
        Ok(c)
    }
    fn parameter(&mut self, header: Header) -> Parsed<NodeId> {
        let s = self.pos;
        if self.token(0).kind.is_keyword() && self.word(1) == sym::COLON {
            return self.name_error();
        }
        let k = if self.eat(sym::TAKE) {
            NodeKind::TakeParameter
        } else if self.eat(sym::MUT) {
            NodeKind::MutParameter
        } else if self.eat(sym::BYTES) {
            NodeKind::BytesParameter
        } else if header != Header::Closure
            && self.at(sym::STEPS)
            && self.token(1).kind == TokenKind::Ident
        {
            self.bump();
            NodeKind::StepsParameter
        } else {
            NodeKind::Parameter
        };
        if matches!(self.word(0), sym::TAKE | sym::MUT | sym::BYTES) {
            return self.fail("LANG-5", "a parameter has at most one mode");
        }
        let n = if header != Header::Callable
            || (self.token(0).kind == TokenKind::Ident && self.word(1) == sym::COLON)
        {
            let n = if header != Header::Callable && self.at(sym::UNDERSCORE) {
                self.bump()
            } else {
                self.name()?
            };
            if header == Header::Closure && !self.at(sym::COLON) {
                return self.node(s, k, Some(n), &[]);
            }
            self.expect(sym::COLON)?;
            Some(n)
        } else {
            None
        };
        let t = self.ty()?;
        self.node(s, k, n, &[t])
    }
}
