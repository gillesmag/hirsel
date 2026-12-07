//! RFC 8785 (JCS) canonical JSON: the one spelling of strings and numbers
//! and the one key order every canonical writer and checker in the
//! workspace uses. It takes no JSON library; callers walk their own values.
use std::cmp::Ordering;
use std::fmt::{self, Write};

/// Write `text` as a JSON string (RFC 8785 §3.2.2.2): `"` and `\` escaped,
/// the five short control escapes, other controls as lowercase `\u00xx`,
/// everything else as its UTF-8.
pub fn write_string(text: &str, out: &mut impl Write) -> fmt::Result {
    out.write_char('"')?;
    for ch in text.chars() {
        match ch {
            '"' => out.write_str("\\\""),
            '\\' => out.write_str("\\\\"),
            '\u{08}' => out.write_str("\\b"),
            '\u{09}' => out.write_str("\\t"),
            '\u{0a}' => out.write_str("\\n"),
            '\u{0c}' => out.write_str("\\f"),
            '\u{0d}' => out.write_str("\\r"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32),
            c => out.write_char(c),
        }?;
    }
    out.write_char('"')
}

/// The order of two object keys (RFC 8785 §3.2.3): by their UTF-16 code
/// units, not their UTF-8 bytes.
pub fn key_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `value` as ECMAScript's `Number.prototype.toString` spells it (RFC 8785
/// §3.2.2.3), or `None` for NaN and the infinities, which JSON cannot hold.
/// Both `0` and `-0` are `0`.
pub fn number(value: f64) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some("0".into());
    }
    let (digits, n) = shortest(value.abs())?;
    let k = digits.len() as i32;
    let mut out = String::with_capacity(k as usize + 8);
    if value < 0.0 {
        out.push('-');
    }
    if k <= n && n <= 21 {
        out.push_str(&digits);
        out.extend(std::iter::repeat_n('0', (n - k) as usize));
    } else if 0 < n && n <= 21 {
        out.push_str(&digits[..n as usize]);
        out.push('.');
        out.push_str(&digits[n as usize..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-n) as usize));
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        write!(out, "e{:+}", n - 1).ok()?;
    }
    Some(out)
}

/// The shortest digits that round-trip to `value` and the decimal exponent
/// `n` of ECMAScript's layout, value = 0.digits × 10^n. `{:e}` gives the
/// shortest digits closest to the value, but where the value lies exactly
/// halfway between two such candidates it takes the upper one; ECMAScript
/// takes the even one (`1424953923781206.25` is `…206.2`, not `…206.3`).
fn shortest(value: f64) -> Option<(String, i32)> {
    let (mut digits, exponent) = split(&format!("{value:e}"))?;
    let last = *digits.as_bytes().last()?;
    if last % 2 == 1 {
        let lower = format!("{}{}", &digits[..digits.len() - 1], (last - 1) as char);
        let scale = exponent - (lower.len() as i32 - 1);
        if format!("{lower}e{scale}").parse::<f64>() == Ok(value) {
            // Only a real candidate pays for the exact expansion.
            let (exact, exact_exponent) = split(&format!("{value:.766e}"))?;
            if exact_exponent == exponent && exact == format!("{lower}5") {
                digits = lower;
            }
        }
    }
    Some((digits, exponent + 1))
}

/// `d[.ddd]e<exponent>` as its digits, trailing zeros dropped, and exponent.
fn split(scientific: &str) -> Option<(String, i32)> {
    let (mantissa, exponent) = scientific.split_once('e')?;
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_end_matches('0');
    Some((digits.to_owned(), exponent.parse().ok()?))
}

#[cfg(test)]
mod laws {
    use super::*;

    /// RFC 8785 Appendix B's IEEE 754 vectors, each checked against an
    /// ECMAScript engine's `Number.prototype.toString`.
    #[test]
    fn numbers_spell_as_rfc_8785_appendix_b() {
        for (bits, expected) in [
            (0x0000000000000000_u64, Some("0")),
            (0x8000000000000000, Some("0")),
            (0x0000000000000001, Some("5e-324")),
            (0x8000000000000001, Some("-5e-324")),
            (0x7fefffffffffffff, Some("1.7976931348623157e+308")),
            (0xffefffffffffffff, Some("-1.7976931348623157e+308")),
            (0x4340000000000000, Some("9007199254740992")),
            (0xc340000000000000, Some("-9007199254740992")),
            (0x4430000000000000, Some("295147905179352830000")),
            (0x7fffffffffffffff, None),
            (0x7ff0000000000000, None),
            (0x44b52d02c7e14af5, Some("9.999999999999997e+22")),
            (0x44b52d02c7e14af6, Some("1e+23")),
            (0x44b52d02c7e14af7, Some("1.0000000000000001e+23")),
            (0x444b1ae4d6e2ef4e, Some("999999999999999700000")),
            (0x444b1ae4d6e2ef4f, Some("999999999999999900000")),
            (0x444b1ae4d6e2ef50, Some("1e+21")),
            (0x3eb0c6f7a0b5ed8c, Some("9.999999999999997e-7")),
            (0x3eb0c6f7a0b5ed8d, Some("0.000001")),
            (0x41b3de4355555553, Some("333333333.3333332")),
            (0x41b3de4355555554, Some("333333333.33333325")),
            (0x41b3de4355555555, Some("333333333.3333333")),
            (0x41b3de4355555556, Some("333333333.3333334")),
            (0x41b3de4355555557, Some("333333333.33333343")),
            (0xbecbf647612f3696, Some("-0.0000033333333333333333")),
            (0x43143ff3c1cb0959, Some("1424953923781206.2")),
            // An exact tie (…992.75) whose upper candidate is even and kept.
            (0x430c6bf52633ffc6, Some("999999999999992.8")),
        ] {
            assert_eq!(
                number(f64::from_bits(bits)).as_deref(),
                expected,
                "{bits:016x}"
            );
        }
    }

    /// RFC 8785 §3.2.3's sorting example: UTF-16 order puts U+1F600 (a
    /// surrogate pair, 0xD83D) before U+FB33, which UTF-8 order reverses.
    #[test]
    fn keys_order_by_utf16_code_units() {
        let mut keys = [
            "\u{20ac}",
            "\r",
            "\u{fb33}",
            "1",
            "\u{1f600}",
            "\u{80}",
            "\u{f6}",
        ];
        keys.sort_by(|a, b| key_order(a, b));
        assert_eq!(
            keys,
            [
                "\r",
                "1",
                "\u{80}",
                "\u{f6}",
                "\u{20ac}",
                "\u{1f600}",
                "\u{fb33}"
            ]
        );
    }
}
