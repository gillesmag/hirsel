use crate::geometry::{
    DIGEST, File, SectionId, block_digest, composed, front_lengths, read_front_with_mode,
};
use crate::{AdmissionMode, DEFAULT_ADMISSION_MODE, HEADER, Header, Malformed};
use hirsel_core_ids::ContentHash;
use std::collections::HashMap;
use std::io;
use std::os::unix::fs::FileExt;

pub trait Source {
    fn len(&self) -> io::Result<u64>;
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refused {
    Read(io::ErrorKind),
    Malformed(Malformed),
    Digest,
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        Self::Read(error.kind())
    }
}

struct Front {
    header: Header,
    bytes: Vec<u8>,
    table: Vec<u8>,
    file: File,
}

impl Front {
    fn read(source: &(impl Source + ?Sized)) -> Result<Self, Refused> {
        Self::read_with_mode(source, DEFAULT_ADMISSION_MODE)
    }

    fn read_with_mode(
        source: &(impl Source + ?Sized),
        mode: AdmissionMode,
    ) -> Result<Self, Refused> {
        let length = source.len()?;
        let mut bytes = vec![0; HEADER];
        source.read_at(&mut bytes, 0)?;
        let header = Header::read_with_mode(&bytes, mode).map_err(Refused::Malformed)?;
        let (geometry_len, _) = front_lengths(&bytes);
        if geometry_len as u64 > length {
            return Err(Refused::Malformed(Malformed::Geometry));
        }
        bytes.resize(HEADER + geometry_len, 0);
        source.read_at(&mut bytes[HEADER..], HEADER as u64)?;
        let (_, file) = read_front_with_mode(&bytes, mode).map_err(Refused::Malformed)?;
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

/// Like [`named`], for independent historical receipt / recorded-generation decoding.
pub fn named_historical(source: &(impl Source + ?Sized)) -> Result<(Header, ContentHash), Refused> {
    let front = Front::read_with_mode(source, AdmissionMode::Historical)?;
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

#[derive(Debug)]
pub struct Assembly {
    pub module: Verified,
    pub read: usize,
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
    assemble_with_mode(source, expected, base, DEFAULT_ADMISSION_MODE)
}

pub fn assemble_with_mode(
    source: &(impl Source + ?Sized),
    expected: ContentHash,
    base: Option<Verified>,
    mode: AdmissionMode,
) -> Result<Assembly, Refused> {
    let front = Front::read_with_mode(source, mode)?;
    if composed(&front.bytes, &front.table) != expected {
        return Err(Refused::Digest);
    }
    let file = front.file;
    let held: HashMap<_, _> = match &base {
        Some(base) => {
            let bytes = &base.bytes;
            let (_, held) = read_front_with_mode(
                &bytes[..HEADER + front_lengths(bytes).0],
                AdmissionMode::Historical,
            )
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

#[derive(Debug)]
pub struct VerifiedDelta {
    pub(crate) changed_blocks: Vec<(SectionId, u32)>,
}

/// A module's verified file bytes held in a private backing file rather than in
/// anonymous heap memory. Only [`assemble_file`] makes one, so a `VerifiedFile`
/// is the proof that a later [`assemble_file`] may keep its unchanged blocks
/// without reading them from the caller's source again.
pub struct VerifiedFile {
    file: std::fs::File,
    len: usize,
    digest: ContentHash,
    validated: bool,
    layout: File,
    geometry: Vec<u8>,
}

impl VerifiedFile {
    pub fn file(&self) -> &std::fs::File {
        &self.file
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn digest(&self) -> ContentHash {
        self.digest
    }
    pub fn mark_validated(&mut self) {
        self.validated = true;
    }
}

impl std::fmt::Debug for VerifiedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VerifiedFile")
            .field("digest", &self.digest)
            .field("len", &self.len)
            .finish()
    }
}

#[derive(Debug)]
pub struct FileAssembly {
    pub module: VerifiedFile,
    pub read: usize,
    pub reused: usize,
    pub delta: Option<VerifiedDelta>,
}

const STREAM_CHUNK_BYTES: usize = 4 << 20;
const SPARSE_PAGE_BYTES: usize = 4096;

fn read_held_blocks(
    file: &std::fs::File,
) -> io::Result<HashMap<(SectionId, u32), (u64, u32, [u8; DIGEST])>> {
    let mut head = vec![0u8; HEADER];
    file.read_exact_at(&mut head, 0)?;
    let (geometry_len, _) = front_lengths(&head);
    head.resize(HEADER + geometry_len, 0);
    file.read_exact_at(&mut head[HEADER..], HEADER as u64)?;
    let (_, held) = read_front_with_mode(&head, AdmissionMode::Historical)
        .expect("a verified module has a well-formed front");
    let mut table = vec![0u8; DIGEST * held.blocks];
    file.read_exact_at(&mut table, held.front as u64)?;
    Ok(held
        .blocks()
        .zip(table.chunks_exact(DIGEST))
        .map(|((id, index, offset, len), digest)| {
            let digest: [u8; DIGEST] = digest.try_into().unwrap();
            ((id, index), (offset, len, digest))
        })
        .collect())
}

fn zero_range_at(file: &std::fs::File, start: usize, end: usize) -> io::Result<()> {
    if start >= end {
        return Ok(());
    }
    let zeros = [0u8; SPARSE_PAGE_BYTES];
    let mut at = start;
    while at < end {
        let step = (end - at).min(zeros.len());
        file.write_all_at(&zeros[..step], at as u64)?;
        at += step;
    }
    Ok(())
}

/// Write `buf` at `offset` into a freshly created sparse file, skipping all-zero
/// 4 KiB pages so edit-density slack consumes neither disk blocks nor page cache.
fn write_sparse_at(file: &std::fs::File, buf: &[u8], offset: u64) -> io::Result<()> {
    let mut at = 0usize;
    while at < buf.len() {
        let page_end = (at + SPARSE_PAGE_BYTES).min(buf.len());
        if buf[at..page_end].iter().all(|&b| b == 0) {
            at = page_end;
            continue;
        }
        let run_start = at;
        at = page_end;
        while at < buf.len() {
            let next_end = (at + SPARSE_PAGE_BYTES).min(buf.len());
            if buf[at..next_end].iter().all(|&b| b == 0) {
                break;
            }
            at = next_end;
        }
        file.write_all_at(&buf[run_start..at], offset + run_start as u64)?;
    }
    Ok(())
}

/// Stream the module `expected` names from `source` into `base` (when given) or
/// a fresh backing file created by `create`.
///
/// The head and block table must compose to `expected` before any block is read
/// or any file is created. Unchanged blocks whose `(section, index, offset, len,
/// digest)` match `base` remain untouched in `base`'s file; every other block is
/// read in bounded chunks, verified against its table entry, and written to the
/// backing file. A refusal consumes `base`.
pub fn assemble_file(
    source: &(impl Source + ?Sized),
    expected: ContentHash,
    base: Option<VerifiedFile>,
    create: impl FnOnce() -> io::Result<std::fs::File>,
) -> Result<FileAssembly, Refused> {
    let front = Front::read(source)?;
    if composed(&front.bytes, &front.table) != expected {
        return Err(Refused::Digest);
    }
    let file = front.file;
    let (held, target, fresh, can_delta) = match base {
        Some(base) if base.digest == expected && base.len == file.len => {
            let delta = base.validated.then(|| VerifiedDelta {
                changed_blocks: Vec::new(),
            });
            return Ok(FileAssembly {
                module: base,
                read: 0,
                reused: file.blocks,
                delta,
            });
        }
        Some(base) => {
            let can_delta =
                base.validated && base.layout == file && base.geometry == front.bytes[HEADER..];
            (read_held_blocks(&base.file)?, base.file, false, can_delta)
        }
        None => (HashMap::new(), create()?, true, false),
    };
    target.set_len(file.len as u64)?;
    target.write_all_at(&front.bytes, 0)?;
    target.write_all_at(&front.table, file.front as u64)?;
    let table_end = file.front + front.table.len();
    if !fresh {
        zero_range_at(&target, table_end, file.sections[0].0)?;
    }
    let blocks: Vec<_> = file
        .blocks()
        .zip(front.table.chunks_exact(DIGEST))
        .collect();
    let kept = |&((id, index, offset, len), digest): &((_, u32, u64, u32), &[u8])| {
        held.get(&(id, index))
            .is_some_and(|held| (held.0, held.1, &held.2[..]) == (offset, len, digest))
    };
    let (mut read, mut reused) = (0, 0);
    let mut changed_blocks = Vec::new();
    let mut buf = Vec::new();
    let mut at = 0;
    while at < blocks.len() {
        if kept(&blocks[at]) {
            reused += 1;
            at += 1;
            continue;
        }
        let run = blocks[at..].iter().take_while(|block| !kept(block)).count();
        let mut cursor = at;
        let run_end = at + run;
        while cursor < run_end {
            let from = blocks[cursor].0.2 as usize;
            let mut step = 1usize;
            while cursor + step < run_end {
                let next = blocks[cursor + step].0;
                let end = next.2 as usize + next.3 as usize;
                if end - from > STREAM_CHUNK_BYTES {
                    break;
                }
                step += 1;
            }
            let last = blocks[cursor + step - 1].0;
            let to = last.2 as usize + last.3 as usize;
            buf.resize(to - from, 0);
            source.read_at(&mut buf, from as u64)?;
            for &((id, index, offset, len), digest) in &blocks[cursor..cursor + step] {
                let rel = offset as usize - from;
                let block = &buf[rel..rel + len as usize];
                if block_digest(id, index, offset, block).0 != digest {
                    return Err(Refused::Digest);
                }
                if can_delta {
                    changed_blocks.push((id, index));
                }
            }
            if fresh {
                write_sparse_at(&target, &buf, from as u64)?;
            } else {
                target.write_all_at(&buf, from as u64)?;
            }
            read += step;
            cursor += step;
        }
        at = run_end;
    }
    Ok(FileAssembly {
        module: VerifiedFile {
            file: target,
            len: file.len,
            digest: expected,
            validated: false,
            layout: file,
            geometry: front.bytes[HEADER..].to_vec(),
        },
        read,
        reused,
        delta: can_delta.then_some(VerifiedDelta { changed_blocks }),
    })
}
