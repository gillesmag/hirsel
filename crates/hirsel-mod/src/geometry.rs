use crate::{ENTRY, FIXUP, HEADER, IMPORT, MAGIC, Malformed, SECTIONS, SLOTS, SPAN};
use hirsel_core_ids::ContentHash;

#[inline]
pub(crate) fn is_all_zero(bytes: &[u8]) -> bool {
    // SAFETY: aligning byte slices to u128 for read-only zero checks is sound.
    let (prefix, middle, suffix) = unsafe { bytes.align_to::<u128>() };
    prefix.iter().all(|&b| b == 0)
        && middle.iter().all(|&w| w == 0)
        && suffix.iter().all(|&b| b == 0)
}

pub(crate) fn fixup_bytes(fixup: &crate::Fixup) -> [u8; FIXUP] {
    let mut buf = [0u8; FIXUP];
    buf[0..4].copy_from_slice(&fixup.site.to_le_bytes());
    buf[4] = fixup.kind as u8;
    buf[5] = fixup.bias;
    buf[8..16].copy_from_slice(&fixup.addend.to_le_bytes());
    buf
}

pub(crate) fn entry_bytes(entry: &crate::Entry) -> [u8; ENTRY] {
    let mut buf = [0u8; ENTRY];
    buf[0..32].copy_from_slice(&entry.identity.0);
    buf[32..64].copy_from_slice(&entry.signature.0);
    buf[64..68].copy_from_slice(&entry.text.to_le_bytes());
    buf[68..72].copy_from_slice(&entry.descriptor.to_le_bytes());
    buf[72..76].copy_from_slice(&u32::from(entry.waits).to_le_bytes());
    buf[76..80].copy_from_slice(&(entry.role as u32).to_le_bytes());
    buf
}

pub(crate) fn copy_overlap(
    dst: &mut [u8],
    b_start: usize,
    b_end: usize,
    rec_start: usize,
    rec: &[u8],
) {
    let rec_end = rec_start + rec.len();
    if rec_end <= b_start || rec_start >= b_end {
        return;
    }
    let lo = rec_start.max(b_start);
    let hi = rec_end.min(b_end);
    dst[lo - b_start..hi - b_start].copy_from_slice(&rec[lo - rec_start..hi - rec_start]);
}

pub(crate) fn partition_ranges(
    len: usize,
    parts: usize,
    at: impl Fn(usize) -> usize,
) -> Result<Vec<std::ops::Range<usize>>, &'static str> {
    let mut out = Vec::with_capacity(parts);
    let mut cur = 0usize;
    for p in 0..parts {
        let start = cur;
        let limit = (p + 1) * BLOCK;
        while cur < len && at(cur) < limit {
            cur += 1;
        }
        out.push(start..cur);
    }
    if cur != len {
        return Err("a record lies outside its band");
    }
    Ok(out)
}

/// The unit of the block table, and of the band blocks that partition fixups, spans
/// and names.
pub const BLOCK: usize = 1 << 16;
pub(crate) const DIGEST: usize = 32;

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

    pub(crate) const fn record(self) -> usize {
        match self {
            Self::Imports => IMPORT,
            Self::TextFixups | Self::DataFixups => FIXUP,
            Self::Entries => ENTRY,
            Self::Spans => SPAN,
            Self::Text | Self::Data | Self::Names | Self::Cfi | Self::Sites => 1,
        }
    }

    pub(crate) const fn floor(self) -> usize {
        match self {
            Self::Imports | Self::Entries | Self::Spans => 8,
            Self::TextFixups | Self::DataFixups => 16,
            Self::Names | Self::Cfi | Self::Sites => 256,
            Self::Text | Self::Data => 0,
        }
    }

    /// The primary fixed-slot capacity of a partitioned edit-density section, in
    /// records. Partitions up to this capacity stay at their fixed primary slot
    /// `p * slot_bytes`; only larger partitions move into overflow Robin Hood tables.
    pub(crate) const fn primary_cap(self) -> usize {
        match self {
            Self::TextFixups => 128,
            Self::DataFixups => 64,
            Self::Spans => 256,
            Self::Names => 4096,
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PartLayout {
    pub(crate) parts: Vec<(usize, usize)>,
    pub(crate) used: usize,
}

fn part_home(section: SectionId, part: usize, cap: usize) -> usize {
    let mut x = ((section as u64) << 32) | (part as u64);
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    ((u128::from(x) * cap as u128) >> 64) as usize
}

/// Robin Hood linear probing from `homes` (given in `(home, part)` order) in a
/// table of `cap` slots, wrapping past the end ahead of entries homed at 0.
fn robin_hood_slots(homes: &[usize], cap: usize) -> Vec<usize> {
    let n = homes.len();
    debug_assert!(n <= cap && homes.windows(2).all(|pair| pair[0] <= pair[1]));
    let carry = homes
        .iter()
        .enumerate()
        .map(|(i, &home)| (home + n - i).saturating_sub(cap))
        .max()
        .unwrap_or(0);
    let mut next = carry;
    homes
        .iter()
        .map(|&home| {
            let at = home.max(next);
            next = at + 1;
            at % cap
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Part {
    pub cap: u32,
    pub count: u32,
}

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    pub section: SectionId,
    pub index: u32,
    pub offset: u64,
    pub len: u32,
    pub digest: ContentHash,
}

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

pub(crate) fn composed(front: &[u8], table: &[u8]) -> ContentHash {
    composed_root(front, crate::merkle::merkle_root(table))
}

pub(crate) fn composed_root(front: &[u8], root: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.mod.v2", [front, &root.0])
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

    pub(crate) fn parts(&self, id: SectionId) -> &[Part] {
        match id {
            SectionId::TextFixups => &self.text_fixups,
            SectionId::DataFixups => &self.data_fixups,
            SectionId::Spans => &self.spans,
            SectionId::Names => &self.names,
            _ => unreachable!("an unpartitioned section"),
        }
    }

    /// Where every partition of partitioned section `id` lies inside the section.
    /// Packed, partitions follow one another tightly. At edit density, each partition
    /// whose capacity is at most `id.primary_cap()` keeps a fixed power-of-two slot
    /// at `p * primary_slot`; larger partitions leave their primary slot zeroed and
    /// enter per-capacity overflow Robin Hood tables (load <= 0.5, power-of-two slot
    /// aligned to `slot.min(BLOCK)`), so crossing a power of two never shifts later
    /// partitions or later sections.
    pub(crate) fn part_layout(&self, id: SectionId) -> PartLayout {
        let parts = self.parts(id);
        let record = id.record();
        if self.density == Density::Packed {
            let mut out = Vec::with_capacity(parts.len());
            let mut at = 0usize;
            for part in parts {
                let bytes = (part.cap as usize).saturating_mul(record);
                out.push((at, bytes));
                at = at.saturating_add(bytes);
            }
            return PartLayout {
                parts: out,
                used: at,
            };
        }
        if parts.is_empty() {
            return PartLayout {
                parts: Vec::new(),
                used: 0,
            };
        }
        let primary_cap = id.primary_cap();
        let primary_slot = primary_cap
            .saturating_mul(record)
            .checked_next_power_of_two()
            .unwrap_or(usize::MAX);
        let mut out = vec![(0usize, 0usize); parts.len()];
        for (p, part) in parts.iter().enumerate() {
            if part.cap as usize <= primary_cap {
                out[p] = (p.saturating_mul(primary_slot), primary_slot);
            }
        }
        let mut at = parts.len().saturating_mul(primary_slot);
        let max_cap = parts.iter().map(|p| p.cap as usize).max().unwrap_or(0);
        if max_cap > primary_cap {
            let mut cap = primary_cap.saturating_mul(2);
            while cap <= max_cap {
                let slot_bytes = cap
                    .saturating_mul(record)
                    .checked_next_power_of_two()
                    .unwrap_or(usize::MAX);
                let mut members: Vec<usize> = parts
                    .iter()
                    .enumerate()
                    .filter_map(|(p, part)| (part.cap as usize == cap).then_some(p))
                    .collect();
                let table_slots = (2usize.saturating_mul(members.len()))
                    .max(2)
                    .checked_next_power_of_two()
                    .unwrap_or(usize::MAX);
                let align = slot_bytes.min(BLOCK).max(1);
                let class_start = at.checked_next_multiple_of(align).unwrap_or(usize::MAX);
                if !members.is_empty() {
                    let mut order: Vec<(usize, usize)> = members
                        .drain(..)
                        .map(|p| (part_home(id, p, table_slots), p))
                        .collect();
                    order.sort_unstable();
                    let homes: Vec<usize> = order.iter().map(|&(home, _)| home).collect();
                    for (&(_, p), slot) in order.iter().zip(robin_hood_slots(&homes, table_slots)) {
                        let off = class_start.saturating_add(slot.saturating_mul(slot_bytes));
                        out[p] = (off, slot_bytes);
                    }
                }
                at = class_start.saturating_add(table_slots.saturating_mul(slot_bytes));
                let Some(next) = cap.checked_mul(2) else {
                    break;
                };
                cap = next;
            }
        }
        PartLayout {
            parts: out,
            used: at,
        }
    }

    /// The bytes section `id` spans in the file, before its padding. At edit density
    /// every side-table section is quantized (power of two up to 2 MiB, then 2 MiB
    /// steps) so growing a section within its quantum moves no later section.
    pub fn section_len(&self, id: SectionId) -> usize {
        const BIG_STEP: usize = 2 << 20;
        let used = match id {
            SectionId::Text => return self.text as usize,
            SectionId::Data => return self.data as usize,
            SectionId::Imports => (self.imports.cap as usize).saturating_mul(id.record()),
            SectionId::Entries => (self.entries.cap as usize).saturating_mul(id.record()),
            SectionId::Cfi => (self.cfi.cap as usize).saturating_mul(id.record()),
            SectionId::Sites => (self.sites.cap as usize).saturating_mul(id.record()),
            SectionId::TextFixups | SectionId::DataFixups | SectionId::Spans | SectionId::Names => {
                self.part_layout(id).used
            }
        };
        match self.density {
            Density::Packed => used,
            Density::Edit if used == 0 => 0,
            Density::Edit if used > BIG_STEP => used
                .checked_next_multiple_of(BIG_STEP)
                .unwrap_or(usize::MAX),
            Density::Edit => used
                .max(8)
                .checked_next_power_of_two()
                .unwrap_or(usize::MAX),
        }
    }

    pub fn file(&self) -> File {
        let front = HEADER + (4 * self.words()).next_multiple_of(8);
        let blocks: usize = SectionId::ALL
            .iter()
            .map(|&id| blocks_of(self.section_len(id).saturating_add(7) & !7))
            .sum();
        let mut sections = [(0, 0); SECTIONS];
        let table_end = front.saturating_add(DIGEST.saturating_mul(blocks));
        let mut at = match self.density {
            Density::Packed => table_end,
            Density::Edit => (2usize.saturating_mul(table_end))
                .max(8)
                .checked_next_power_of_two()
                .unwrap_or(usize::MAX),
        };
        for id in SectionId::ALL {
            let len = self.section_len(id);
            sections[id as usize] = (at, len);
            let padded = len.checked_next_multiple_of(8).unwrap_or(usize::MAX);
            at = at.saturating_add(padded);
        }
        File {
            front,
            blocks,
            sections,
            len: at,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct File {
    pub front: usize,
    pub blocks: usize,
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

pub(crate) fn front_lengths(head: &[u8]) -> (usize, usize) {
    let word = |at: usize| u32::from_le_bytes(head[at..at + 4].try_into().unwrap()) as usize;
    (word(128), word(132))
}

pub(crate) fn read_front(front: &[u8]) -> Result<(Geometry, File), Malformed> {
    read_front_with_mode(front, crate::DEFAULT_ADMISSION_MODE)
}

pub(crate) fn read_front_with_mode(
    front: &[u8],
    mode: crate::AdmissionMode,
) -> Result<(Geometry, File), Malformed> {
    let header = crate::Header::read_with_mode(front, mode)?;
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
        let (_, file) = read_front_with_mode(front, crate::AdmissionMode::Historical)?;
        if bytes.len() != file.len {
            return Err(Malformed::Sections);
        }
        let table_end = file.front + DIGEST * file.blocks;
        if bytes[table_end..file.sections[0].0].iter().any(|b| *b != 0) {
            return Err(Malformed::Sections);
        }
        let table = &bytes[file.front..table_end];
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
