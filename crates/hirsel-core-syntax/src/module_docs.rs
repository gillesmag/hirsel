use crate::{Diagnostic, Span, SyntaxFile, TokenKind, blank_boundary};

pub struct ModuleDoc {
    pub text: String,
    pub example: Option<DocExample>,
}

pub struct DocExample {
    pub text: String,
    /// One-based line number of the first line inside the fence.
    pub line: usize,
}

impl SyntaxFile {
    pub fn module_doc(&self) -> Result<Option<ModuleDoc>, Diagnostic> {
        let Some(first) = self.tree.tokens.first() else {
            return Ok(None);
        };
        let mut lines = Vec::new();
        let mut end = first.span.start;
        let mut bytes = 0;
        for token in &self.tree.tokens {
            let span = token.span;
            if token.kind != TokenKind::LineComment || blank_boundary(&self.source, end, span.start)
            {
                break;
            }
            let Some(body) =
                self.source[span.start as usize..span.end as usize].strip_prefix("//!")
            else {
                break;
            };
            let body = body
                .strip_prefix(' ')
                .unwrap_or(body)
                .trim_end_matches('\r');
            bytes += body.len() + usize::from(!lines.is_empty());
            if bytes > 4096 {
                return Err(doc_error(span, "module documentation exceeds 4096 bytes"));
            }
            lines.push((body, span));
            end = span.end;
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let mut fence: Option<(u8, usize, Span, bool)> = None;
        let mut example: Option<DocExample> = None;
        let mut code = Vec::new();
        for &(line, span) in &lines {
            let marker = fence_marker(line);
            if let Some((kind, width, opening, hirsel)) = fence {
                if marker.is_some_and(|(mark, size, info)| {
                    mark == kind && size >= width && info.is_empty()
                }) {
                    if hirsel {
                        example = Some(DocExample {
                            text: code.join("\n"),
                            line: self.source[..opening.start as usize]
                                .bytes()
                                .filter(|&b| b == b'\n')
                                .count()
                                + 2,
                        });
                    }
                    fence = None;
                } else if hirsel {
                    if code.len() == 30 {
                        return Err(doc_error(
                            span,
                            "a module documentation example exceeds 30 lines",
                        ));
                    }
                    code.push(line);
                }
            } else if let Some((kind, width, info)) = marker {
                let hirsel = kind == b'`' && info == "hirsel";
                if hirsel && example.is_some() {
                    return Err(doc_error(
                        span,
                        "a module can document only one Hirsel example",
                    ));
                }
                fence = Some((kind, width, span, hirsel));
            } else if has_raw_html(line) {
                return Err(doc_error(
                    span,
                    "raw HTML is forbidden in module documentation",
                ));
            }
        }
        if let Some((_, _, span, true)) = fence {
            return Err(doc_error(
                span,
                "unclosed Hirsel fence in module documentation",
            ));
        }
        Ok(Some(ModuleDoc {
            text: lines
                .iter()
                .map(|(line, _)| *line)
                .collect::<Vec<_>>()
                .join("\n"),
            example,
        }))
    }
}

fn doc_error(span: Span, message: &str) -> Diagnostic {
    Diagnostic::error("LANG-1", span, message)
}

fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let tail = line.trim_start_matches(' ');
    let kind = *tail.as_bytes().first()?;
    if line.len() - tail.len() > 3 || !matches!(kind, b'`' | b'~') {
        return None;
    }
    let width = tail.bytes().take_while(|&b| b == kind).count();
    let info = tail[width..].trim_matches([' ', '\t']);
    (width >= 3 && (kind != b'`' || !info.contains('`'))).then_some((kind, width, info))
}

fn has_raw_html(line: &str) -> bool {
    let mut rest = line;
    while let Some(at) = rest.find(['`', '<', '\\']) {
        rest = &rest[at..];
        if let Some(escaped) = rest.strip_prefix('\\') {
            rest = &escaped[escaped.chars().next().map_or(0, char::len_utf8)..];
        } else if rest.starts_with('`') {
            let width = rest.bytes().take_while(|&b| b == b'`').count();
            let after = &rest[width..];
            rest = end_code_span(after, width).unwrap_or(after);
        } else {
            rest = &rest[1..];
            let tag = rest.strip_prefix('/').unwrap_or(rest);
            let name_len = tag
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
                .count();
            if rest.starts_with(['!', '?'])
                || (tag.starts_with(|c: char| c.is_ascii_alphabetic())
                    && (name_len == tag.len()
                        || tag[name_len..].starts_with(|c: char| {
                            c.is_ascii_whitespace() || c == '/' || c == '>'
                        })))
            {
                return true;
            }
        }
    }
    false
}

fn end_code_span(mut rest: &str, width: usize) -> Option<&str> {
    while let Some(at) = rest.find('`') {
        let count = rest[at..].bytes().take_while(|&b| b == b'`').count();
        rest = &rest[at + count..];
        if count == width {
            return Some(rest);
        }
    }
    None
}
