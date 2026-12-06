use super::{EVENT, LOSS, Loss, MAX_BODY, Record, SPAN, START_LOST};

/// Decode one complete record from a drained ring and return its encoded size.
pub fn decode(raw: &[u8]) -> Option<(Record<'_>, usize)> {
    let word = |at| {
        let w: &[u8; 8] = raw.get(at..at + 8)?.try_into().ok()?;
        Some(u64::from_le_bytes(*w))
    };
    let header = word(0)?;
    let stamp = word(8)?;
    let len = (header >> 16) as u16 as usize;
    let name = (header >> 32) as u32;
    let flags = (header >> 8) & 255;
    let size = 16 + len.next_multiple_of(8);
    let body = raw.get(..size)?.get(16..16 + len)?;
    let record = match header & 255 {
        EVENT if flags == 0 && len <= MAX_BODY => Record::Event { name, stamp, body },
        SPAN if flags <= START_LOST && (16..=16 + MAX_BODY).contains(&len) => Record::Span {
            name,
            id: word(24)?,
            start: if flags == START_LOST {
                None
            } else {
                Some(word(16)?)
            },
            end: stamp,
            body: &body[16..],
        },
        LOSS if flags == 0 && name == 0 && len == 32 => Record::Loss(Loss {
            dropped: [word(16)?, word(24)?],
            first: word(32)?,
            last: word(40)?,
        }),
        _ => return None,
    };
    Some((record, size))
}
