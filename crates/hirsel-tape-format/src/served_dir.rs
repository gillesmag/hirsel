//! The identity and rights of a crossed served Dir grant.
use crate::{Corrupt, Cursor, put_varint};
use std::num::NonZeroU64;

pub const SERVED_DIR_CAPABILITY: u8 = 14;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DirMount {
    pub stream: u32,
    pub ordinal: NonZeroU64,
}

/// Which Dir of a mount a handle designates. Every name is fixed in both
/// recording and replay: the root; a Dir its home derived through the port
/// before the mount crossed, by the server's handle id; or a Dir derived
/// through a crossed handle, by the stream and object ordinal that made it.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DirName {
    Root,
    Port(NonZeroU64),
    Tape { stream: u32, ordinal: NonZeroU64 },
}

/// A served Dir's identity: its mount and its name there.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ServedDir {
    pub mount: DirMount,
    pub name: DirName,
}

impl ServedDir {
    pub fn root(mount: DirMount) -> Self {
        Self {
            mount,
            name: DirName::Root,
        }
    }

    /// The stream that first holds this Dir as a tape object.
    pub fn home(self) -> u32 {
        match self.name {
            DirName::Root | DirName::Port(_) => self.mount.stream,
            DirName::Tape { stream, .. } => stream,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServedDirGrant {
    pub dir: ServedDir,
    pub read_only: bool,
}

impl ServedDirGrant {
    pub fn put(self, out: &mut Vec<u8>) {
        let mount = self.dir.mount;
        out.extend_from_slice(&mount.stream.to_le_bytes());
        put_varint(out, mount.ordinal.get());
        match self.dir.name {
            DirName::Root => out.push(0),
            DirName::Port(id) => {
                out.push(1);
                put_varint(out, id.get());
            }
            DirName::Tape { stream, ordinal } => {
                out.push(2);
                out.extend_from_slice(&stream.to_le_bytes());
                put_varint(out, ordinal.get());
            }
        }
        out.push(u8::from(self.read_only));
    }

    pub fn read(c: &mut Cursor<'_>) -> Result<Self, Corrupt> {
        let stream = c.u32()?;
        let ordinal = NonZeroU64::new(c.varint()?).ok_or(Corrupt)?;
        let name = match c.u8()? {
            0 => DirName::Root,
            1 => DirName::Port(NonZeroU64::new(c.varint()?).ok_or(Corrupt)?),
            2 => DirName::Tape {
                stream: c.u32()?,
                ordinal: NonZeroU64::new(c.varint()?).ok_or(Corrupt)?,
            },
            _ => return Err(Corrupt),
        };
        let read_only = match c.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Corrupt),
        };
        Ok(Self {
            dir: ServedDir {
                mount: DirMount { stream, ordinal },
                name,
            },
            read_only,
        })
    }
}
