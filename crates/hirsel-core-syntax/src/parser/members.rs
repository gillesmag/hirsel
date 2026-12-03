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

    /// SEM-10: `was old` after a field's type or a variant, once per earlier name.
    /// `was` stays a name: a field `was: T` on the next line is a field.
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
