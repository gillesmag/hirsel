//! The writer: [`Image::encode`] and [`Image::write_and_digest`].

use crate::geometry::{
    BLOCK, Counts, File, Geometry, SectionId, block_digest, blocks_of, composed, front_lengths,
    read_front,
};
use crate::{FIXUP, Fixup, HEADER, Image, MAGIC, SLOTS};
use hirsel_core_ids::ContentHash;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};

/// Text bytes supplied to the canonical module writer. The writer emits exactly
/// `byte_len` bytes of text before the other sections.
pub trait TextBand {
    fn byte_len(&self) -> usize;
    fn write_to(self, out: &mut impl Write) -> io::Result<()>;
}

impl TextBand for Vec<u8> {
    fn byte_len(&self) -> usize {
        self.len()
    }

    fn write_to(self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(&self)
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

/// What a write did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Written {
    pub digest: ContentHash,
    /// The file's block count.
    pub blocks: usize,
    /// The blocks the write stored: those whose bytes the file did not hold.
    pub stored: usize,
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

/// Writes the sections block by block, storing a block only where the prior table
/// differs.
struct Sink<'a, F: ModuleFile> {
    out: &'a mut F,
    prior: Option<Vec<u8>>,
    blocks: Vec<(SectionId, u32, u64, u32)>,
    next: usize,
    buf: Vec<u8>,
    table: Vec<u8>,
    stored: usize,
}

impl<F: ModuleFile> Sink<'_, F> {
    fn flush_block(&mut self) -> io::Result<()> {
        let (id, index, offset, _) = self.blocks[self.next];
        let digest = block_digest(id, index, offset, &self.buf);
        let at = 32 * self.next;
        if self
            .prior
            .as_ref()
            .is_none_or(|prior| prior[at..at + 32] != digest.0)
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

    /// Stream every section through `sink` in file order, each padded to its
    /// capacity and to eight bytes.
    fn sections<F: ModuleFile>(self, plan: Plan, sink: &mut Sink<'_, F>) -> io::Result<()> {
        let Plan {
            geometry,
            file,
            text_fixups,
            data_fixups,
            spans,
        } = plan;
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
            let len = file.sections[id as usize].1;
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
        sink.zeros(file.sections[SectionId::Imports as usize].1 - crate::IMPORT * imports.len())?;
        pad(sink, SectionId::Imports)?;

        for (fixups, id) in [
            (&text_fixups, SectionId::TextFixups),
            (&data_fixups, SectionId::DataFixups),
        ] {
            let layout = geometry.part_layout(id);
            let mut order: Vec<(usize, usize, usize)> = layout
                .parts
                .into_iter()
                .enumerate()
                .map(|(p, (off, slot))| (off, slot, p))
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
            sink.zeros(file.sections[id as usize].1 - cursor)?;
            pad(sink, id)?;
        }

        for entry in &entries {
            sink.write_all(&entry.identity.0)?;
            sink.write_all(&entry.signature.0)?;
            sink.write_all(&entry.text.to_le_bytes())?;
            sink.write_all(&entry.descriptor.to_le_bytes())?;
            sink.write_all(&u32::from(entry.waits).to_le_bytes())?;
            sink.write_all(&(entry.role as u32).to_le_bytes())?;
        }
        sink.zeros(file.sections[SectionId::Entries as usize].1 - crate::ENTRY * entries.len())?;
        pad(sink, SectionId::Entries)?;

        {
            let layout = geometry.part_layout(SectionId::Spans);
            let mut order: Vec<(usize, usize, usize)> = layout
                .parts
                .into_iter()
                .enumerate()
                .map(|(p, (off, slot))| (off, slot, p))
                .collect();
            order.sort_unstable();
            let mut cursor = 0usize;
            for (off, slot, p) in order {
                sink.zeros(off - cursor)?;
                let records = &spans.parts[p];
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
            sink.zeros(file.sections[SectionId::Spans as usize].1 - cursor)?;
            pad(sink, SectionId::Spans)?;
        }
        {
            let layout = geometry.part_layout(SectionId::Names);
            let mut order: Vec<(usize, usize, usize)> = layout
                .parts
                .into_iter()
                .enumerate()
                .map(|(p, (off, slot))| (off, slot, p))
                .collect();
            order.sort_unstable();
            let mut cursor = 0usize;
            for (off, slot, p) in order {
                sink.zeros(off - cursor)?;
                let records = &spans.parts[p];
                for (_, name) in records {
                    sink.write_all(name.as_bytes())?;
                }
                sink.zeros(slot - geometry.names[p].count as usize)?;
                cursor = off + slot;
            }
            sink.zeros(file.sections[SectionId::Names as usize].1 - cursor)?;
            pad(sink, SectionId::Names)?;
        }

        for (bytes, id) in [(&cfi, SectionId::Cfi), (&sites, SectionId::Sites)] {
            sink.write_all(bytes)?;
            sink.zeros(file.sections[id as usize].1 - bytes.len())?;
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
    pub fn write_and_digest(mut self, out: &mut impl ModuleFile) -> io::Result<Written> {
        let plan = self.plan()?;
        let front = self.front(&plan.geometry, &plan.file);
        let file = plan.file;
        let table_len = 32 * file.blocks;
        let held = out.seek(SeekFrom::End(0))?;
        let prior = if held == file.len as u64 {
            prior_table(out, &file)?
        } else {
            None
        };
        // The file is no module until its head and table are written last, so a
        // write cut short leaves no table for the next write to trust.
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
            prior,
            blocks: file.blocks().collect(),
            next: 0,
            buf: Vec::with_capacity(BLOCK),
            table: Vec::with_capacity(table_len),
            stored: 0,
        };
        self.sections(plan, &mut sink)?;
        if sink.next != sink.blocks.len() || !sink.buf.is_empty() {
            return Err(io::Error::other(
                "the sections fell short of the module geometry",
            ));
        }
        let Sink {
            out, table, stored, ..
        } = sink;
        out.seek(SeekFrom::Start(0))?;
        out.write_all(&front)?;
        out.write_all(&table)?;
        let mut table_pad = file.sections[0].0 - (file.front + table.len());
        const ZERO: [u8; 4096] = [0; 4096];
        while table_pad > 0 {
            let chunk = table_pad.min(ZERO.len());
            out.write_all(&ZERO[..chunk])?;
            table_pad -= chunk;
        }
        out.flush()?;
        Ok(Written {
            digest: composed(&front, &table),
            blocks: file.blocks,
            stored,
        })
    }
}

/// The block table of the module `out` holds, when its blocks lie where `file`'s
/// do: each prior digest then binds the bytes now at that block's place.
fn prior_table(out: &mut impl ModuleFile, file: &File) -> io::Result<Option<Vec<u8>>> {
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
    let mut table = vec![0; 32 * file.blocks];
    out.read_exact(&mut table)?;
    Ok(Some(table))
}

pub(crate) fn fixups(list: &[Fixup]) -> Vec<u8> {
    list.iter().flat_map(fixup_bytes).collect()
}
