//! The writer: [`Image::encode`], [`Image::write_and_digest`], and
//! [`Image::write_and_digest_over`].

use crate::geometry::{
    BLOCK, Counts, DIGEST, File, Geometry, PartLayout, SectionId, block_digest, blocks_of,
    composed_root, front_lengths, read_front,
};
use crate::merkle::MerkleTree;
use crate::{FIXUP, Fixup, HEADER, Image, MAGIC, SECTIONS, SLOTS};
use hirsel_core_ids::ContentHash;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_WRITE_ID: AtomicU64 = AtomicU64::new(1);

fn next_write_id() -> u64 {
    NEXT_WRITE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Text bytes supplied to the canonical module writer. The writer emits exactly
/// `byte_len` bytes of text before the other sections.
pub trait TextBand {
    fn byte_len(&self) -> usize;
    fn write_to(self, out: &mut impl Write) -> io::Result<()>;
    /// Copy `dst.len()` bytes starting at `start` into `dst`.
    fn copy_range(&self, start: usize, dst: &mut [u8]);
}

impl TextBand for Vec<u8> {
    fn byte_len(&self) -> usize {
        self.len()
    }

    fn write_to(self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&self)
    }

    fn copy_range(&self, start: usize, dst: &mut [u8]) {
        dst.copy_from_slice(&self[start..start + dst.len()]);
    }
}

/// A file a module is written over in place.
pub trait ModuleFile: Read + Write + Seek {
    fn set_len(&mut self, len: u64) -> io::Result<()>;
}

impl ModuleFile for std::fs::File {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        std::fs::File::set_len(self, len)
    }
}

impl ModuleFile for Cursor<Vec<u8>> {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        self.get_mut().resize(len as usize, 0);
        Ok(())
    }
}

/// What sections or byte ranges an edit may have changed relative to a prior
/// [`WriteState`] identified by `base_id`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Dirty {
    /// The [`WriteState::id`] these dirty ranges are measured against.
    pub base_id: u64,
    /// Byte ranges in the text band that may differ from `base_id`.
    pub text: Vec<Range<usize>>,
    /// Byte ranges in [`Image::data`] (excluding [`SLOTS`]) that may differ.
    pub data: Vec<Range<usize>>,
    /// Text block indices whose `text_fixups` partition may differ.
    pub text_fixups_parts: Vec<usize>,
    /// Data block indices whose `data_fixups` partition may differ.
    pub data_fixups_parts: Vec<usize>,
    /// Text block indices whose `spans` or `names` partition may differ.
    pub spans_parts: Vec<usize>,
    pub imports: bool,
    pub entries: bool,
    pub cfi: bool,
    pub sites: bool,
}

/// Retained block table and Merkle tree from the last written module, allowing
/// subsequent edits with the same file layout to hash and update only dirty blocks.
#[derive(Clone, Debug)]
pub struct WriteState {
    id: u64,
    file: File,
    geometry: Geometry,
    table: Vec<u8>,
    merkle: MerkleTree,
    digest: ContentHash,
}

impl WriteState {
    /// Monotonic identifier of this written generation.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Module digest of this written generation.
    pub fn digest(&self) -> ContentHash {
        self.digest
    }
}

/// What a write did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Written {
    pub digest: ContentHash,
    /// The file's block count.
    pub blocks: usize,
    /// The blocks the write stored: those whose bytes the file did not hold.
    pub stored: usize,
    /// The blocks whose bytes the write hashed.
    pub hashed: usize,
    /// Internal Merkle node hashes computed for the module digest.
    pub merkle_ops: usize,
}

/// Records of one partitioned section, by partition.
struct Partitioned<T> {
    parts: Vec<Vec<T>>,
}

impl<T> Partitioned<T> {
    fn new(count: usize) -> Self {
        Self {
            parts: (0..count).map(|_| Vec::new()).collect(),
        }
    }
}

struct Plan {
    geometry: Geometry,
    file: File,
    text_fixups: Partitioned<Fixup>,
    data_fixups: Partitioned<Fixup>,
    spans: Partitioned<(crate::Span, String)>,
}

struct PartLayouts {
    text_fixups: PartLayout,
    data_fixups: PartLayout,
    spans: PartLayout,
    names: PartLayout,
}

impl PartLayouts {
    fn of(geometry: &Geometry) -> Self {
        Self {
            text_fixups: geometry.part_layout(SectionId::TextFixups),
            data_fixups: geometry.part_layout(SectionId::DataFixups),
            spans: geometry.part_layout(SectionId::Spans),
            names: geometry.part_layout(SectionId::Names),
        }
    }

    fn get(&self, id: SectionId) -> &PartLayout {
        match id {
            SectionId::TextFixups => &self.text_fixups,
            SectionId::DataFixups => &self.data_fixups,
            SectionId::Spans => &self.spans,
            SectionId::Names => &self.names,
            _ => unreachable!("an unpartitioned section"),
        }
    }
}

/// Writes the sections block by block, storing a block only where the prior table
/// differs, and reusing cached block digests for clean blocks when available.
struct Sink<'a, F: ModuleFile> {
    out: &'a mut F,
    prior: Option<Vec<u8>>,
    reuse: Option<(&'a [u8], &'a [bool])>,
    blocks: Vec<(SectionId, u32, u64, u32)>,
    next: usize,
    buf: Vec<u8>,
    table: Vec<u8>,
    changed_leaves: Vec<usize>,
    stored: usize,
    hashed: usize,
}

impl<F: ModuleFile> Sink<'_, F> {
    fn flush_block(&mut self) -> io::Result<()> {
        let idx = self.next;
        let (id, index, offset, _) = self.blocks[idx];
        let at = DIGEST * idx;
        let digest = match self.reuse {
            Some((cached, mask)) if !mask[idx] => {
                ContentHash(cached[at..at + DIGEST].try_into().unwrap())
            }
            reuse => {
                let d = block_digest(id, index, offset, &self.buf);
                self.hashed += 1;
                if let Some((cached, _)) = reuse
                    && cached[at..at + DIGEST] != d.0
                {
                    self.changed_leaves.push(idx);
                }
                d
            }
        };
        if self
            .prior
            .as_ref()
            .is_none_or(|prior| prior[at..at + DIGEST] != digest.0)
        {
            self.out.seek(SeekFrom::Start(offset))?;
            self.out.write_all(&self.buf)?;
            self.stored += 1;
        }
        self.table.extend_from_slice(&digest.0);
        self.buf.clear();
        self.next += 1;
        Ok(())
    }

    fn zeros(&mut self, mut len: usize) -> io::Result<()> {
        const ZERO: [u8; 4096] = [0; 4096];
        while len > 0 {
            let chunk = len.min(ZERO.len());
            self.write_all(&ZERO[..chunk])?;
            len -= chunk;
        }
        Ok(())
    }
}

impl<F: ModuleFile> Write for Sink<'_, F> {
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<usize> {
        let total = bytes.len();
        while !bytes.is_empty() {
            let Some(&(_, _, _, len)) = self.blocks.get(self.next) else {
                return Err(io::Error::other("a section overran the module geometry"));
            };
            let take = (len as usize - self.buf.len()).min(bytes.len());
            self.buf.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if self.buf.len() == len as usize {
                self.flush_block()?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn partition<T>(
    records: impl IntoIterator<Item = T>,
    parts: usize,
    at: impl Fn(&T) -> usize,
) -> Result<Partitioned<T>, &'static str> {
    let mut out = Partitioned::new(parts);
    for record in records {
        let p = at(&record) / BLOCK;
        out.parts
            .get_mut(p)
            .ok_or("a record lies outside its band")?
            .push(record);
    }
    Ok(out)
}

fn fixup_bytes(fixup: &Fixup) -> [u8; FIXUP] {
    let mut buf = [0u8; FIXUP];
    buf[0..4].copy_from_slice(&fixup.site.to_le_bytes());
    buf[4] = fixup.kind as u8;
    buf[5] = fixup.bias;
    buf[8..16].copy_from_slice(&fixup.addend.to_le_bytes());
    buf
}

fn entry_bytes(entry: &crate::Entry) -> [u8; crate::ENTRY] {
    let mut buf = [0u8; crate::ENTRY];
    buf[0..32].copy_from_slice(&entry.identity.0);
    buf[32..64].copy_from_slice(&entry.signature.0);
    buf[64..68].copy_from_slice(&entry.text.to_le_bytes());
    buf[68..72].copy_from_slice(&entry.descriptor.to_le_bytes());
    buf[72..76].copy_from_slice(&u32::from(entry.waits).to_le_bytes());
    buf[76..80].copy_from_slice(&(entry.role as u32).to_le_bytes());
    buf
}

fn copy_overlap(dst: &mut [u8], b_start: usize, b_end: usize, rec_start: usize, rec: &[u8]) {
    let rec_end = rec_start + rec.len();
    if rec_end <= b_start || rec_start >= b_end {
        return;
    }
    let lo = rec_start.max(b_start);
    let hi = rec_end.min(b_end);
    dst[lo - b_start..hi - b_start].copy_from_slice(&rec[lo - rec_start..hi - rec_start]);
}

fn dirty_block_mask(
    file: &File,
    plan: &Plan,
    layouts: &PartLayouts,
    prev: &WriteState,
    dirty: &Dirty,
) -> Vec<bool> {
    let mut mask = vec![false; file.blocks];
    let mut sec_base = [0usize; SECTIONS];
    let mut sec_blocks = [0usize; SECTIONS];
    let mut cursor = 0usize;
    for id in SectionId::ALL {
        let n = blocks_of(file.sections[id as usize].1.next_multiple_of(8));
        sec_base[id as usize] = cursor;
        sec_blocks[id as usize] = n;
        cursor += n;
    }
    let mark_all = |mask: &mut [bool], id: SectionId| {
        let base = sec_base[id as usize];
        let n = sec_blocks[id as usize];
        mask[base..base + n].fill(true);
    };
    let mark_range = |mask: &mut [bool], id: SectionId, start: usize, end: usize| {
        if start >= end {
            return;
        }
        let base = sec_base[id as usize];
        let n = sec_blocks[id as usize];
        let first = (start / BLOCK).min(n);
        let last = ((end - 1) / BLOCK + 1).min(n);
        mask[base + first..base + last].fill(true);
    };

    for r in &dirty.text {
        mark_range(&mut mask, SectionId::Text, r.start, r.end);
    }
    for r in &dirty.data {
        mark_range(
            &mut mask,
            SectionId::Data,
            r.start.saturating_add(SLOTS),
            r.end.saturating_add(SLOTS),
        );
    }
    if dirty.imports {
        mark_all(&mut mask, SectionId::Imports);
    }
    if dirty.entries {
        mark_all(&mut mask, SectionId::Entries);
    }
    if dirty.cfi {
        mark_all(&mut mask, SectionId::Cfi);
    }
    if dirty.sites {
        mark_all(&mut mask, SectionId::Sites);
    }

    for (id, explicit) in [
        (SectionId::TextFixups, &dirty.text_fixups_parts[..]),
        (SectionId::DataFixups, &dirty.data_fixups_parts[..]),
        (SectionId::Spans, &dirty.spans_parts[..]),
        (SectionId::Names, &dirty.spans_parts[..]),
    ] {
        let new_layout = layouts.get(id);
        for &p in explicit {
            if let Some(&(off, slot)) = new_layout.parts.get(p) {
                mark_range(&mut mask, id, off, off + slot);
            }
        }
        let old_parts = prev.geometry.parts(id);
        let new_parts = plan.geometry.parts(id);
        if old_parts != new_parts {
            let old_layout = prev.geometry.part_layout(id);
            let max_p = old_parts.len().max(new_parts.len());
            for p in 0..max_p {
                if old_parts.get(p) != new_parts.get(p)
                    || old_layout.parts.get(p) != new_layout.parts.get(p)
                {
                    if let Some(&(off, slot)) = old_layout.parts.get(p) {
                        mark_range(&mut mask, id, off, off + slot);
                    }
                    if let Some(&(off, slot)) = new_layout.parts.get(p) {
                        mark_range(&mut mask, id, off, off + slot);
                    }
                }
            }
        }
    }
    mask
}

impl<Text: TextBand> Image<Text> {
    /// Sort the tables into canonical order (fixups by site, entries by identity,
    /// spans by start with their names), partition them and fix the geometry.
    fn plan(&mut self) -> io::Result<Plan> {
        let invalid = |e: &str| io::Error::new(io::ErrorKind::InvalidInput, e.to_owned());
        self.text_fixups.sort_by_key(|f| f.site);
        self.data_fixups.sort_by_key(|f| f.site);
        self.entries
            .sort_by_key(|e| (e.role == crate::EntryRole::LocalCallable, e.identity));
        if self.names.len() != self.spans.len() {
            return Err(invalid("a span without a name"));
        }
        let mut spans: Vec<_> = std::mem::take(&mut self.spans)
            .into_iter()
            .zip(std::mem::take(&mut self.names))
            .collect();
        spans.sort_by_key(|(span, _)| span.start);
        self.imports.sort_unstable();
        let text = self.text.byte_len();
        let data = SLOTS + self.data.len();
        let (pt, pd) = (blocks_of(text), blocks_of(data));
        let text_fixups = partition(std::mem::take(&mut self.text_fixups), pt, |f| {
            f.site as usize
        })
        .map_err(invalid)?;
        let data_fixups = partition(std::mem::take(&mut self.data_fixups), pd, |f| {
            f.site as usize
        })
        .map_err(invalid)?;
        let spans = partition(spans, pt, |(span, _)| span.start as usize).map_err(invalid)?;
        let counts = Counts {
            imports: self.imports.len(),
            entries: self.entries.len(),
            cfi: self.cfi.len(),
            sites: self.sites.len(),
            text_fixups: text_fixups.parts.iter().map(Vec::len).collect(),
            spans: spans.parts.iter().map(Vec::len).collect(),
            names: spans
                .parts
                .iter()
                .map(|part| part.iter().map(|(_, name)| name.len()).sum())
                .collect(),
            data_fixups: data_fixups.parts.iter().map(Vec::len).collect(),
        };
        let geometry = Geometry::new(self.header.density, text, data, counts).map_err(invalid)?;
        let file = geometry.file();
        Ok(Plan {
            geometry,
            file,
            text_fixups,
            data_fixups,
            spans,
        })
    }

    fn front(&self, geometry: &Geometry, file: &File) -> Vec<u8> {
        let header = &self.header;
        let mut out = Vec::with_capacity(file.front);
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&(header.target.index() as u32).to_le_bytes());
        out.extend_from_slice(&[header.backend as u8, header.density as u8, 0, 0]);
        out.extend_from_slice(&header.policy.to_le_bytes());
        out.extend_from_slice(&header.abi.0);
        out.extend_from_slice(&header.compiler.0);
        out.extend_from_slice(&header.coreir.0);
        out.extend_from_slice(&header.text_align.to_le_bytes());
        out.extend_from_slice(&header.data_align.to_le_bytes());
        let encoded = geometry.encode();
        out.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
        out.extend_from_slice(&(file.blocks as u32).to_le_bytes());
        debug_assert_eq!(out.len(), HEADER);
        out.extend_from_slice(&encoded);
        out
    }

    /// Materialize a single section block (zero-initialized `dst`) without streaming
    /// the rest of the image.
    fn fill_block(
        &self,
        plan: &Plan,
        layouts: &PartLayouts,
        id: SectionId,
        block_idx: usize,
        dst: &mut [u8],
    ) {
        let b_start = block_idx * BLOCK;
        let b_end = b_start + dst.len();
        match id {
            SectionId::Text => {
                let text_len = self.text.byte_len();
                if b_start < text_len {
                    let hi = b_end.min(text_len);
                    self.text.copy_range(b_start, &mut dst[..hi - b_start]);
                }
            }
            SectionId::Data => {
                copy_overlap(dst, b_start, b_end, SLOTS, &self.data);
            }
            SectionId::Imports => {
                let first = b_start / crate::IMPORT;
                let last = b_end.div_ceil(crate::IMPORT).min(self.imports.len());
                for (i, &row) in self.imports[first..last].iter().enumerate() {
                    let rec_start = (first + i) * crate::IMPORT;
                    copy_overlap(dst, b_start, b_end, rec_start, &row.to_le_bytes());
                }
            }
            SectionId::TextFixups | SectionId::DataFixups => {
                let fixups = if id == SectionId::TextFixups {
                    &plan.text_fixups
                } else {
                    &plan.data_fixups
                };
                for (p, &(off, slot)) in layouts.get(id).parts.iter().enumerate() {
                    if off + slot <= b_start || off >= b_end {
                        continue;
                    }
                    let records = &fixups.parts[p];
                    let first = b_start.saturating_sub(off) / FIXUP;
                    let last = b_end.saturating_sub(off).div_ceil(FIXUP).min(records.len());
                    for (r, fixup) in records[first..last].iter().enumerate() {
                        let rec_start = off + (first + r) * FIXUP;
                        copy_overlap(dst, b_start, b_end, rec_start, &fixup_bytes(fixup));
                    }
                }
            }
            SectionId::Entries => {
                let first = b_start / crate::ENTRY;
                let last = b_end.div_ceil(crate::ENTRY).min(self.entries.len());
                for (i, entry) in self.entries[first..last].iter().enumerate() {
                    let rec_start = (first + i) * crate::ENTRY;
                    copy_overlap(dst, b_start, b_end, rec_start, &entry_bytes(entry));
                }
            }
            SectionId::Spans => {
                for (p, &(off, slot)) in layouts.spans.parts.iter().enumerate() {
                    if off + slot <= b_start || off >= b_end {
                        continue;
                    }
                    let mut end = 0u32;
                    for (r, (span, name)) in plan.spans.parts[p].iter().enumerate() {
                        end += name.len() as u32;
                        let rec_start = off + crate::SPAN * r;
                        if rec_start + crate::SPAN <= b_start {
                            continue;
                        }
                        if rec_start >= b_end {
                            break;
                        }
                        let mut rec = [0u8; crate::SPAN];
                        rec[0..4].copy_from_slice(&span.start.to_le_bytes());
                        rec[4..8].copy_from_slice(&span.length.to_le_bytes());
                        rec[8..12].copy_from_slice(&end.to_le_bytes());
                        copy_overlap(dst, b_start, b_end, rec_start, &rec);
                    }
                }
            }
            SectionId::Names => {
                for (p, &(off, slot)) in layouts.names.parts.iter().enumerate() {
                    if off + slot <= b_start || off >= b_end {
                        continue;
                    }
                    let mut cur = off;
                    for (_, name) in &plan.spans.parts[p] {
                        let bytes = name.as_bytes();
                        if cur + bytes.len() > b_start && cur < b_end {
                            copy_overlap(dst, b_start, b_end, cur, bytes);
                        }
                        cur += bytes.len();
                        if cur >= b_end {
                            break;
                        }
                    }
                }
            }
            SectionId::Cfi => copy_overlap(dst, b_start, b_end, 0, &self.cfi),
            SectionId::Sites => copy_overlap(dst, b_start, b_end, 0, &self.sites),
        }
    }

    /// Stream every section through `sink` in file order, each padded to its
    /// capacity and to eight bytes.
    fn sections<F: ModuleFile>(
        self,
        plan: &Plan,
        layouts: &PartLayouts,
        sink: &mut Sink<'_, F>,
    ) -> io::Result<()> {
        let Self {
            header: _,
            text,
            data,
            imports,
            text_fixups: _,
            data_fixups: _,
            entries,
            spans: _,
            cfi,
            sites,
            names: _,
        } = self;
        let pad = |sink: &mut Sink<'_, F>, id: SectionId| {
            let len = plan.file.sections[id as usize].1;
            sink.zeros(len.next_multiple_of(8) - len)
        };
        text.write_to(sink)?;
        pad(sink, SectionId::Text)?;

        sink.zeros(SLOTS)?;
        sink.write_all(&data)?;
        drop(data);
        pad(sink, SectionId::Data)?;

        for row in &imports {
            sink.write_all(&row.to_le_bytes())?;
        }
        sink.zeros(
            plan.file.sections[SectionId::Imports as usize].1 - crate::IMPORT * imports.len(),
        )?;
        pad(sink, SectionId::Imports)?;

        for (fixups, id) in [
            (&plan.text_fixups, SectionId::TextFixups),
            (&plan.data_fixups, SectionId::DataFixups),
        ] {
            let mut order: Vec<(usize, usize, usize)> = layouts
                .get(id)
                .parts
                .iter()
                .enumerate()
                .map(|(p, &(off, slot))| (off, slot, p))
                .collect();
            order.sort_unstable();
            let mut cursor = 0usize;
            for (off, slot, p) in order {
                sink.zeros(off - cursor)?;
                let records = &fixups.parts[p];
                for fixup in records {
                    sink.write_all(&fixup_bytes(fixup))?;
                }
                sink.zeros(slot - FIXUP * records.len())?;
                cursor = off + slot;
            }
            sink.zeros(plan.file.sections[id as usize].1 - cursor)?;
            pad(sink, id)?;
        }

        for entry in &entries {
            sink.write_all(&entry_bytes(entry))?;
        }
        sink.zeros(
            plan.file.sections[SectionId::Entries as usize].1 - crate::ENTRY * entries.len(),
        )?;
        pad(sink, SectionId::Entries)?;

        {
            let mut order: Vec<(usize, usize, usize)> = layouts
                .spans
                .parts
                .iter()
                .enumerate()
                .map(|(p, &(off, slot))| (off, slot, p))
                .collect();
            order.sort_unstable();
            let mut cursor = 0usize;
            for (off, slot, p) in order {
                sink.zeros(off - cursor)?;
                let records = &plan.spans.parts[p];
                let mut end = 0u32;
                for (span, name) in records {
                    end += name.len() as u32;
                    sink.write_all(&span.start.to_le_bytes())?;
                    sink.write_all(&span.length.to_le_bytes())?;
                    sink.write_all(&end.to_le_bytes())?;
                }
                sink.zeros(slot - crate::SPAN * records.len())?;
                cursor = off + slot;
            }
            sink.zeros(plan.file.sections[SectionId::Spans as usize].1 - cursor)?;
            pad(sink, SectionId::Spans)?;
        }
        {
            let mut order: Vec<(usize, usize, usize)> = layouts
                .names
                .parts
                .iter()
                .enumerate()
                .map(|(p, &(off, slot))| (off, slot, p))
                .collect();
            order.sort_unstable();
            let mut cursor = 0usize;
            for (off, slot, p) in order {
                sink.zeros(off - cursor)?;
                let records = &plan.spans.parts[p];
                for (_, name) in records {
                    sink.write_all(name.as_bytes())?;
                }
                sink.zeros(slot - plan.geometry.names[p].count as usize)?;
                cursor = off + slot;
            }
            sink.zeros(plan.file.sections[SectionId::Names as usize].1 - cursor)?;
            pad(sink, SectionId::Names)?;
        }

        for (bytes, id) in [(&cfi, SectionId::Cfi), (&sites, SectionId::Sites)] {
            sink.write_all(bytes)?;
            sink.zeros(plan.file.sections[id as usize].1 - bytes.len())?;
            pad(sink, id)?;
        }
        Ok(())
    }

    /// The file bytes.
    pub fn encode(self) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        self.write_and_digest(&mut out)
            .expect("writing into Vec<u8> cannot fail");
        out.into_inner()
    }

    /// Write the module over `out` and return its digest. Where `out` already holds
    /// a module of the same geometry, only the blocks whose digests differ from its
    /// table are stored, with the head and the table.
    pub fn write_and_digest(self, out: &mut impl ModuleFile) -> io::Result<Written> {
        let mut state = None;
        self.write_and_digest_over(out, &mut state, None)
    }

    /// Write the module over `out`, reusing `state`'s cached block digests and Merkle
    /// tree for blocks not marked in `dirty` when `dirty.base_id == state.id()` and
    /// the file layout is unchanged. When `out` also holds that prior module on disk,
    /// clean blocks are neither hashed nor streamed.
    pub fn write_and_digest_over(
        mut self,
        out: &mut impl ModuleFile,
        state: &mut Option<WriteState>,
        dirty: Option<&Dirty>,
    ) -> io::Result<Written> {
        let plan = self.plan()?;
        let layouts = PartLayouts::of(&plan.geometry);
        let front = self.front(&plan.geometry, &plan.file);
        let file = plan.file;
        let table_len = DIGEST * file.blocks;
        let held = out.seek(SeekFrom::End(0))?;
        let on_disk = if held == file.len as u64 {
            prior_front_and_table(out, &file)?
        } else {
            None
        };

        let can_reuse = state
            .as_ref()
            .zip(dirty)
            .is_some_and(|(st, d)| st.id == d.base_id && st.file == file);

        if can_reuse {
            let mut st = state.take().unwrap();
            let d = dirty.unwrap();
            let mask = dirty_block_mask(&file, &plan, &layouts, &st, d);
            let same_file = on_disk.as_ref().is_some_and(|(pf, pt)| {
                pt == &st.table && composed_root(pf, st.merkle.root()) == st.digest
            });

            if same_file {
                // Invalidate magic before modifying section bytes so a cut-short
                // write never leaves a trusted table.
                out.seek(SeekFrom::Start(0))?;
                out.write_all(&[0; 8])?;
                out.flush()?;
                let blocks: Vec<_> = file.blocks().collect();
                let mut buf = vec![0u8; BLOCK];
                let mut changed_leaves = Vec::new();
                let (mut stored, mut hashed) = (0usize, 0usize);
                for (g, &(id, index, offset, len)) in blocks.iter().enumerate() {
                    if !mask[g] {
                        continue;
                    }
                    let slice = &mut buf[..len as usize];
                    slice.fill(0);
                    self.fill_block(&plan, &layouts, id, index as usize, slice);
                    let dig = block_digest(id, index, offset, slice);
                    hashed += 1;
                    let at = DIGEST * g;
                    if st.table[at..at + DIGEST] != dig.0 {
                        out.seek(SeekFrom::Start(offset))?;
                        out.write_all(slice)?;
                        stored += 1;
                        st.table[at..at + DIGEST].copy_from_slice(&dig.0);
                        changed_leaves.push(g);
                    }
                }
                let (root, merkle_ops) = st.merkle.update(&changed_leaves, &st.table);
                let digest = composed_root(&front, root);
                write_front_and_table(out, &front, &st.table, &file)?;
                st.id = next_write_id();
                st.geometry = plan.geometry;
                st.digest = digest;
                *state = Some(st);
                return Ok(Written {
                    digest,
                    blocks: file.blocks,
                    stored,
                    hashed,
                    merkle_ops,
                });
            }

            // Different/fresh file on disk: stream all bytes to disk, while reusing
            // cached block digests and Merkle nodes for every clean block.
            if held >= 8 {
                out.seek(SeekFrom::Start(0))?;
                out.write_all(&[0; 8])?;
                out.flush()?;
            }
            if held != file.len as u64 {
                out.set_len(file.len as u64)?;
            }
            let mut sink = Sink {
                out,
                prior: on_disk.map(|(_, t)| t),
                reuse: Some((&st.table, &mask)),
                blocks: file.blocks().collect(),
                next: 0,
                buf: Vec::with_capacity(BLOCK),
                table: Vec::with_capacity(table_len),
                changed_leaves: Vec::new(),
                stored: 0,
                hashed: 0,
            };
            self.sections(&plan, &layouts, &mut sink)?;
            if sink.next != sink.blocks.len() || !sink.buf.is_empty() {
                return Err(io::Error::other(
                    "the sections fell short of the module geometry",
                ));
            }
            let Sink {
                out,
                table,
                changed_leaves,
                stored,
                hashed,
                ..
            } = sink;
            let (root, merkle_ops) = st.merkle.update(&changed_leaves, &table);
            let digest = composed_root(&front, root);
            write_front_and_table(out, &front, &table, &file)?;
            st.id = next_write_id();
            st.geometry = plan.geometry;
            st.table = table;
            st.digest = digest;
            *state = Some(st);
            return Ok(Written {
                digest,
                blocks: file.blocks,
                stored,
                hashed,
                merkle_ops,
            });
        }

        // Cold path: hash every block and build a fresh Merkle tree.
        if held >= 8 {
            out.seek(SeekFrom::Start(0))?;
            out.write_all(&[0; 8])?;
            out.flush()?;
        }
        if held != file.len as u64 {
            out.set_len(file.len as u64)?;
        }
        let mut sink = Sink {
            out,
            prior: on_disk.map(|(_, t)| t),
            reuse: None,
            blocks: file.blocks().collect(),
            next: 0,
            buf: Vec::with_capacity(BLOCK),
            table: Vec::with_capacity(table_len),
            changed_leaves: Vec::new(),
            stored: 0,
            hashed: 0,
        };
        self.sections(&plan, &layouts, &mut sink)?;
        if sink.next != sink.blocks.len() || !sink.buf.is_empty() {
            return Err(io::Error::other(
                "the sections fell short of the module geometry",
            ));
        }
        let Sink {
            out,
            table,
            stored,
            hashed,
            ..
        } = sink;
        let merkle = MerkleTree::from_table(&table);
        let merkle_ops = file.blocks.saturating_sub(1);
        let digest = composed_root(&front, merkle.root());
        write_front_and_table(out, &front, &table, &file)?;
        *state = Some(WriteState {
            id: next_write_id(),
            file,
            geometry: plan.geometry,
            table,
            merkle,
            digest,
        });
        Ok(Written {
            digest,
            blocks: file.blocks,
            stored,
            hashed,
            merkle_ops,
        })
    }
}

fn write_front_and_table(
    out: &mut impl ModuleFile,
    front: &[u8],
    table: &[u8],
    file: &File,
) -> io::Result<()> {
    out.seek(SeekFrom::Start(0))?;
    out.write_all(front)?;
    out.write_all(table)?;
    let mut table_pad = file.sections[0].0 - (file.front + table.len());
    const ZERO: [u8; 4096] = [0; 4096];
    while table_pad > 0 {
        let chunk = table_pad.min(ZERO.len());
        out.write_all(&ZERO[..chunk])?;
        table_pad -= chunk;
    }
    out.flush()
}

/// The front and block table of the module `out` holds, when its blocks lie where
/// `file`'s do: each prior digest then binds the bytes now at that block's place.
fn prior_front_and_table(
    out: &mut impl ModuleFile,
    file: &File,
) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    out.seek(SeekFrom::Start(0))?;
    let mut front = vec![0; HEADER];
    out.read_exact(&mut front)?;
    if front[..8] != MAGIC {
        return Ok(None);
    }
    let (geometry_len, _) = front_lengths(&front);
    if HEADER + geometry_len != file.front {
        return Ok(None);
    }
    front.resize(file.front, 0);
    out.read_exact(&mut front[HEADER..])?;
    if read_front(&front).map(|(_, prior)| prior) != Ok(*file) {
        return Ok(None);
    }
    let mut table = vec![0; DIGEST * file.blocks];
    out.read_exact(&mut table)?;
    Ok(Some((front, table)))
}

pub(crate) fn fixups(list: &[Fixup]) -> Vec<u8> {
    list.iter().flat_map(fixup_bytes).collect()
}
