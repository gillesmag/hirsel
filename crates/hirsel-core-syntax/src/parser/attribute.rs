use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn attributes(&mut self, c: &mut Nodes) -> Parsed<bool> {
        let mut codec_value = false;
        while self.eat(sym::AT) {
            let a = self.pos - 1;
            let n = self.name()?;
            let word = self.tokens[n.0 as usize].symbol;
            if word == sym::COMPACT {
                self.expect(sym::LPAREN)?;
                if !matches!(self.word(0), sym::U16 | sym::U32 | sym::U64) {
                    return self.fail_expected(
                        "LANG-5",
                        "u16, u32 or u64 compact width",
                        "expected compact width",
                    );
                }
                self.bump();
                self.expect(sym::RPAREN)?;
            } else if self.text_token(n.0 as usize) == "codec_value" {
                codec_value = true;
            } else if word != sym::TEST {
                self.diagnostics.push(
                    Diagnostic::error(
                        "LANG-5",
                        self.tokens[n.0 as usize].span,
                        "unknown attribute",
                    )
                    .with_comparison(
                        self.symbols.unwrap().text(word),
                        "test, compact or codec_value attribute",
                    ),
                );
                return Err(());
            }
            c.push(self.node(a, NodeKind::Attribute, Some(n), &[])?);
        }
        Ok(codec_value)
    }
}
