use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn field_default(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        if self.at(sym::NONE_VARIANT) {
            let t = self.bump();
            return self.node(s, NodeKind::Literal, Some(t), &[]);
        }
        if self.at(sym::MINUS) {
            let op = self.bump();
            if self.token(0).kind != TokenKind::Integer {
                return self.fail_expected(
                    "LANG-5",
                    "integer literal",
                    "a negative field default is an integer literal",
                );
            }
            let value = self.primary()?;
            return self.node(s, NodeKind::Unary, Some(op), &[value]);
        }
        if matches!(
            self.token(0).kind,
            TokenKind::Integer
                | TokenKind::Float
                | TokenKind::Character
                | TokenKind::Byte
                | TokenKind::String
                | TokenKind::Bytes
                | TokenKind::KwTrue
                | TokenKind::KwFalse
        ) {
            self.primary()
        } else {
            self.fail_expected("LANG-5", "literal", "a field default is a literal")
        }
    }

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
        if self.reserved_parameter_name(header, 0) {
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
            && (self.token(1).kind == TokenKind::Ident || self.reserved_parameter_name(header, 1))
        {
            self.bump();
            NodeKind::StepsParameter
        } else {
            NodeKind::Parameter
        };
        if k != NodeKind::Parameter && self.reserved_parameter_name(header, 0) {
            return self.name_error();
        }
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

    fn reserved_parameter_name(&self, header: Header, offset: usize) -> bool {
        self.token(offset).kind.is_keyword()
            && match self.word(offset + 1) {
                sym::COLON => true,
                sym::COMMA | sym::RPAREN => header == Header::Closure,
                _ => false,
            }
    }
}

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn bounds(&mut self, callable: bool) -> Parsed<NodeId> {
        self.bound_list(callable, !callable)
    }
    pub(super) fn bound_list(&mut self, callable: bool, aliases: bool) -> Parsed<NodeId> {
        let s = self.pos;
        let mut c: Nodes = smallvec![];
        loop {
            let st = self.pos;
            let kind = if BOUNDS.contains(&self.word(0)) || callable && self.at(sym::VIEW) {
                NodeKind::BoundName
            } else if aliases
                && !BORROWED
                && self.current.kind == TokenKind::Ident
                && !self.at(sym::UNDERSCORE)
            {
                NodeKind::BoundAliasUse
            } else {
                if BORROWED {
                    return self.data_refusal(self.current.span);
                }
                let required = BOUNDS
                    .iter()
                    .map(|&b| self.symbols.unwrap().text(b))
                    .collect::<Vec<_>>()
                    .join(", ");
                return self.fail_expected("LANG-5", &required, "unknown bound");
            };
            let n = self.bump();
            if kind == NodeKind::BoundAliasUse {
                while self.eat(sym::DOT) {
                    self.name()?;
                }
            }
            self.reserve_children(&mut c, 1)?;
            c.push(self.node(st, kind, Some(n), &[])?);
            if !self.continuing() || !self.eat(sym::PLUS) {
                break;
            }
        }
        self.node(s, NodeKind::Bounds, None, &c)
    }
}
