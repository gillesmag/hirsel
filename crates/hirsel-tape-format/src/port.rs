use crate::{Corrupt, PORT_CALL_WORDS};
use hirsel_core_ids::dir_port::DirOp;

/// A provision delivery's immutable words and two owned input fields.
pub struct PortCall {
    words: [u64; 9],
    boundary: usize,
    payload: Vec<u8>,
}

impl PortCall {
    pub fn from_payload(payload: Vec<u8>) -> Result<Self, Corrupt> {
        let (words, boundary) = call_header(&payload, payload.len())?;
        Ok(Self {
            words,
            boundary,
            payload,
        })
    }

    pub fn words(&self) -> &[u64; 9] {
        &self.words
    }

    pub fn field(&self, field: u64) -> &[u8] {
        if self.payload.is_empty() {
            return &[];
        }
        match field {
            1 => &self.payload[PORT_CALL_WORDS..self.boundary],
            2 => &self.payload[self.boundary..],
            _ => &[],
        }
    }

    pub fn invalidate(&mut self) {
        self.payload = Vec::new();
        self.boundary = 0;
    }
}

/// The typed words and field boundary of a served Dir call.
pub(super) fn call_header(first: &[u8], total: usize) -> Result<([u64; 9], usize), Corrupt> {
    let (header, _) = first.split_at_checked(PORT_CALL_WORDS).ok_or(Corrupt)?;
    let mut words = [0; 9];
    for (word, bytes) in words.iter_mut().zip(header.chunks_exact(8)) {
        *word = u64::from_le_bytes(bytes.try_into().unwrap());
    }
    if words[4..] != [0; 5] {
        return Err(Corrupt);
    }
    use DirOp::*;
    let (first, second) = match DirOp::from_word(words[0]).ok_or(Corrupt)? {
        Open | OpenDir | Stat | Mkdir | Remove | RemoveTree | Entries | Mkdtemp | Mkstemp
        | Write => (words[2], 0),
        Rename | RenameDir => (words[2], words[3]),
        WriteAt => (0, words[3]),
        _ => (0, 0),
    };
    let first = usize::try_from(first).map_err(|_| Corrupt)?;
    let second = usize::try_from(second).map_err(|_| Corrupt)?;
    let boundary = PORT_CALL_WORDS.checked_add(first).ok_or(Corrupt)?;
    if boundary.checked_add(second) != Some(total) {
        return Err(Corrupt);
    }
    Ok((words, boundary))
}
