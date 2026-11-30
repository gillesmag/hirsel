//! Scalar decoding extracted from hirsel-syntax, adjusted to LANG-3 byte escapes.
use crate::{NodeId, TokenId, TokenKind, Tree};

impl Tree {
    /// Decode the static bytes denoted by a string literal expression.
    pub fn string_literal_bytes(&self, source: &str, node: NodeId) -> Option<Vec<u8>> {
        let node = self.node(node);
        let first = node.token?;
        match self.tokens[first.0 as usize].kind {
            TokenKind::String => quoted_bytes(self.token_text(source, first), false),
            TokenKind::RawLine => {
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact((node.origin.span.end - node.origin.span.start) as usize)
                    .ok()?;
                for index in first.0..node.origin.tokens.end {
                    if index != first.0 {
                        bytes.push(b'\n');
                    }
                    let line = self.token_text(source, TokenId(index));
                    bytes.extend_from_slice(&line.as_bytes()[2..]);
                }
                Some(bytes)
            }
            _ => None,
        }
    }
}

pub fn character_value(spelling: &str) -> Option<char> {
    quoted_scalar(spelling.strip_prefix('\'')?.strip_suffix('\'')?, false)
}
/// Decode a `b'...'` byte spelling: one ASCII scalar, spelled as a character
/// literal's is, or a `\xNN` escape from 00 to FF. Anything else returns None.
pub fn byte_value(spelling: &str) -> Option<u8> {
    let body = spelling.strip_prefix("b'")?.strip_suffix('\'')?;
    u8::try_from(quoted_scalar(body, true)?).ok()
}
/// The one scalar a quoted literal's body denotes; `hex` admits `\xNN`.
fn quoted_scalar(body: &str, hex: bool) -> Option<char> {
    let mut chars = body.chars();
    let first = chars.next()?;
    let value = if first == '\\' {
        match chars.next()? {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '0' => '\0',
            '\\' => '\\',
            '"' => '"',
            '\'' => '\'',
            'x' => {
                let high = chars.next()?.to_digit(16)?;
                let low = chars.next()?.to_digit(16)?;
                {
                    let n = high * 16 + low;
                    if !hex && n > 127 {
                        return None;
                    }
                    char::from_u32(n)?
                }
            }
            'u' if !hex => {
                if chars.next()? != '{' {
                    return None;
                }
                let mut value = 0u32;
                let mut count = 0;
                loop {
                    let c = chars.next()?;
                    if c == '}' {
                        break;
                    }
                    count += 1;
                    if count > 6 || !c.is_ascii_hexdigit() {
                        return None;
                    }
                    value = value.checked_mul(16)?.checked_add(c.to_digit(16)?)?;
                }
                if count == 0 {
                    return None;
                }
                char::from_u32(value)?
            }
            _ => return None,
        }
    } else {
        if first <= '\u{1f}'
            || first == '\u{7f}'
            || matches!(first, '\'' | '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            return None;
        }
        if hex && !first.is_ascii() {
            return None;
        }
        first
    };
    chars.next().is_none().then_some(value)
}

/// The bytes a quoted literal denotes (syntax.md): `".."`, `r#".."#`, and with `bytes`
/// `b".."`, `br#".."#`. Escapes are `\n \t \r \0 \\ \" \'` and `\xNN` (any byte in
/// byte strings), and in strings `\u{..}` as UTF-8; a raw body is its source bytes. The
/// lexer has refused every malformed spelling; None marks one anyway.
pub fn quoted_bytes(spelling: &str, bytes: bool) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    out.try_reserve_exact(spelling.len()).ok()?;
    quoted_into(spelling, bytes, &mut out)?;
    Some(out)
}

/// Decode into storage reserved by the caller for at least spelling.len()
/// additional bytes. The decoded body never exceeds the original spelling.
pub fn quoted_into(spelling: &str, bytes: bool, out: &mut Vec<u8>) -> Option<()> {
    let spelling = if bytes {
        spelling.strip_prefix('b')?
    } else {
        spelling
    };
    if let Some(raw) = spelling.strip_prefix('r') {
        let hashes = raw.len() - raw.trim_start_matches('#').len();
        let body = raw[hashes..].strip_prefix('"')?;
        let body = body.strip_suffix(&raw[..hashes])?.strip_suffix('"')?;
        out.extend_from_slice(body.as_bytes());
        return Some(());
    }
    cooked_into(spelling.strip_prefix('"')?.strip_suffix('"')?, bytes, out)
}

pub fn cooked_into(body: &str, bytes: bool, out: &mut Vec<u8>) -> Option<()> {
    let body = body.as_bytes();
    let mut i = 0;
    while i < body.len() {
        if body[i] != b'\\' {
            out.push(body[i]);
            i += 1;
            continue;
        }
        let b = match *body.get(i + 1)? {
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            b'0' => 0,
            c @ (b'\\' | b'"' | b'\'') => c,
            b'x' => {
                let hex = std::str::from_utf8(body.get(i + 2..i + 4)?).ok()?;
                i += 2;
                u8::from_str_radix(hex, 16).ok()?
            }
            b'u' if !bytes => {
                let close = i + body[i..].iter().position(|&c| c == b'}')?;
                let hex = std::str::from_utf8(body.get(i + 3..close)?).ok()?;
                let c = char::from_u32(u32::from_str_radix(hex, 16).ok()?)?;
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                i = close + 1;
                continue;
            }
            _ => return None,
        };
        out.push(b);
        i += 2;
    }
    Some(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatSpec {
    Default,
    Decimal(u64),
    Hex { width: u64, upper: bool },
    Fixed(u64),
    Left(u64),
    Right(u64),
    Center(u64),
}

impl FormatSpec {
    pub fn parse(spec: &str) -> Option<Self> {
        fn number(text: &str) -> Option<u64> {
            text.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| text.parse().ok())
                .flatten()
        }
        let spec = spec.strip_prefix(':')?;
        if let Some(n) = spec.strip_prefix('.').and_then(|s| s.strip_suffix('f')) {
            return Some(Self::Fixed(number(n)?));
        }
        for (prefix, make) in [
            ('<', Self::Left as fn(u64) -> Self),
            ('>', Self::Right),
            ('^', Self::Center),
        ] {
            if let Some(n) = spec.strip_prefix(prefix) {
                return Some(make(number(n)?));
            }
        }
        let (prefix, radix) = spec.split_at_checked(spec.len().checked_sub(1)?)?;
        let width = if prefix.is_empty() {
            0
        } else {
            number(prefix.strip_prefix('0')?)?
        };
        match radix {
            "d" => Some(Self::Decimal(width)),
            "x" | "X" => Some(Self::Hex {
                width,
                upper: radix == "X",
            }),
            _ => None,
        }
    }
}
