//! Admitting a module by its blocks: [`named`] reads the head and table a module
//! claims, and [`assemble`] reads and checks only the blocks a verified base of
//! the same pool does not already hold.

use crate::geometry::{DIGEST, File, block_digest, composed, front_lengths, read_front};
use crate::{HEADER, Header, Malformed};
use hirsel_core_ids::ContentHash;
use std::collections::HashMap;
use std::io;

/// Where a module's bytes are read from: a file at offsets, or bytes in memory.
pub trait Source {
    fn len(&self) -> io::Result<u64>;
    /// Fill `buf` with the bytes at `offset`.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

impl Source for [u8] {
    fn len(&self) -> io::Result<u64> {
        Ok(<[u8]>::len(self) as u64)
    }
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        let from = usize::try_from(offset).map_err(|_| io::ErrorKind::UnexpectedEof)?;
        let bytes = from
            .checked_add(buf.len())
            .and_then(|to| self.get(from..to))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buf.copy_from_slice(bytes);
        Ok(())
    }
}

impl Source for Vec<u8> {
    fn len(&self) -> io::Result<u64> {
        Source::len(&self[..])
    }
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        self[..].read_at(buf, offset)
    }
}

impl Source for std::fs::File {
    fn len(&self) -> io::Result<u64> {
        Ok(self.metadata()?.len())
    }
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buf, offset)
    }
}

/// Why [`assemble`] or [`named`] gave no module.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    Read(io::ErrorKind),
    /// The bytes are no module.
    Malformed(Malformed),
    /// The head and table compose to another digest, or a block disagrees with
    /// its table entry.
    Digest,
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        Self::Read(error.kind())
    }
}

/// The checked head, geometry and table at the front of `source`.
struct Front {
    header: Header,
    /// The head and geometry.
    bytes: Vec<u8>,
    table: Vec<u8>,
    file: File,
}

impl Front {
    fn read(source: &(impl Source + ?Sized)) -> Result<Self, Refused> {
        let length = source.len()?;
        let mut bytes = vec![0; HEADER];
        source.read_at(&mut bytes, 0)?;
        let header = Header::read(&bytes).map_err(Refused::Malformed)?;
        let (geometry_len, _) = front_lengths(&bytes);
        if geometry_len as u64 > length {
            return Err(Refused::Malformed(Malformed::Geometry));
        }
        bytes.resize(HEADER + geometry_len, 0);
        source.read_at(&mut bytes[HEADER..], HEADER as u64)?;
        let (_, file) = read_front(&bytes).map_err(Refused::Malformed)?;
        if length != file.len as u64 {
            return Err(Refused::Malformed(Malformed::Sections));
        }
        let mut table = vec![0; DIGEST * file.blocks];
        source.read_at(&mut table, file.front as u64)?;
        Ok(Self {
            header,
            bytes,
            table,
            file,
        })
    }
}

/// The header and digest the module at `source` claims: its head, geometry and
/// block table composed. No block is read, so this names a module and proves
/// nothing about its bytes; [`assemble`] checks them against the name.
pub fn named(source: &(impl Source + ?Sized)) -> Result<(Header, ContentHash), Refused> {
    let front = Front::read(source)?;
    Ok((front.header, composed(&front.bytes, &front.table)))
}

/// A module's file bytes whose every block matched a table that composes to
/// [`Self::digest`]. Only [`assemble`] makes one, so a `Verified` is the proof
/// that a later [`assemble`] may take its blocks without reading them again.
pub struct Verified {
    bytes: Vec<u8>,
    digest: ContentHash,
}

impl Verified {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn digest(&self) -> ContentHash {
        self.digest
    }
}

impl std::fmt::Debug for Verified {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Verified")
            .field("digest", &self.digest)
            .field("len", &self.bytes.len())
            .finish()
    }
}

/// What [`assemble`] did.
#[derive(Debug)]
pub struct Assembly {
    pub module: Verified,
    /// The blocks read from the source and hashed.
    pub read: usize,
    /// The blocks taken from the base.
    pub reused: usize,
}

/// The module `expected` names, from `source`. The head and table are read and
/// must compose to `expected` before any block is. A block whose table entry
/// (section, index, offset, length and digest) equals `base`'s entry for the same
/// section and index keeps `base`'s bytes, which lie at the same offset; every
/// other block is read from `source` and checked against its entry. A refusal
/// consumes `base`.
pub fn assemble(
    source: &(impl Source + ?Sized),
    expected: ContentHash,
    base: Option<Verified>,
) -> Result<Assembly, Refused> {
    let front = Front::read(source)?;
    if composed(&front.bytes, &front.table) != expected {
        return Err(Refused::Digest);
    }
    let file = front.file;
    let held: HashMap<_, _> = match &base {
        Some(base) => {
            let bytes = &base.bytes;
            let (_, held) = read_front(&bytes[..HEADER + front_lengths(bytes).0])
                .expect("a verified module has a well-formed front");
            let table = &bytes[held.front..held.front + DIGEST * held.blocks];
            held.blocks()
                .zip(table.chunks_exact(DIGEST))
                .map(|((id, index, offset, len), digest)| {
                    let digest: [u8; DIGEST] = digest.try_into().unwrap();
                    ((id, index), (offset, len, digest))
                })
                .collect()
        }
        None => HashMap::new(),
    };
    let mut bytes = base.map(|base| base.bytes).unwrap_or_default();
    bytes.resize(file.len, 0);
    bytes[..file.front].copy_from_slice(&front.bytes);
    bytes[file.front..file.front + front.table.len()].copy_from_slice(&front.table);
    bytes[file.front + front.table.len()..file.sections[0].0].fill(0);
    let blocks: Vec<_> = file
        .blocks()
        .zip(front.table.chunks_exact(DIGEST))
        .collect();
    let kept = |&((id, index, offset, len), digest): &((_, u32, u64, u32), &[u8])| {
        held.get(&(id, index))
            .is_some_and(|held| (held.0, held.1, &held.2[..]) == (offset, len, digest))
    };
    let (mut read, mut reused) = (0, 0);
    let mut at = 0;
    while at < blocks.len() {
        if kept(&blocks[at]) {
            reused += 1;
            at += 1;
            continue;
        }
        // One read for each run of blocks the base does not hold.
        let run = blocks[at..].iter().take_while(|block| !kept(block)).count();
        let from = blocks[at].0.2 as usize;
        let last = blocks[at + run - 1].0;
        let to = last.2 as usize + last.3 as usize;
        source.read_at(&mut bytes[from..to], from as u64)?;
        for &((id, index, offset, len), digest) in &blocks[at..at + run] {
            let start = offset as usize;
            let block = &bytes[start..start + len as usize];
            if block_digest(id, index, offset, block).0 != digest {
                return Err(Refused::Digest);
            }
        }
        read += run;
        at += run;
    }
    Ok(Assembly {
        module: Verified {
            bytes,
            digest: expected,
        },
        read,
        reused,
    })
}
