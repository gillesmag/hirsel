use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn member_at(&self, n: usize) -> bool {
        let token = self.token(n);
        (token.kind == TokenKind::Ident && token.symbol != sym::UNDERSCORE)
            || token.kind.is_keyword()
    }

    pub(super) fn member_name(&mut self) -> Parsed<TokenId> {
        if self.member_at(0) {
            Ok(self.bump())
        } else {
            self.name_error()
        }
    }

    pub(super) fn member_label(&self) -> bool {
        self.word(1) == sym::COLON && self.member_at(0)
    }

    pub(super) fn wire_name(&mut self) -> Parsed<Option<NodeId>> {
        if !self.eat(sym::AT) {
            return Ok(None);
        }
        let start = self.pos - 1;
        let name = self.name()?;
        if self.text_token(name.0 as usize) != "wire" {
            return self.fail("LANG-9", "expected @wire on a field or variant");
        }
        self.expect(sym::LPAREN)?;
        if self.token(0).kind != TokenKind::String {
            return self.fail("LANG-9", "@wire requires a cooked string literal");
        }
        let value = self.bump();
        self.expect(sym::RPAREN)?;
        self.node(start, NodeKind::WireName, Some(value), &[])
            .map(Some)
    }

    pub(super) fn json_untagged(&mut self) -> Parsed<Option<NodeId>> {
        if !self.at(sym::AT)
            || self.token(1).kind != TokenKind::Ident
            || self.text_token(self.significant[self.pos + 1]) != "json"
        {
            return Ok(None);
        }
        let start = self.pos;
        self.bump();
        self.bump();
        self.expect(sym::LPAREN)?;
        let mode = self.name()?;
        if self.text_token(mode.0 as usize) != "untagged" {
            return self.fail("LANG-9", "expected @json(untagged) before a sum");
        }
        self.expect(sym::RPAREN)?;
        self.node(start, NodeKind::JsonUntagged, None, &[])
            .map(Some)
    }

    pub(super) fn variant(&mut self) -> Parsed<NodeId> {
        let s = self.pos;
        let wire = self.wire_name()?;
        let removed = self.at(sym::REMOVED) && self.token(1).kind == TokenKind::Ident;
        if removed {
            self.bump();
        }
        let n = self.name()?;
        let mut c: Nodes = smallvec![];
        let mut labelled = None;
        if self.continuing() && self.eat(sym::LPAREN) {
            c = self.list(sym::RPAREN, |p| {
                let st = p.pos;
                let label = if p.member_label() {
                    let n = p.member_name()?;
                    p.expect(sym::COLON)?;
                    Some(n)
                } else {
                    None
                };
                if labelled.is_some_and(|old| old != label.is_some()) {
                    p.diagnostics.push(
                        Diagnostic::error("LANG-9", p.token(0).span, "mixed payload labels")
                            .with_comparison(
                                if label.is_some() {
                                    "labelled payload"
                                } else {
                                    "positional payload"
                                },
                                if labelled == Some(true) {
                                    "labelled payload"
                                } else {
                                    "positional payload"
                                },
                            ),
                    );
                    return Err(());
                }
                labelled = Some(label.is_some());
                let ty = p.ty()?;
                p.node(st, NodeKind::Payload, label, &[ty])
            })?;
        }
        if let Some(wire) = wire {
            c.insert(0, wire);
        }
        self.was(&mut c, false)?;
        self.node(
            s,
            if removed {
                NodeKind::RemovedVariant
            } else {
                NodeKind::Variant
            },
            Some(n),
            &c,
        )
    }

    #[inline]
    pub(super) fn prefix(&mut self, start: usize) -> Parsed<NodeId> {
        let take = self.at(sym::TAKE);
        let op = self.bump();
        let operand = self.required(|p| p.expr(11))?;
        if take && self.at(sym::WITH) && self.continuing() {
            self.record_move_update(start, operand)
        } else {
            self.node(start, NodeKind::Unary, Some(op), &[operand])
        }
    }

    fn record_move_update(&mut self, start: usize, base: NodeId) -> Parsed<NodeId> {
        let with = self.bump();
        self.expect(sym::LBRACE)?;
        let mut children = smallvec![base];
        self.list_into(sym::RBRACE, &mut children, |p| {
            let start = p.pos;
            let field = p.member_name()?;
            p.expect(sym::COLON)?;
            let value = p.expr(0)?;
            p.node(start, NodeKind::LabelledArgument, Some(field), &[value])
        })?;
        self.node(start, NodeKind::RecordMoveUpdate, Some(with), &children)
    }

    /// `was` stays contextual so a field `was: T` on the next line still parses as a field.
    pub(super) fn was(&mut self, children: &mut Nodes, field: bool) -> Parsed<()> {
        while self.at(sym::WAS)
            && (self.token(1).kind == TokenKind::Ident || field && self.member_at(1))
            && self.continuing()
        {
            let start = self.pos;
            self.bump();
            let old = if field {
                self.member_name()?
            } else {
                self.name()?
            };
            children.push(self.node(start, NodeKind::Was, Some(old), &[])?);
        }
        Ok(())
    }
}
