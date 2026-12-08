use super::*;

#[inline(always)]
pub(super) fn letter(byte: u8) -> bool {
    BYTE_CLASS[byte as usize] == BYTE_IDENT
}
#[inline(always)]
pub(super) fn name_byte(byte: u8) -> bool {
    matches!(BYTE_CLASS[byte as usize], BYTE_IDENT | BYTE_DIGIT)
}
pub(super) fn digit_value(byte: u8) -> Option<u32> {
    match byte {
        b'0'..=b'9' => Some((byte - b'0') as u32),
        b'a'..=b'f' => Some((byte - b'a' + 10) as u32),
        b'A'..=b'F' => Some((byte - b'A' + 10) as u32),
        _ => None,
    }
}
// Decode at most four bytes, so malformed byte streams still take linear time.
pub(super) fn scalar(bytes: &[u8]) -> (Option<char>, usize) {
    let Some(&first) = bytes.first() else {
        return (None, 0);
    };
    let len = match first {
        0..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return (None, 1),
    };
    let ch = bytes
        .get(..len)
        .and_then(|b| std::str::from_utf8(b).ok())
        .and_then(|s| s.chars().next());
    if ch.is_some() { (ch, len) } else { (None, 1) }
}
pub(super) fn bidi(ch: char) -> bool {
    matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

pub(super) fn punctuation(bytes: &[u8]) -> Option<(usize, TokenKind)> {
    // Longest match on at most three bytes: bounded work per source position (#21).
    let at = |i: usize| bytes.get(i).copied();
    let two = |second: u8, long: TokenKind, short: TokenKind| {
        if at(1) == Some(second) {
            (2, long)
        } else {
            (1, short)
        }
    };
    Some(match at(0)? {
        b'(' => (1, TokenKind::LParen),
        b')' => (1, TokenKind::RParen),
        b'[' => (1, TokenKind::LBracket),
        b']' => (1, TokenKind::RBracket),
        b'{' => (1, TokenKind::LBrace),
        b'}' => (1, TokenKind::RBrace),
        b',' => (1, TokenKind::Comma),
        b':' => two(b':', TokenKind::DoubleColon, TokenKind::Colon),
        b';' => (1, TokenKind::Semicolon),
        b'@' => (1, TokenKind::At),
        b'?' => match (at(1), at(2)) {
            (Some(b'='), Some(b'>')) => (3, TokenKind::QuestionFatArrow),
            _ => (1, TokenKind::Question),
        },
        b'~' => (1, TokenKind::Tilde),
        b'.' => match (at(1), at(2)) {
            (Some(b'.'), Some(b'=')) => (3, TokenKind::DotDotEq),
            (Some(b'.'), _) => (2, TokenKind::DotDot),
            _ => (1, TokenKind::Dot),
        },
        b'<' => match (at(1), at(2)) {
            (Some(b'<'), Some(b'=')) => (3, TokenKind::ShlEq),
            (Some(b'<'), _) => (2, TokenKind::Shl),
            (Some(b'='), _) => (2, TokenKind::Le),
            _ => (1, TokenKind::Lt),
        },
        b'>' => match (at(1), at(2)) {
            (Some(b'>'), Some(b'=')) => (3, TokenKind::ShrEq),
            (Some(b'>'), _) => (2, TokenKind::Shr),
            (Some(b'='), _) => (2, TokenKind::Ge),
            _ => (1, TokenKind::Gt),
        },
        b'-' => match at(1) {
            Some(b'>') => (2, TokenKind::Arrow),
            Some(b'=') => (2, TokenKind::MinusEq),
            _ => (1, TokenKind::Minus),
        },
        b'=' => match at(1) {
            Some(b'>') => (2, TokenKind::FatArrow),
            Some(b'=') => (2, TokenKind::EqEq),
            _ => (1, TokenKind::Eq),
        },
        b'&' => match at(1) {
            Some(b'&') => (2, TokenKind::AndAnd),
            Some(b'=') => (2, TokenKind::AmpEq),
            _ => (1, TokenKind::Amp),
        },
        b'|' => match at(1) {
            Some(b'|') => (2, TokenKind::OrOr),
            Some(b'=') => (2, TokenKind::PipeEq),
            _ => (1, TokenKind::Pipe),
        },
        b'!' => two(b'=', TokenKind::Ne, TokenKind::Bang),
        b'+' => two(b'=', TokenKind::PlusEq, TokenKind::Plus),
        b'*' => two(b'=', TokenKind::StarEq, TokenKind::Star),
        b'/' => two(b'=', TokenKind::SlashEq, TokenKind::Slash),
        b'%' => two(b'=', TokenKind::PercentEq, TokenKind::Percent),
        b'^' => two(b'=', TokenKind::CaretEq, TokenKind::Caret),
        _ => return None,
    })
}

#[test]
fn sparse_sources_keep_small_token_tables() {
    let payload = " ".repeat(1 << 20);
    for (prefix, suffix, kinds, significant) in [
        ("", "", vec![TokenKind::Eof], vec![0]),
        (
            "//",
            "",
            vec![TokenKind::LineComment, TokenKind::Eof],
            vec![1],
        ),
        (
            "\"",
            "\"",
            vec![TokenKind::String, TokenKind::Eof],
            vec![0, 1],
        ),
    ] {
        let source = format!("{prefix}{payload}{suffix}");
        let result = lex(&source, &mut Symbols::default());
        assert!(result.diagnostics.is_empty());
        assert_eq!(
            result
                .tokens
                .iter()
                .map(|token| token.kind)
                .collect::<Vec<_>>(),
            kinds
        );
        assert_eq!(result.significant, significant);
        assert_eq!(result.tokens[0].span.end as usize, source.len());
        let reserved = result.tokens.capacity() * std::mem::size_of::<Token>()
            + result.significant.capacity() * std::mem::size_of::<usize>();
        assert!(
            reserved < source.len(),
            "token tables reserved {reserved} bytes"
        );
    }
}
