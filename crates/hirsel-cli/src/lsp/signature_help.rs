use hirsel_core_syntax::{Span, Symbols, Token, TokenKind, lex};
use serde_json::{Value, json};

struct Frame {
    closing: TokenKind,
    callee: Option<Span>,
    commas: usize,
}

fn closing(kind: TokenKind) -> Option<TokenKind> {
    use TokenKind::*;
    match kind {
        LParen => Some(RParen),
        LBracket => Some(RBracket),
        LBrace => Some(RBrace),
        _ => None,
    }
}

/// Find the innermost open call at the cursor. Only commas at that call's
/// delimiter depth advance its argument, even in an unfinished document.
pub(super) fn call(tokens: &[Token], cursor: u32) -> Option<(Span, usize)> {
    use TokenKind::*;
    let mut frames = Vec::<Frame>::new();
    let mut previous = None;
    let mut name = None;
    for token in tokens.iter().take_while(|token| token.span.end <= cursor) {
        if token.kind.is_trivia() {
            continue;
        }
        if let Some(closing) = closing(token.kind) {
            frames.push(Frame {
                closing,
                callee: match token.kind {
                    LParen | LBracket => name,
                    _ => None,
                },
                commas: 0,
            });
            name = None;
        } else {
            name = match token.kind {
                Ident if previous != Some(KwFn) => Some(token.span),
                Comma => {
                    if let Some(frame) = frames.last_mut() {
                        frame.commas += 1;
                    }
                    None
                }
                RParen | RBracket | RBrace => {
                    let frame = frames.pop().filter(|frame| frame.closing == token.kind);
                    if frame.is_none() {
                        frames.clear();
                    }
                    frame
                        .filter(|_| token.kind == RBracket)
                        .and_then(|frame| frame.callee)
                }
                _ => None,
            };
        }
        previous = Some(token.kind);
    }
    frames
        .iter()
        .rev()
        .find_map(|frame| (frame.closing == RParen).then_some((frame.callee?, frame.commas)))
}

/// Turn the compiler's written declaration signature into LSP parameter labels.
pub(super) fn help(signature: &str, argument: usize, label_offsets: bool) -> Option<Value> {
    use TokenKind::*;
    let lexed = lex(signature, &mut Symbols::default());
    let mut delimiters = Vec::new();
    let mut start = None;
    let mut parameters = Vec::new();
    for &index in &lexed.significant {
        let token = lexed.tokens[index];
        if delimiters.as_slice() == [RParen]
            && matches!(token.kind, Comma | RParen)
            && let Some(start) = start.replace(token.span.end as usize)
        {
            let parameter = &signature[start..token.span.start as usize];
            let label = parameter.trim();
            if !label.is_empty() {
                let label = if label_offsets {
                    // LSP parameter labels always use UTF-16 offsets, independent
                    // of the negotiated encoding for document positions.
                    let start = start + parameter.len() - parameter.trim_start().len();
                    let start = signature[..start].encode_utf16().count();
                    json!([start, start + label.encode_utf16().count()])
                } else {
                    json!(label)
                };
                parameters.push(json!({"label": label}));
            }
            if token.kind == RParen {
                if parameters.is_empty() || argument >= parameters.len() {
                    return None;
                }
                return Some(json!({
                    "signatures": [{"label": signature, "parameters": parameters}],
                    "activeSignature": 0,
                    "activeParameter": argument,
                }));
            }
        }
        if let Some(close) = closing(token.kind) {
            if delimiters.is_empty() && token.kind == LParen {
                start = Some(token.span.end as usize);
            }
            delimiters.push(close);
        } else if delimiters.last() == Some(&token.kind) {
            delimiters.pop();
        }
    }
    None
}
