use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn condition(&mut self, guarded: bool) -> Parsed<NodeId> {
        if self.eat(sym::LET) {
            let s = self.pos - 1;
            let p = self.pattern()?;
            self.expect(sym::EQ)?;
            let e = self.expr(if guarded { 4 } else { 0 })?;
            if guarded && self.eat(sym::ANDAND) {
                let guard = self.expr(0)?;
                return self.node(s, NodeKind::ConditionLet, None, &[p, e, guard]);
            }
            self.node(s, NodeKind::ConditionLet, None, &[p, e])
        } else {
            let n = self.expr(0)?;
            self.subject(n)?;
            Ok(n)
        }
    }
    pub(super) fn pattern(&mut self) -> Parsed<NodeId> {
        self.nested(|p| {
            let start = p.pos;
            let first = p.pattern_atom()?;
            if !p.at(sym::PIPE) {
                return Ok(first);
            }
            let mut alternatives: Nodes = smallvec![first];
            while p.eat(sym::PIPE) {
                p.reserve_children(&mut alternatives, 1)?;
                alternatives.push(p.pattern_atom()?);
            }
            p.node(start, NodeKind::OrPattern, None, &alternatives)
        })
    }
    pub(super) fn pattern_atom(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if self.eat(sym::UNDERSCORE) {
            return self.node(s, NodeKind::Wildcard, None, &[]);
        }
        if self.eat(sym::TAKE) {
            let kind = if self.eat(sym::MUT) {
                NodeKind::TakeMutPattern
            } else {
                NodeKind::TakePattern
            };
            let n = self.name()?;
            return self.node(s, kind, Some(n), &[]);
        }
        if self.eat(sym::MUT) {
            let n = self.name()?;
            return self.node(s, NodeKind::MutPattern, Some(n), &[]);
        }
        if self.eat(sym::LPAREN) {
            let c = self.list(sym::RPAREN, |p| p.pattern())?;
            if let [inner] = c.as_slice()
                && self.tree.node(*inner).kind == NodeKind::OrPattern
                && self.tokens[self.significant[self.pos - 2]].symbol != sym::COMMA
            {
                return self.node(s, NodeKind::Group, None, &c);
            }
            return self.node(
                s,
                if c.is_empty() {
                    NodeKind::UnitPattern
                } else {
                    NodeKind::TuplePattern
                },
                None,
                &c,
            );
        }
        if self.eat(sym::MINUS)
            || matches!(
                self.token(0).kind,
                TokenKind::Integer
                    | TokenKind::Float
                    | TokenKind::Character
                    | TokenKind::Byte
                    | TokenKind::String
                    | TokenKind::Bytes
                    | TokenKind::KwTrue
                    | TokenKind::KwFalse
            )
        {
            let t = self.bump();
            let left = self.node(s, NodeKind::LiteralPattern, Some(t), &[])?;
            if self.continuing() && self.eat(sym::DOTDOTEQ) {
                let right = self.nested(Self::pattern_atom)?;
                return self.node(s, NodeKind::RangePattern, None, &[left, right]);
            }
            return Ok(left);
        }
        let p = self.path(NodeKind::Path)?;
        let name = self.tree.node(p).token;
        if self.continuing() && self.eat(sym::LPAREN) {
            let mut rest = false;
            let mut c: Nodes = smallvec![p];
            let payload = self.list(sym::RPAREN, |p| {
                let st = p.pos;
                if rest {
                    return p.fail("LANG-5", "rest pattern must be last");
                }
                if p.eat(sym::DOTDOT) {
                    rest = true;
                    return p.node(st, NodeKind::RestPattern, None, &[]);
                }
                let label = if p.member_label() {
                    let n = p.bump();
                    p.expect(sym::COLON)?;
                    Some(n)
                } else {
                    None
                };
                let pat = p.pattern()?;
                p.node(st, NodeKind::PatternField, label, &[pat])
            })?;
            self.reserve_children(&mut c, payload.len())?;
            c.extend(payload);
            self.node(s, NodeKind::ConstructorPattern, None, &c)
        } else {
            let path = &self.tree.node(p).origin.tokens;
            if path.end - path.start > 1 {
                self.node(s, NodeKind::ConstructorPattern, None, &[p])
            } else {
                self.node(s, NodeKind::BindPattern, name, &[])
            }
        }
    }
}
