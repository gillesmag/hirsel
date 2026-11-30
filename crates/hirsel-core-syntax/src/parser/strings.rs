use super::*;

impl<const BORROWED: bool> Parser<'_, BORROWED> {
    pub(super) fn string_expression(&mut self, start: usize) -> Parsed<NodeId> {
        match self.current.kind {
            TokenKind::FormatStart => self.interpolation(start),
            TokenKind::RawLine => self.raw_lines(start),
            _ => self.missing_field_expression(),
        }
    }

    fn raw_lines(&mut self, start: usize) -> Parsed<NodeId> {
        if self.mode == ParseMode::Data {
            return self.fail("LANG-3", "a data string cannot use raw lines");
        }
        let first = self.bump();
        while self.current.kind == TokenKind::RawLineContinuation {
            self.bump();
        }
        self.node(start, NodeKind::Literal, Some(first), &[])
    }

    fn missing_field_expression<T>(&mut self) -> Parsed<T> {
        let start = self.current.span.start;
        self.diagnostics.push(Diagnostic::error(
            "LANG-3",
            Span {
                start,
                end: start + 1,
            },
            "expected an expression in the format field",
        ));
        Err(())
    }
    fn interpolation(&mut self, s: usize) -> Parsed<NodeId> {
        if self.mode == ParseMode::Data {
            return self.fail("LANG-3", "a data string cannot contain format fields");
        }
        let mut parts: Nodes = smallvec![];
        loop {
            let at = self.pos;
            let segment = self.bump();
            parts.push(self.node(at, NodeKind::FormatText, Some(segment), &[])?);
            let field = self.pos;
            if self.newline() || self.eof() {
                // The scanner reports the opening delimiter at the end of its line.
                return Err(());
            }
            if matches!(
                self.current.kind,
                TokenKind::FormatEnd | TokenKind::FormatMiddle | TokenKind::FormatSpec
            ) {
                return self.missing_field_expression();
            }
            let expression = self.expr(0)?;
            let spec = if self.current.kind == TokenKind::FormatSpec {
                let raw = self.text_token(self.index());
                if FormatSpec::parse(raw).is_none() {
                    return self.fail("LANG-3", "invalid static format specification");
                }
                Some(self.bump())
            } else {
                None
            };
            parts.push(self.node(field, NodeKind::FormatField, spec, &[expression])?);
            match self.token(0).kind {
                TokenKind::FormatMiddle => continue,
                TokenKind::FormatEnd => {
                    let at = self.pos;
                    let segment = self.bump();
                    parts.push(self.node(at, NodeKind::FormatText, Some(segment), &[])?);
                    break;
                }
                _ if self.newline() || self.eof() => return Err(()),
                _ => return self.fail("LANG-3", "expected the end of this format field"),
            }
        }
        self.node(s, NodeKind::Interpolation, None, &parts)
    }
}
