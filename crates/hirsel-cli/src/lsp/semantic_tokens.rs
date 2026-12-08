use super::documents::{Encoding, Text};
use hirsel_core_syntax::{Symbols, TokenKind, lex};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[cfg(test)]
#[path = "semantic_tokens_tests.rs"]
mod tests;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Keyword,
    Function,
    Type,
    Variable,
    Number,
    String,
    Comment,
    Operator,
    Capability,
    Property,
    Constant,
}

pub(super) fn provider() -> Value {
    json!({
        "legend": {
            "tokenTypes": ["keyword", "function", "type", "variable", "number", "string", "comment", "operator", "capability", "property"],
            "tokenModifiers": ["readonly"]
        },
        "full": true
    })
}

pub(super) fn tokens(
    text: &Text,
    encoding: Encoding,
    resolved: &BTreeMap<u32, Kind>,
) -> Option<Value> {
    let source = std::str::from_utf8(&text.bytes).ok()?;
    let lexed = lex(source, &mut Symbols::default());
    let mut position = text.coordinates(encoding);
    let mut previous = TokenKind::Eof;
    let mut last_position = (0, 0);
    let mut data = Vec::new();
    for token in lexed.tokens {
        if token.kind == TokenKind::Invalid {
            previous = token.kind;
            continue;
        }
        let token_text = source.get(token.span.start as usize..token.span.end as usize)?;
        let kind = if token.kind == TokenKind::Ident {
            resolved.get(&token.span.end).copied()
        } else {
            None
        }
        .or_else(|| classify(token.kind, previous, token_text));
        if !token.kind.is_trivia() {
            previous = token.kind;
        }
        let Some(kind) = kind else { continue };
        let mut offset = token.span.start;
        for part in token_text.split_inclusive(['\r', '\n']) {
            let visible = part.trim_end_matches(['\r', '\n']);
            if !visible.is_empty() {
                let (line, column) = position(offset)?;
                let length = match encoding {
                    Encoding::Utf8 => visible.len(),
                    Encoding::Utf16 => visible.encode_utf16().count(),
                };
                let delta_line = line - last_position.0;
                let delta_column = if delta_line == 0 {
                    column - last_position.1
                } else {
                    column
                };
                let (kind, modifiers) = if matches!(kind, Kind::Constant) {
                    (Kind::Variable, 1)
                } else {
                    (kind, 0)
                };
                data.extend([delta_line, delta_column, length, kind as usize, modifiers]);
                last_position = (line, column);
            }
            offset += part.len() as u32;
        }
    }
    Some(json!({"data": data}))
}

fn classify(kind: TokenKind, previous: TokenKind, spelling: &str) -> Option<Kind> {
    use TokenKind::*;
    Some(match kind {
        Ident if previous == KwFn => Kind::Function,
        Ident if matches!(previous, KwType | KwResource) => Kind::Type,
        Ident if previous == KwConst => Kind::Constant,
        Ident if matches!(previous, KwLet | KwMut | KwTake) => Kind::Variable,
        Ident if matches!(spelling, "waits" | "noalloc") => Kind::Keyword,
        Integer | Float => Kind::Number,
        Character | Byte | String | Bytes | FormatStart | FormatMiddle | FormatEnd | FormatSpec
        | RawLine | RawLineContinuation => Kind::String,
        LineComment | DocLine => Kind::Comment,
        kind if kind.is_keyword() => Kind::Keyword,
        LParen | RParen | LBrace | RBrace | LBracket | RBracket | Semicolon | Comma | Dot
        | Colon => return None,
        kind if kind.is_punctuation() => Kind::Operator,
        _ => return None,
    })
}
