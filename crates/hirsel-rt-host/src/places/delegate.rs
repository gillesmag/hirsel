//! Convert the core Places method arguments to the fixed DelegateReq/DelegateReply
//! value codec used on the Hub lifecycle stream.
use super::{Answer, Designation, ENSURE, LIST, Slot, take_field};

const DENIED: u8 = 4;
const MALFORMED: u8 = 22;
const TOO_LARGE: u8 = 21;
const MAX: usize = 65536;

fn append_field(out: &mut Vec<u8>, field: &[u8]) -> Result<(), u8> {
    if field.len().saturating_add(4) > MAX.saturating_sub(out.len()) {
        return Err(TOO_LARGE);
    }
    out.extend_from_slice(&(field.len() as u32).to_le_bytes());
    out.extend_from_slice(field);
    Ok(())
}

fn in_partition(key: &[u8], partition: &[u8], scope: &[u8]) -> bool {
    let Some(mut tail) = key.strip_prefix(partition) else {
        return false;
    };
    if tail.is_empty() || !key.starts_with(scope) {
        return false;
    }
    while !tail.is_empty() {
        // A component must fit in this bounded key, so its shortest length
        // takes at most three bytes.
        let mut length = 0usize;
        let mut shift = 0;
        loop {
            let Some((&byte, rest)) = tail.split_first() else {
                return false;
            };
            tail = rest;
            length |= usize::from(byte & 127) << shift;
            if byte < 128 {
                if shift != 0 && byte == 0 {
                    return false;
                }
                break;
            }
            shift += 7;
            if shift > 14 {
                return false;
            }
        }
        let Some(rest) = tail.get(length..) else {
            return false;
        };
        tail = rest;
    }
    true
}

pub(super) fn frame(d: &Designation, request: &[u8]) -> Result<Vec<u8>, u8> {
    let Slot::Called(Some(partition)) = &d.slot else {
        return Err(DENIED);
    };
    let Some((&op, mut input)) = request.split_first() else {
        return Err(MALFORMED);
    };
    if !matches!(op, ENSURE | LIST) {
        return Err(DENIED);
    }
    let mut scope = partition.as_ref();
    for prefix in &d.prefixes {
        if prefix.starts_with(scope) {
            scope = prefix;
        } else if !scope.starts_with(prefix) {
            return Err(DENIED);
        }
    }
    let template = d.template().ok_or(DENIED)?;
    if template.is_some_and(|t| t.len() != 32) {
        return Err(DENIED);
    }
    let mut body = Vec::new();
    append_field(&mut body, scope)?;
    body.extend_from_slice(&u32::from(template.is_some()).to_le_bytes());
    if let Some(t) = template {
        append_field(&mut body, t)?;
    }
    body.extend_from_slice(&u32::from(op == LIST).to_le_bytes());
    if op == ENSURE {
        let key = take_field(&mut input).ok_or(MALFORMED)?;
        let seed = take_field(&mut input).ok_or(MALFORMED)?;
        if !input.is_empty() {
            return Err(MALFORMED);
        }
        if key.len() > MAX {
            return Err(TOO_LARGE);
        }
        if !in_partition(key, partition, scope) {
            return Err(DENIED);
        }
        append_field(&mut body, key)?;
        append_field(&mut body, seed)?;
    } else {
        let (&flag, rest) = input.split_first().ok_or(MALFORMED)?;
        input = rest;
        body.extend_from_slice(&u32::from(flag).to_le_bytes());
        match flag {
            0 => (),
            1 => append_field(&mut body, take_field(&mut input).ok_or(MALFORMED)?)?,
            _ => return Err(MALFORMED),
        }
        let limit = u64::from_le_bytes(input.try_into().map_err(|_| MALFORMED)?);
        body.extend_from_slice(&u32::try_from(limit).map_err(|_| MALFORMED)?.to_le_bytes());
    }
    if body.len() > MAX {
        return Err(TOO_LARGE);
    }
    let mut frame = Vec::with_capacity(body.len() + 21);
    frame.push(9);
    frame.extend_from_slice(&d.param.to_le_bytes());
    frame.extend_from_slice(&10_000u32.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u64).to_le_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

fn word(input: &mut &[u8]) -> Option<u32> {
    let (word, more) = input.split_first_chunk::<4>()?;
    *input = more;
    Some(u32::from_le_bytes(*word))
}

fn field<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = word(input)? as usize;
    let (field, more) = input.split_at_checked(n)?;
    *input = more;
    Some(field)
}

fn emit(out: &mut Vec<u8>, value: &[u8]) {
    out.extend_from_slice(&(value.len() as u64).to_le_bytes());
    out.extend_from_slice(value);
}

fn reach(input: &mut &[u8], out: &mut Vec<u8>) -> Option<()> {
    for _ in 0..2 {
        let text = std::str::from_utf8(field(input)?).ok()?;
        emit(out, text.as_bytes());
    }
    Some(())
}

fn refused(input: &mut &[u8]) -> Option<Answer> {
    let mut payload = Vec::new();
    let tag = match word(input)? {
        0 => {
            let kind = u8::try_from(word(input)?).ok()?;
            let n = match kind {
                0 | 2..=4 => u64::from(word(input)?),
                1 | 5..=9 => {
                    let (n, rest) = input.split_first_chunk::<8>()?;
                    *input = rest;
                    u64::from_le_bytes(*n)
                }
                10..=12 => 0,
                _ => return None,
            };
            payload.push(kind);
            payload.extend_from_slice(&n.to_le_bytes());
            1
        }
        1 => 2,
        2 => 3,
        3 => 4,
        4 => 5,
        5 => 6,
        6 => 10,
        7 => 24,
        8 => 21,
        _ => return None,
    };
    Some((tag, payload))
}

pub(super) fn answer(op: u8, mut input: &[u8]) -> Option<Answer> {
    if word(&mut input)? != u32::from(op == LIST) {
        return None;
    }
    let result = match word(&mut input)? {
        0 => {
            let mut out = Vec::new();
            if op == ENSURE {
                let tag = word(&mut input)?;
                if tag > 1 {
                    return None;
                }
                out.push(u8::from(tag == 0));
                reach(&mut input, &mut out)?;
            } else {
                let count = word(&mut input)?;
                out.extend_from_slice(&u64::from(count).to_le_bytes());
                for _ in 0..count {
                    emit(&mut out, field(&mut input)?);
                    reach(&mut input, &mut out)?;
                }
            }
            (0, out)
        }
        1 => refused(&mut input)?,
        _ => return None,
    };
    input.is_empty().then_some(result)
}
