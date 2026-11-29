//! `tls.send_secret`'s message: plain `wire` bytes with the secret and
//! length insertions that `marks` names (TLS-5, "The sink"). The runtime and
//! the evaluator check the marks from the arguments alone. The native
//! provider builds the message in memory the program never sees.

use base64ct::{Base64, Encoder};

/// Inserts `secrets[a]` unchanged.
pub const RAW: u64 = 0;
/// Inserts `secrets[a]` form-urlencoded (WHATWG URL 5.2).
pub const FORM: u64 = 1;
/// Inserts the decimal length of the range `a..b`.
pub const DECIMAL: u64 = 2;
/// Inserts the lowercase hexadecimal length of the range `a..b`.
pub const HEX: u64 = 3;
/// Inserts a run of `b` secrets starting at `a` as one padded standard base64 string.
pub const BASE64: u64 = 4;
/// Inserts JSON string contents without surrounding quotes.
pub const JSON: u64 = 5;

/// Whether `marks` is well formed for `wire_len` plain bytes and `secrets`
/// elements: groups of four words, offsets in order and inside `wire`, every
/// secret or run in bounds, and no length range holding a length group.
pub fn well_formed(marks: &[u64], wire_len: usize, secrets: usize) -> bool {
    if !marks.len().is_multiple_of(4) {
        return false;
    }
    let wire_len = wire_len as u64;
    let mut last = 0;
    for group in marks.chunks_exact(4) {
        let [at, kind, a, b] = [group[0], group[1], group[2], group[3]];
        if at < last || at > wire_len {
            return false;
        }
        last = at;
        let fits = match kind {
            RAW | FORM | JSON => a < secrets as u64 && b == 0,
            BASE64 => b > 0 && a.checked_add(b).is_some_and(|end| end <= secrets as u64),
            DECIMAL | HEX => {
                a <= b
                    && b <= wire_len
                    && !marks.chunks_exact(4).any(|other| {
                        matches!(other[1], DECIMAL | HEX) && (a..=b).contains(&other[0])
                    })
            }
            _ => false,
        };
        if !fits {
            return false;
        }
    }
    true
}

fn form_len(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .map(|&byte| if keeps(byte) || byte == b' ' { 1 } else { 3 })
        .sum()
}

fn keeps(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'*' | b'-' | b'.' | b'_')
}

fn digits(mut n: u64, base: u64) -> ([u8; 20], usize) {
    let mut out = [0u8; 20];
    let mut len = 0;
    loop {
        out[len] = b"0123456789abcdef"[(n % base) as usize];
        len += 1;
        n /= base;
        if n == 0 {
            break;
        }
    }
    out[..len].reverse();
    (out, len)
}

fn base64_len(parts: &[&[u8]]) -> usize {
    let bytes = parts
        .iter()
        .try_fold(0usize, |n, part| n.checked_add(part.len()));
    bytes
        .and_then(|n| base64::encoded_len(n, true))
        .expect("base64 run exceeds address space")
}

fn append_base64(parts: &[&[u8]], out: &mut Vec<u8>) {
    let start = out.len();
    let len = base64_len(parts);
    if len == 0 {
        return;
    }
    out.resize(start + len, 0);
    let mut encoder = Encoder::<Base64>::new(&mut out[start..]).expect("nonempty base64 output");
    for part in parts {
        encoder.encode(part).expect("reserved base64 output");
    }
    encoder.finish().expect("reserved base64 padding");
}

fn json_contents(bytes: &[u8], mut append: impl FnMut(&[u8])) {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        let unicode_escape;
        append(match byte {
            b'"' => br#"\""#,
            b'\\' => br"\\",
            8 => br"\b",
            b'\t' => br"\t",
            b'\n' => br"\n",
            12 => br"\f",
            b'\r' => br"\r",
            0..=31 => {
                unicode_escape = [
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX_DIGITS[(byte >> 4) as usize],
                    HEX_DIGITS[(byte & 15) as usize],
                ];
                &unicode_escape
            }
            _ => std::slice::from_ref(byte),
        });
    }
}

fn insertion_len(secrets: &[&[u8]], group: &[u64]) -> usize {
    let a = group[2] as usize;
    match group[1] {
        RAW => secrets[a].len(),
        FORM => form_len(secrets[a]),
        BASE64 => base64_len(&secrets[a..a + group[3] as usize]),
        JSON => {
            let mut len = 0usize;
            json_contents(secrets[a], |chunk| {
                len = len
                    .checked_add(chunk.len())
                    .expect("JSON string exceeds address space")
            });
            len
        }
        _ => unreachable!("expected a secret insertion"),
    }
}

/// The length of the range `a..b`: its plain bytes and the secret
/// insertions whose offset lies in `a..=b`.
fn range_len(secrets: &[&[u8]], marks: &[u64], a: u64, b: u64) -> u64 {
    marks
        .chunks_exact(4)
        .filter(|group| !matches!(group[1], DECIMAL | HEX) && (a..=b).contains(&group[0]))
        .map(|group| insertion_len(secrets, group))
        .try_fold(b - a, |n, len| n.checked_add(len as u64))
        .expect("length range exceeds address space")
}

fn group_len(secrets: &[&[u8]], marks: &[u64], group: &[u64]) -> usize {
    match group[1] {
        RAW | FORM | BASE64 | JSON => insertion_len(secrets, group),
        kind => {
            let base = if kind == DECIMAL { 10 } else { 16 };
            digits(range_len(secrets, marks, group[2], group[3]), base).1
        }
    }
}

/// The message's length, for reserving its storage exactly once. `marks`
/// must be well formed.
pub fn message_len(wire: &[u8], secrets: &[&[u8]], marks: &[u64]) -> usize {
    marks
        .chunks_exact(4)
        .map(|group| group_len(secrets, marks, group))
        .try_fold(wire.len(), usize::checked_add)
        .expect("message exceeds address space")
}

/// Appends the message to `out`, which the caller reserved with
/// `message_len` so that no secret byte is left behind by a reallocation.
/// `marks` must be well formed.
pub fn compose(wire: &[u8], secrets: &[&[u8]], marks: &[u64], out: &mut Vec<u8>) {
    let mut from = 0;
    for group in marks.chunks_exact(4) {
        let at = group[0] as usize;
        out.extend_from_slice(&wire[from..at]);
        from = at;
        match group[1] {
            RAW => out.extend_from_slice(secrets[group[2] as usize]),
            FORM => {
                for &byte in secrets[group[2] as usize] {
                    if keeps(byte) {
                        out.push(byte);
                    } else if byte == b' ' {
                        out.push(b'+');
                    } else {
                        let hex = b"0123456789ABCDEF";
                        out.extend_from_slice(&[
                            b'%',
                            hex[(byte >> 4) as usize],
                            hex[(byte & 15) as usize],
                        ]);
                    }
                }
            }
            BASE64 => {
                let a = group[2] as usize;
                append_base64(&secrets[a..a + group[3] as usize], out);
            }
            JSON => json_contents(secrets[group[2] as usize], |chunk| {
                out.extend_from_slice(chunk)
            }),
            kind => {
                let base = if kind == DECIMAL { 10 } else { 16 };
                let (digits, len) = digits(range_len(secrets, marks, group[2], group[3]), base);
                out.extend_from_slice(&digits[..len]);
            }
        }
    }
    out.extend_from_slice(&wire[from..]);
}
