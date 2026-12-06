//! The geometry of a module file: every section's capacity, its partitions, the
//! file offsets they give and the block table that binds their bytes.

use crate::{ENTRY, FIXUP, HEADER, IMPORT, MAGIC, Malformed, SECTIONS, SLOTS, SPAN};
use hirsel_core_ids::ContentHash;
use std::io::{self, Read};

/// The unit of the block table, and of the band blocks that partition fixups, spans
/// and names.
pub const BLOCK: usize = 1 << 16;
const DIGEST: usize = 32;

/// How a link sizes cell tables and section capacities. A development link leaves
/// half of every table and section free, so an edit moves little; a release link
/// packs them.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum Density {
    Edit = 0,
    Packed = 1,
}

impl Density {
    pub(crate) fn of(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Edit),
            1 => Some(Self::Packed),
            _ => None,
        }
    }

    /// The capacity a section or table of `count` records gets: exactly `count`
    /// packed, else the power of two at least twice `count` and at least `floor`.
    pub fn capacity(self, count: usize, floor: usize) -> usize {
        match self {
            Self::Packed => count,
            Self::Edit => (2 * count).next_power_of_two().max(floor),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u32)]
pub enum SectionId {
    Text = 0,
    Data = 1,
    Imports = 2,
    TextFixups = 3,
    DataFixups = 4,
    Entries = 5,
    Spans = 6,
    Names = 7,
    Cfi = 8,
    Sites = 9,
}

impl SectionId {
    pub const ALL: [Self; SECTIONS] = [
        Self::Text,
        Self::Data,
        Self::Imports,
        Self::TextFixups,
        Self::DataFixups,
        Self::Entries,
        Self::Spans,
        Self::Names,
        Self::Cfi,
        Self::Sites,
    ];

    /// Bytes per record.
    const fn record(self) -> usize {
        match self {
            Self::Imports => IMPORT,
            Self::TextFixups | Self::DataFixups => FIXUP,
            Self::Entries => ENTRY,
            Self::Spans => SPAN,
            Self::Text | Self::Data | Self::Names | Self::Cfi | Self::Sites => 1,
        }
    }

    /// The least capacity of an edit-density section, in records.
    const fn floor(self) -> usize {
        match self {
            Self::Imports | Self::Entries | Self::Spans => 8,
            Self::TextFixups | Self::DataFixups => 16,
            Self::Names | Self::Cfi | Self::Sites => 256,
            Self::Text | Self::Data => 0,
        }
    }
}

/// A section or partition: its capacity and the records it holds.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Part {
    pub cap: u32,
    pub count: u32,
}

/// Every section's capacity. The text and data bands are their own length; each
/// other section holds records up to a capacity the density fixes. Text fixups,
/// spans and names have one partition per text block, data fixups one per data
/// block, and a record lives in the partition of the block its offset falls in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Geometry {
    pub density: Density,
    pub text: u32,
    pub data: u32,
    pub imports: Part,
    pub entries: Part,
    pub cfi: Part,
    pub sites: Part,
    pub text_fixups: Vec<Part>,
    pub spans: Vec<Part>,
    pub names: Vec<Part>,
    pub data_fixups: Vec<Part>,
}

/// One entry of a module's block table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    pub section: SectionId,
    pub index: u32,
    /// The block's offset in the file.
    pub offset: u64,
    pub len: u32,
    pub digest: ContentHash,
}

/// The digest of one block's bytes, bound to where it sits.
pub(crate) fn block_digest(
    section: SectionId,
    index: u32,
    offset: u64,
    bytes: &[u8],
) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.mod.v2.block",
        [
            &(section as u32).to_le_bytes()[..],
            &index.to_le_bytes(),
            &offset.to_le_bytes(),
            &(bytes.len() as u32).to_le_bytes(),
            bytes,
        ],
    )
}

/// The module digest from the head, the geometry and the block table.
pub(crate) fn composed(front: &[u8], table: &[u8]) -> ContentHash {
    ContentHash::of_parts("hirsel.mod.v2", [front, table])
}

fn malformed(bytes: &[u8]) -> ContentHash {
    ContentHash::of_parts("hirsel.mod.v2.malformed", [bytes])
}

fn words_of(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
}

pub(crate) fn blocks_of(len: usize) -> usize {
    len.div_ceil(BLOCK)
}

impl Geometry {
    /// Capacities for these counts.
    pub(crate) fn new(
        density: Density,
        text: usize,
        data: usize,
        counts: Counts,
    ) -> Result<Self, &'static str> {
        let part = |section: SectionId, count: usize| -> Result<Part, &'static str> {
            let cap = density.capacity(count, section.floor());
            Ok(Part {
                cap: u32::try_from(cap).map_err(|_| "a section exceeds 4 GiB")?,
                count: u32::try_from(count).map_err(|_| "a section exceeds 4 GiB")?,
            })
        };
        let parts = |section: SectionId, counts: &[usize]| {
            counts
                .iter()
                .map(|&count| part(section, count))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Self {
            density,
            text: u32::try_from(text).map_err(|_| "text exceeds 4 GiB")?,
            data: u32::try_from(data).map_err(|_| "data exceeds 4 GiB")?,
            imports: part(SectionId::Imports, counts.imports)?,
            entries: part(SectionId::Entries, counts.entries)?,
            cfi: part(SectionId::Cfi, counts.cfi)?,
            sites: part(SectionId::Sites, counts.sites)?,
            text_fixups: parts(SectionId::TextFixups, &counts.text_fixups)?,
            spans: parts(SectionId::Spans, &counts.spans)?,
            names: parts(SectionId::Names, &counts.names)?,
            data_fixups: parts(SectionId::DataFixups, &counts.data_fixups)?,
        })
    }

    fn words(&self) -> usize {
        10 + 6 * self.text_fixups.len() + 2 * self.data_fixups.len()
    }

    /// The geometry's bytes in the file, zero padded to eight.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity((4 * self.words()).next_multiple_of(8));
        let mut word = |w: u32| out.extend_from_slice(&w.to_le_bytes());
        word(self.text);
        word(self.data);
        for part in [self.imports, self.entries, self.cfi, self.sites] {
            word(part.cap);
            word(part.count);
        }
        for p in 0..self.text_fixups.len() {
            for part in [self.text_fixups[p], self.spans[p], self.names[p]] {
                word(part.cap);
                word(part.count);
            }
        }
        for part in &self.data_fixups {
            word(part.cap);
            word(part.count);
        }
        out.resize(out.len().next_multiple_of(8), 0);
        out
    }

    /// The geometry `bytes` encode. Every capacity must be the one its count and
    /// the density give, so a module has one encoding.
    pub(crate) fn decode(density: Density, bytes: &[u8]) -> Result<Self, Malformed> {
        let mut words = words_of(bytes);
        let mut next = || words.next().ok_or(Malformed::Geometry);
        let (text, data) = (next()?, next()?);
        if (data as usize) < SLOTS {
            return Err(Malformed::Geometry);
        }
        let mut part = |section: SectionId| -> Result<Part, Malformed> {
            let (cap, count) = (next()?, next()?);
            if density.capacity(count as usize, section.floor()) != cap as usize {
                return Err(Malformed::Geometry);
            }
            Ok(Part { cap, count })
        };
        let imports = part(SectionId::Imports)?;
        let entries = part(SectionId::Entries)?;
        let cfi = part(SectionId::Cfi)?;
        let sites = part(SectionId::Sites)?;
        let (pt, pd) = (blocks_of(text as usize), blocks_of(data as usize));
        let mut geometry = Self {
            density,
            text,
            data,
            imports,
            entries,
            cfi,
            sites,
            text_fixups: Vec::with_capacity(pt),
            spans: Vec::with_capacity(pt),
            names: Vec::with_capacity(pt),
            data_fixups: Vec::with_capacity(pd),
        };
        for _ in 0..pt {
            geometry.text_fixups.push(part(SectionId::TextFixups)?);
            geometry.spans.push(part(SectionId::Spans)?);
            geometry.names.push(part(SectionId::Names)?);
        }
        for _ in 0..pd {
            geometry.data_fixups.push(part(SectionId::DataFixups)?);
        }
        if bytes.len() != (4 * geometry.words()).next_multiple_of(8)
            || bytes[4 * geometry.words()..].iter().any(|b| *b != 0)
        {
            return Err(Malformed::Geometry);
        }
        Ok(geometry)
    }

    /// The bytes section `id` spans in the file, before its padding.
    pub fn section_len(&self, id: SectionId) -> usize {
        let sum = |parts: &[Part]| parts.iter().map(|p| p.cap as usize).sum::<usize>();
        id.record()
            * match id {
                SectionId::Text => self.text as usize,
                SectionId::Data => self.data as usize,
                SectionId::Imports => self.imports.cap as usize,
                SectionId::Entries => self.entries.cap as usize,
                SectionId::Cfi => self.cfi.cap as usize,
                SectionId::Sites => self.sites.cap as usize,
                SectionId::TextFixups => sum(&self.text_fixups),
                SectionId::DataFixups => sum(&self.data_fixups),
                SectionId::Spans => sum(&self.spans),
                SectionId::Names => sum(&self.names),
            }
    }

    /// The file's layout: where the table and each section start, and its length.
    pub fn file(&self) -> File {
        let front = HEADER + (4 * self.words()).next_multiple_of(8);
        let blocks: usize = SectionId::ALL
            .iter()
            .map(|&id| blocks_of(self.section_len(id).next_multiple_of(8)))
            .sum();
        let mut sections = [(0, 0); SECTIONS];
        let mut at = front + DIGEST * blocks;
        for id in SectionId::ALL {
            let len = self.section_len(id);
            sections[id as usize] = (at, len);
            at += len.next_multiple_of(8);
        }
        File {
            front,
            blocks,
            sections,
            len: at,
        }
    }
}

/// Where the parts of a module file lie.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct File {
    /// The head and geometry's length; the block table follows them.
    pub front: usize,
    pub blocks: usize,
    /// Each section's file offset and unpadded length.
    pub sections: [(usize, usize); SECTIONS],
    pub len: usize,
}

impl File {
    /// Each block's section, index, offset and length, in table order. A block
    /// covers a section's padding too.
    pub fn blocks(&self) -> impl Iterator<Item = (SectionId, u32, u64, u32)> + '_ {
        SectionId::ALL.into_iter().flat_map(move |id| {
            let (offset, len) = self.sections[id as usize];
            let len = len.next_multiple_of(8);
            (0..blocks_of(len)).map(move |i| {
                let start = i * BLOCK;
                (
                    id,
                    i as u32,
                    (offset + start) as u64,
                    (len - start).min(BLOCK) as u32,
                )
            })
        })
    }
}

/// The record counts the writer fixes capacities for.
pub(crate) struct Counts {
    pub imports: usize,
    pub entries: usize,
    pub cfi: usize,
    pub sites: usize,
    pub text_fixups: Vec<usize>,
    pub spans: Vec<usize>,
    pub names: Vec<usize>,
    pub data_fixups: Vec<usize>,
}

/// The head's geometry length and block count.
pub(crate) fn front_lengths(head: &[u8]) -> (usize, usize) {
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
    (word(128), word(132))
}

/// The geometry and file layout the front of a module gives, checked against its
/// head.
pub(crate) fn read_front(front: &[u8]) -> Result<(Geometry, File), Malformed> {
    let header = crate::Header::read(front)?;
    let (geometry_len, blocks) = front_lengths(front);
    let end = HEADER
        .checked_add(geometry_len)
        .filter(|&end| end <= front.len())
        .ok_or(Malformed::Geometry)?;
    let geometry = Geometry::decode(header.density, &front[HEADER..end])?;
    let file = geometry.file();
    if file.front != end || file.blocks != blocks {
        return Err(Malformed::Geometry);
    }
    Ok((geometry, file))
}

/// The module digest of a file's bytes: every block is hashed again and checked
/// against the table, which the digest composes with the head and geometry. Bytes
/// that are no module, or whose blocks disagree with their table, have a digest of
/// another domain, which no module has.
pub fn digest(bytes: &[u8]) -> ContentHash {
    let checked = || -> Result<ContentHash, Malformed> {
        if bytes.len() < HEADER || bytes[..8] != MAGIC {
            return Err(Malformed::Magic);
        }
        let (geometry_len, _) = front_lengths(bytes);
        let front = bytes
            .get(..HEADER.saturating_add(geometry_len))
            .ok_or(Malformed::Geometry)?;
        let (_, file) = read_front(front)?;
        if bytes.len() != file.len {
            return Err(Malformed::Sections);
        }
        let table = &bytes[file.front..file.front + DIGEST * file.blocks];
        for ((id, index, offset, len), expected) in file.blocks().zip(table.chunks_exact(DIGEST)) {
            let at = offset as usize;
            if block_digest(id, index, offset, &bytes[at..at + len as usize]).0 != expected {
                return Err(Malformed::Blocks);
            }
        }
        Ok(composed(&bytes[..file.front], table))
    };
    checked().unwrap_or_else(|_| malformed(bytes))
}

/// [`digest`] of the `length` bytes `reader` yields, holding one block at a time.
pub fn digest_reader(reader: impl Read, length: u64) -> io::Result<ContentHash> {
    let mut reader = io::BufReader::with_capacity(1 << 20, reader.take(length));
    let invalid = |e: Malformed| io::Error::new(io::ErrorKind::InvalidData, format!("{e:?}"));
    let mut front = vec![0; HEADER];
    reader.read_exact(&mut front)?;
    crate::Header::read(&front).map_err(invalid)?;
    let (geometry_len, _) = front_lengths(&front);
    if geometry_len as u64 > length {
        return Err(invalid(Malformed::Geometry));
    }
    front.resize(HEADER + geometry_len, 0);
    reader.read_exact(&mut front[HEADER..])?;
    let (_, file) = read_front(&front).map_err(invalid)?;
    if length != file.len as u64 {
        return Err(invalid(Malformed::Sections));
    }
    let mut table = vec![0; DIGEST * file.blocks];
    reader.read_exact(&mut table)?;
    let mut block = vec![0; BLOCK];
    for ((id, index, offset, len), expected) in file.blocks().zip(table.chunks_exact(DIGEST)) {
        let bytes = &mut block[..len as usize];
        reader.read_exact(bytes)?;
        if block_digest(id, index, offset, bytes).0 != expected {
            return Err(invalid(Malformed::Blocks));
        }
    }
    Ok(composed(&front, &table))
}
