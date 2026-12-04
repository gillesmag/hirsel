//! The identity and rights of a crossed served Dir grant.
use crate::{Corrupt, Cursor, put_varint};
use std::num::NonZeroU64;

pub const SERVED_DIR_CAPABILITY: u8 = 14;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DirMount {
    pub stream: u32,
    pub ordinal: NonZeroU64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServedDirGrant {
    pub mount: DirMount,
    pub read_only: bool,
}

impl ServedDirGrant {
    pub fn put(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.mount.stream.to_le_bytes());
        put_varint(out, self.mount.ordinal.get());
        out.push(u8::from(self.read_only));
    }

    pub fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        let stream = c.u32()?;
        let ordinal = NonZeroU64::new(c.varint()?).ok_or(Corrupt)?;
        let read_only = match c.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Corrupt),
        };
        Ok(Self {
            mount: DirMount { stream, ordinal },
            read_only,
        })
    }
}
