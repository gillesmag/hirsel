//! The writer: [`Image::encode`] and [`Image::write_and_digest`].

use crate::{ENTRY, FIXUP, Fixup, HEADER, IMPORT, Image, Import, MAGIC, SECTIONS, SPAN};
use hirsel_core_ids::ContentHash;
use std::io::{self, BufWriter, Write};

struct Layout {
    order: Vec<usize>,
    import_slots: usize,
    lengths: [usize; SECTIONS],
    total_len: usize,
}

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

impl<Text: TextBand> Image<Text> {
    fn prepare(&mut self) -> Layout {
        self.text_fixups.sort_by_key(|f| f.site);
        self.data_fixups.sort_by_key(|f| f.site);
        self.entries
            .sort_by_key(|e| (e.role == crate::EntryRole::LocalCallable, e.identity));
        let mut order: Vec<usize> = (0..self.spans.len()).collect();
        order.sort_by_key(|&i| self.spans[i].start);

        let import_slots = 8 * self.imports.len();
        let data_len = import_slots + self.data.len();
        let imports_len = IMPORT * self.imports.len();
        let text_fixups_len = FIXUP * self.text_fixups.len();
        let data_fixups_len = FIXUP * self.data_fixups.len();
        let entries_len = ENTRY * self.entries.len();
        let spans_len = SPAN * self.spans.len();
        let names_bytes: usize = order
            .iter()
            .filter_map(|&i| self.names.get(i))
            .map(String::len)
            .sum();
        let ends_len = 4 * order.len() + names_bytes;

        let lengths: [usize; SECTIONS] = [
            self.text.byte_len(),
            data_len,
            imports_len,
            text_fixups_len,
            data_fixups_len,
            entries_len,
            spans_len,
            self.cfi.len(),
            self.sites.len(),
            ends_len,
            0,
            0,
            0,
        ];
        let total_len: usize = HEADER
            + lengths
                .iter()
                .map(|len| len.next_multiple_of(8))
                .sum::<usize>();
        Layout {
            order,
            import_slots,
            lengths,
            total_len,
        }
    }

    /// Stream canonical `.hirsel-mod` bytes into `out`, freeing each section's
    /// backing buffer as soon as it is written.
    fn write_sections(mut self, layout: Layout, out: &mut impl Write) -> io::Result<()> {
        let Layout {
            order,
            import_slots,
            lengths,
            total_len: _,
        } = layout;
        let header = &self.header;
        out.write_all(&MAGIC)?;
        out.write_all(&(header.target.index() as u32).to_le_bytes())?;
        out.write_all(&[header.backend as u8, 0, 0, 0])?;
        out.write_all(&header.policy.to_le_bytes())?;
        out.write_all(&header.abi.0)?;
        out.write_all(&header.compiler.0)?;
        out.write_all(&header.coreir.0)?;
        out.write_all(&header.text_align.to_le_bytes())?;
        out.write_all(&header.data_align.to_le_bytes())?;
        let mut offset = HEADER;
        for len in lengths {
            out.write_all(&(offset as u32).to_le_bytes())?;
            out.write_all(&(len as u32).to_le_bytes())?;
            offset += len.next_multiple_of(8);
        }

        const ZERO: [u8; 8] = [0; 8];
        let pad = |out: &mut dyn Write, len: usize| -> io::Result<()> {
            let rem = len.next_multiple_of(8) - len;
            if rem != 0 {
                out.write_all(&ZERO[..rem])?;
            }
            Ok(())
        };

        // 0: text
        self.text.write_to(out)?;
        pad(out, lengths[0])?;

        // 1: data (import slots zero prefix followed by self.data)
        let mut zeros = import_slots;
        let zbuf = [0u8; 4096];
        while zeros > 0 {
            let chunk = zeros.min(zbuf.len());
            out.write_all(&zbuf[..chunk])?;
            zeros -= chunk;
        }
        let data = std::mem::take(&mut self.data);
        out.write_all(&data)?;
        pad(out, import_slots + data.len())?;
        drop(data);

        // 2: imports
        let imports = std::mem::take(&mut self.imports);
        for import in &imports {
            let (kind, row, instance) = match import {
                Import::Row(row) => (0u32, *row, [0; 32]),
                Import::Instance(instance) => (1, 0, instance.0),
            };
            out.write_all(&kind.to_le_bytes())?;
            out.write_all(&row.to_le_bytes())?;
            out.write_all(&instance)?;
        }
        pad(out, IMPORT * imports.len())?;
        drop(imports);

        // 3: text_fixups
        let text_fixups = std::mem::take(&mut self.text_fixups);
        write_fixups_io(out, &text_fixups)?;
        pad(out, FIXUP * text_fixups.len())?;
        drop(text_fixups);

        // 4: data_fixups
        let data_fixups = std::mem::take(&mut self.data_fixups);
        write_fixups_io(out, &data_fixups)?;
        pad(out, FIXUP * data_fixups.len())?;
        drop(data_fixups);

        // 5: entries
        let entries = std::mem::take(&mut self.entries);
        for entry in &entries {
            out.write_all(&entry.identity.0)?;
            out.write_all(&entry.signature.0)?;
            out.write_all(&entry.text.to_le_bytes())?;
            out.write_all(&entry.descriptor.to_le_bytes())?;
            out.write_all(&u32::from(entry.waits).to_le_bytes())?;
            out.write_all(&(entry.role as u32).to_le_bytes())?;
        }
        pad(out, ENTRY * entries.len())?;
        drop(entries);

        // 6: spans
        let spans = std::mem::take(&mut self.spans);
        for &i in &order {
            out.write_all(&spans[i].start.to_le_bytes())?;
            out.write_all(&spans[i].length.to_le_bytes())?;
        }
        pad(out, SPAN * order.len())?;
        drop(spans);

        // 7: cfi
        let cfi = std::mem::take(&mut self.cfi);
        out.write_all(&cfi)?;
        pad(out, cfi.len())?;
        drop(cfi);

        // 8: sites
        let sites = std::mem::take(&mut self.sites);
        out.write_all(&sites)?;
        pad(out, sites.len())?;
        drop(sites);

        // 9: ends + names
        let names = std::mem::take(&mut self.names);
        let mut pos = 0u32;
        for &i in &order {
            if let Some(name) = names.get(i) {
                pos += name.len() as u32;
            }
            out.write_all(&pos.to_le_bytes())?;
        }
        for &i in &order {
            if let Some(name) = names.get(i) {
                out.write_all(name.as_bytes())?;
            }
        }
        pad(out, lengths[9])?;
        drop(names);
        Ok(())
    }

    /// The file bytes. Tables are written in canonical order: fixups by site, entries
    /// by identity, spans by start (names follow their spans).
    pub fn encode(mut self) -> Vec<u8> {
        let layout = self.prepare();
        let total_len = layout.total_len;
        let mut out = Vec::with_capacity(total_len);
        self.write_sections(layout, &mut out)
            .expect("writing into Vec<u8> cannot fail");
        debug_assert_eq!(out.len(), total_len);
        out
    }

    /// Stream the canonical `.hirsel-mod` bytes directly into `writer` without
    /// materializing a whole-module buffer, returning [`crate::digest`].
    pub fn write_and_digest(mut self, writer: &mut impl Write) -> io::Result<ContentHash> {
        struct Tee<'a, W: Write> {
            hasher: &'a mut dyn Write,
            writer: BufWriter<&'a mut W>,
        }
        impl<W: Write> Write for Tee<'_, W> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.hasher.write_all(buf)?;
                self.writer.write_all(buf)?;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.writer.flush()
            }
        }
        let layout = self.prepare();
        let total_len = layout.total_len as u64;
        ContentHash::of_stream("hirsel.mod.v1", total_len, |hasher| {
            let mut tee = Tee {
                hasher,
                writer: BufWriter::with_capacity(64 * 1024, writer),
            };
            self.write_sections(layout, &mut tee)?;
            tee.flush()
        })
    }
}

fn write_fixups_io(out: &mut impl Write, list: &[Fixup]) -> io::Result<()> {
    for fixup in list {
        let mut buf = [0u8; FIXUP];
        buf[0..4].copy_from_slice(&fixup.site.to_le_bytes());
        buf[4] = fixup.kind as u8;
        buf[5] = fixup.bias;
        buf[8..16].copy_from_slice(&fixup.addend.to_le_bytes());
        out.write_all(&buf)?;
    }
    Ok(())
}

pub(crate) fn fixups(list: &[Fixup]) -> Vec<u8> {
    let mut out = Vec::with_capacity(FIXUP * list.len());
    write_fixups_io(&mut out, list).expect("writing into Vec<u8> cannot fail");
    out
}
