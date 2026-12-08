use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn attributes(&mut self, c: &mut Nodes) -> Parsed<bool> {
        let mut function_attribute = false;
        while self.eat(sym::AT) {
            let a = self.pos - 1;
            let n = self.name()?;
            let word = self.tokens[n.0 as usize].symbol;
            if word == sym::NOALLOC {
                self.diagnostics.push(Diagnostic::error(
                    "LANG-5",
                    self.tokens[n.0 as usize].span,
                    "write `noalloc` after the callable signature, for example `fn f() noalloc {}`",
                ));
                return Err(());
            }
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
            } else if matches!(
                self.text_token(n.0 as usize),
                "codec_value" | "private_kernel"
            ) {
                function_attribute = true;
            } else if self.text_token(n.0 as usize) == "validate" {
                // HCFG-VALIDATE-1: the hook is one function name of the declaring module.
                self.expect(sym::LPAREN)?;
                self.name()?;
                self.expect(sym::RPAREN)?;
            } else if word != sym::TEST {
                self.diagnostics.push(
                    Diagnostic::error(
                        "LANG-5",
                        self.tokens[n.0 as usize].span,
                        "unknown attribute",
                    )
                    .with_comparison(
                        self.symbols.unwrap().text(word),
                        "test, compact, codec_value, private_kernel or validate",
                    ),
                );
                return Err(());
            }
            c.push(self.node(a, NodeKind::Attribute, Some(n), &[])?);
        }
        Ok(function_attribute)
    }
}

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn visibility_and_cold(&mut self, c: &mut Nodes) -> Parsed<bool> {
        let visibility = if self.eat(sym::PUB) {
            Some(NodeKind::Public)
        } else if self.eat(sym::PKG) {
            Some(NodeKind::PackageVisibility)
        } else {
            None
        };
        if let Some(kind) = visibility {
            c.push(self.node(self.pos - 1, kind, None, &[])?);
            if self.at(sym::OPAQUE) {
                if !matches!(self.word(1), sym::TYPE | sym::RESOURCE | sym::SCOPED) {
                    return self.fail("LANG-5", "`opaque` requires a type declaration");
                }
                self.bump();
                c.push(self.node(self.pos - 1, NodeKind::Opaque, None, &[])?);
            }
        }
        // `cold` is contextual: it marks the function item that follows (LANG-8).
        if self.at(sym::COLD) {
            if self.word(1) != sym::FN {
                return self.fail(
                    "LANG-5",
                    "`cold` stands only before `fn` in a function item",
                );
            }
            self.bump();
            c.push(self.node(self.pos - 1, NodeKind::Cold, None, &[])?);
        }
        Ok(visibility.is_some())
    }
}
