//! The reader: [`Module::parse`] and the checked views it gives a loader.

use crate::{
    BLOCK, Backend, DESCRIPTOR, Density, ENTRY, Entry, EntryRole, FIXUP, Fixup, Geometry, HEADER,
    Header, IMPORT, Kind, MAGIC, NO_DESCRIPTOR, POLICY, ROWS, SECTIONS, SLOTS, SPAN, SectionId,
    Span,
};
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::Target;

mod binding;
pub use binding::{
    ACTIVATOR, BindingCandidate, BindingOperation, BindingTable, Handoff, RegistrationKind,
    has_bindings_getter,
};
mod descriptor;
pub use descriptor::{Descriptor, InstallEntry, PinnedDescriptor, PrepareRecipe, ServingRecipe};

/// Why bytes are not a well-formed version 2 module.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Malformed {
    Magic,
    Header,
    /// The geometry is not the one its counts and density give.
    Geometry,
    /// A block's bytes disagree with the block table.
    Blocks,
    Sections,
    Imports,
    TextFixups,
    DataFixups,
    Entries,
    Bindings,
    Spans,
    Sites,
    Names,
}

/// A checked module over its file bytes.
#[derive(Clone, Copy, Debug)]
pub struct Module<'a> {
    pub header: Header,
    geometry: &'a [u8],
    table: &'a [u8],
    /// Each section up to its capacity.
    sections: [&'a [u8]; SECTIONS],
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn hash_at(bytes: &[u8], at: usize) -> ContentHash {
    ContentHash(bytes[at..at + 32].try_into().unwrap())
}

impl Header {
    /// The checked header at the front of `bytes`, which need hold only its
    /// [`HEADER`] bytes. Nothing past the header is checked, so a reader that
    /// trusts the body still goes through [`Module::parse`] and the digest.
    pub fn read(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() < HEADER {
            return Err(Malformed::Header);
        }
        if bytes[..8] != MAGIC {
            return Err(Malformed::Magic);
        }
        let target = *Target::ALL
            .get(u32_at(bytes, 8) as usize)
            .ok_or(Malformed::Header)?;
        let backend = match bytes[12] {
            0 => Backend::Cranelift,
            1 => Backend::Llvm,
            _ => return Err(Malformed::Header),
        };
        let density = Density::of(bytes[13]).ok_or(Malformed::Header)?;
        let policy = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
        let (text_align, data_align) = (u32_at(bytes, 120), u32_at(bytes, 124));
        let aligned = |a: u32| a.is_power_of_two() && a >= 64;
        if bytes[14..16] != [0; 2] || policy & !POLICY != 0 || !aligned(text_align) {
            return Err(Malformed::Header);
        }
        if !aligned(data_align) {
            return Err(Malformed::Header);
        }
        Ok(Self {
            target,
            backend,
            policy,
            abi: hash_at(bytes, 24),
            compiler: hash_at(bytes, 56),
            coreir: hash_at(bytes, 88),
            text_align,
            data_align,
            density,
        })
    }
}

impl<'a> Module<'a> {
    /// First import reserved to the launcher's serving installer.
    pub fn private_runner_import(&self) -> Option<u32> {
        self.imports().find(|&row| crate::private_runner_row(row))
    }

    /// The module's structure: the head, the geometry and every section's
    /// records. The block table is checked by [`crate::digest`], which a reader
    /// that trusts the bytes compares with the digest it expects.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Malformed> {
        let header = Header::read(bytes)?;
        let (geometry_len, _) = crate::geometry::front_lengths(bytes);
        let front = bytes
            .get(..HEADER.saturating_add(geometry_len))
            .ok_or(Malformed::Geometry)?;
        let (_, file) = crate::geometry::read_front(front)?;
        if bytes.len() != file.len {
            return Err(Malformed::Sections);
        }
        let mut sections = [&bytes[..0]; SECTIONS];
        for (section, &(offset, len)) in sections.iter_mut().zip(&file.sections) {
            let padded = (offset + len).next_multiple_of(8);
            if bytes[offset + len..padded].iter().any(|b| *b != 0) {
                return Err(Malformed::Sections);
            }
            *section = &bytes[offset..offset + len];
        }
        let module = Self {
            header,
            geometry: &bytes[HEADER..file.front],
            table: &bytes[file.front..file.front + 32 * file.blocks],
            sections,
        };
        module.check()?;
        Ok(module)
    }

    fn word(&self, index: usize) -> u32 {
        u32_at(self.geometry, 4 * index)
    }

    fn text_parts(&self) -> usize {
        crate::geometry::blocks_of(self.sections[0].len())
    }

    fn data_parts(&self) -> usize {
        crate::geometry::blocks_of(self.sections[1].len())
    }

    /// The records of a partitioned section, partition by partition.
    fn parted(&self, id: SectionId) -> Parted<'a> {
        let (base, stride, parts, record) = match id {
            SectionId::TextFixups => (10, 6, self.text_parts(), FIXUP),
            SectionId::Spans => (12, 6, self.text_parts(), SPAN),
            SectionId::DataFixups => (10 + 6 * self.text_parts(), 2, self.data_parts(), FIXUP),
            _ => unreachable!("an unpartitioned section"),
        };
        let left = (0..parts)
            .map(|p| self.word(base + stride * p + 1) as usize)
            .sum();
        Parted {
            geometry: self.geometry,
            bytes: self.sections[id as usize],
            base,
            stride,
            parts,
            record,
            part: 0,
            index: 0,
            start: 0,
            left,
        }
    }

    /// The block table: each block's place in the file and the digest its bytes
    /// must have.
    pub fn blocks(&self) -> impl ExactSizeIterator<Item = crate::Block> + 'a {
        let geometry =
            Geometry::decode(self.header.density, self.geometry).expect("checked by parse");
        let table = self.table;
        let blocks: Vec<_> = geometry.file().blocks().collect();
        blocks.into_iter().zip(table.chunks_exact(32)).map(
            |((section, index, offset, len), digest)| crate::Block {
                section,
                index,
                offset,
                len,
                digest: ContentHash(digest.try_into().unwrap()),
            },
        )
    }

    /// The module's geometry.
    pub fn geometry(&self) -> Geometry {
        Geometry::decode(self.header.density, self.geometry).expect("checked by parse")
    }

    fn check(&self) -> Result<(), Malformed> {
        let (text, data) = (self.text().len() as u64, self.data().len() as u64);
        let arch = self.header.target.arch();

        let zeros = |bytes: &[u8]| bytes.iter().all(|b| *b == 0);
        let imports = self.sections[2];
        let count = self.word(3) as usize;
        let mut last = None;
        for row in self.imports() {
            if last >= Some(row) || row as usize >= ROWS.len() {
                return Err(Malformed::Imports);
            }
            last = Some(row);
        }
        if !zeros(&imports[IMPORT * count..]) || !zeros(&self.data()[..SLOTS]) {
            return Err(Malformed::Imports);
        }

        for (id, in_text, error) in [
            (SectionId::TextFixups, true, Malformed::TextFixups),
            (SectionId::DataFixups, false, Malformed::DataFixups),
        ] {
            let section = if in_text { text } else { data };
            let mut free = if in_text { 0 } else { SLOTS as u64 };
            let mut records = self.parted(id);
            while let Some((part, live, padding)) = records.next_part() {
                if !zeros(padding) {
                    return Err(error);
                }
                let block = (part * BLOCK) as u64..((part + 1) * BLOCK) as u64;
                for record in live.chunks_exact(FIXUP) {
                    let kind = Kind::of(record[4]).ok_or(error)?;
                    let (site, bias) = (u64::from(u32_at(record, 0)), record[5]);
                    let addend = i64::from_le_bytes(record[8..16].try_into().unwrap());
                    let limit = match kind {
                        Kind::Abs64Text | Kind::Rel64Text => text,
                        _ => data,
                    };
                    let placed = match kind {
                        Kind::Abs64Text | Kind::Abs64Data | Kind::Rel64Text => {
                            !in_text && bias == 0
                        }
                        Kind::Rel32Data => in_text && kind.text(arch) && (4..=8).contains(&bias),
                        _ => in_text && kind.text(arch) && bias == 0 && site % 4 == 0,
                    };
                    let end = site + u64::from(kind.width()).max(u64::from(bias));
                    if !placed
                        || !block.contains(&site)
                        || record[6..8] != [0; 2]
                        || site < free
                        || end > section
                        || addend < 0
                        || addend as u64 > limit
                    {
                        return Err(error);
                    }
                    free = end;
                }
            }
        }

        let mut free = 0;
        let mut spans = self.parted(SectionId::Spans);
        let names = self.sections[SectionId::Names as usize];
        let mut names_at = 0;
        while let Some((part, live, padding)) = spans.next_part() {
            let names_part = self.word(14 + 6 * part) as usize;
            let used = self.word(15 + 6 * part) as usize;
            let own = &names[names_at..names_at + names_part];
            names_at += names_part;
            if !zeros(padding) || !zeros(&own[used..]) {
                return Err(Malformed::Spans);
            }
            let block = (part * BLOCK) as u64..((part + 1) * BLOCK) as u64;
            let mut from = 0;
            for record in live.chunks_exact(SPAN) {
                let (start, length) = (u64::from(u32_at(record, 0)), u64::from(u32_at(record, 4)));
                let to = u32_at(record, 8) as usize;
                if start < free || length == 0 || start + length > text || !block.contains(&start) {
                    return Err(Malformed::Spans);
                }
                if to < from || to > used || std::str::from_utf8(&own[from..to]).is_err() {
                    return Err(Malformed::Names);
                }
                free = start + length;
                from = to;
            }
            if from != used {
                return Err(Malformed::Names);
            }
        }

        for (id, part) in [(SectionId::Cfi, 6), (SectionId::Sites, 8)] {
            let count = self.word(part + 1) as usize;
            if !zeros(&self.sections[id as usize][count..]) {
                return Err(Malformed::Sections);
            }
        }
        if !zeros(&self.sections[SectionId::Entries as usize][ENTRY * self.word(5) as usize..]) {
            return Err(Malformed::Entries);
        }

        let entries = self.entry_table();
        let mut last = None;
        let starts: Vec<u32> = self.spans().map(|(span, _)| span.start).collect();
        let mut activation_descriptor = None;
        let mut factory_descriptor = None;
        let mut install_descriptor = None;
        let mut prepare_descriptor = None;
        for record in entries.chunks_exact(ENTRY) {
            let role = EntryRole::decode(u32_at(record, 76)).ok_or(Malformed::Entries)?;
            let entry = entry(record, role);
            let key = (role == EntryRole::LocalCallable, entry.identity);
            let starts = starts.binary_search(&entry.text).is_ok();
            // A descriptor is whole words of the data past the import slots.
            let descriptor = u64::from(entry.descriptor);
            let described = entry.descriptor == NO_DESCRIPTOR
                || (descriptor.is_multiple_of(8)
                    && descriptor >= SLOTS as u64
                    && descriptor + DESCRIPTOR as u64 <= data);
            if last >= Some(key)
                || !starts
                || !described
                || u32_at(record, 72) > 1
                || (matches!(
                    role,
                    EntryRole::LocalCallable
                        | EntryRole::Activation
                        | EntryRole::ServingFactory
                        | EntryRole::ClassInstall
                        | EntryRole::Prepare
                ) && entry.descriptor == NO_DESCRIPTOR)
            {
                return Err(Malformed::Entries);
            }
            match role {
                EntryRole::Activation => {
                    if activation_descriptor.replace(entry.descriptor).is_some() {
                        return Err(Malformed::Entries);
                    }
                }
                EntryRole::ServingFactory => {
                    if factory_descriptor.replace(entry.descriptor).is_some() {
                        return Err(Malformed::Entries);
                    }
                }
                EntryRole::Prepare => {
                    if prepare_descriptor.replace(entry.descriptor).is_some() {
                        return Err(Malformed::Entries);
                    }
                }
                EntryRole::ClassInstall => {
                    if install_descriptor.replace(entry.descriptor).is_some() {
                        return Err(Malformed::Entries);
                    }
                }
                EntryRole::LocalCallable
                    if entry.signature != ContentHash([0; 32]) || entry.waits =>
                {
                    return Err(Malformed::Entries);
                }
                _ => {}
            }
            last = Some(key);
        }

        let private = [
            activation_descriptor,
            factory_descriptor,
            install_descriptor,
            prepare_descriptor,
        ];
        if factory_descriptor.is_some() != install_descriptor.is_some()
            || factory_descriptor.is_some() != prepare_descriptor.is_some()
            || (factory_descriptor.is_some()
                && (activation_descriptor.is_none()
                    || activation_descriptor == factory_descriptor
                    || activation_descriptor == install_descriptor
                    || private[..3].contains(&prepare_descriptor)
                    || factory_descriptor == install_descriptor))
        {
            return Err(Malformed::Entries);
        }
        if activation_descriptor.is_some()
            && (self.entries().len() != private.into_iter().flatten().count()
                || self
                    .entry_records()
                    .any(|r| r.role.bindable() && private.contains(&Some(r.descriptor))))
        {
            return Err(Malformed::Entries);
        }

        if hirsel_core_layout::source_positions::validate_source_table(self.sites()).is_err() {
            return Err(Malformed::Sites);
        }

        let names: Vec<&str> = self.spans().map(|(_, name)| name).collect();
        for install in self
            .entries()
            .filter(|row| matches!(row.role, EntryRole::ClassInstall | EntryRole::Prepare))
        {
            let symbol = if install.role == EntryRole::Prepare {
                crate::PREPARE
            } else {
                crate::CLASS_INSTALL
            };
            let at = starts
                .binary_search(&install.text)
                .map_err(|_| Malformed::Entries)?;
            if names[at] != symbol
                || self
                    .descriptor(&install)?
                    .and_then(|d| d.revision)
                    .is_none()
                || !self.data_fixups().any(|fixup| {
                    fixup.site == install.descriptor
                        && fixup.kind == Kind::Rel64Text
                        && fixup.addend == i64::from(install.text)
                })
                || self
                    .entry_records()
                    .any(|row| row.role != install.role && row.text == install.text)
            {
                return Err(Malformed::Entries);
            }
        }
        self.binding_candidates()?;
        Ok(())
    }

    pub fn text(&self) -> &'a [u8] {
        self.sections[0]
    }
    /// The data image, import slots first.
    pub fn data(&self) -> &'a [u8] {
        self.sections[1]
    }
    /// The range of the data image past its import slots: the literals, descriptors
    /// and pointer words a loaded value may point into.
    pub fn literals(&self) -> std::ops::Range<usize> {
        SLOTS..self.sections[1].len()
    }
    /// The rows the code imports, ascending. Row `r`'s slot is the data word at `8 * r`.
    pub fn imports(&self) -> impl ExactSizeIterator<Item = u32> + 'a {
        self.sections[2][..IMPORT * self.word(3) as usize]
            .chunks_exact(IMPORT)
            .map(|record| u32_at(record, 0))
    }
    /// Text fixups by site.
    pub fn text_fixups(&self) -> impl ExactSizeIterator<Item = Fixup> + 'a {
        self.parted(SectionId::TextFixups).map(fixup)
    }
    /// Data fixups by site.
    pub fn data_fixups(&self) -> impl ExactSizeIterator<Item = Fixup> + 'a {
        self.parted(SectionId::DataFixups).map(fixup)
    }
    /// The data fixups of the partitions that `range` of the data band touches.
    pub(crate) fn data_fixups_near(
        &self,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = Fixup> + 'a {
        let first = range.start.saturating_sub(8) / BLOCK;
        let last = range.end / BLOCK;
        let mut parted = self.parted(SectionId::DataFixups);
        std::iter::from_fn(move || parted.next_part())
            .filter(move |(part, _, _)| (first..=last).contains(part))
            .flat_map(|(_, live, _)| live.chunks_exact(FIXUP).map(fixup))
    }
    fn entry_table(&self) -> &'a [u8] {
        &self.sections[5][..ENTRY * self.word(5) as usize]
    }
    fn export_table(&self) -> &'a [[u8; ENTRY]] {
        let records = self.entry_table().as_chunks::<ENTRY>().0;
        let end = records.partition_point(|r| u32_at(r, 76) != EntryRole::LocalCallable as u32);
        &records[..end]
    }

    /// Requested roots in identity order.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry> + 'a {
        self.export_table().iter().map(|r| checked_entry(r))
    }

    /// All PACK-14 records, including descriptors bound only within this image.
    pub fn entry_records(&self) -> impl ExactSizeIterator<Item = Entry> + 'a {
        self.entry_table().chunks_exact(ENTRY).map(checked_entry)
    }
    /// The entry with this identity, by binary search.
    pub fn entry(&self, identity: &ContentHash) -> Option<Entry> {
        let table = self.export_table();
        let (mut low, mut high) = (0, table.len());
        while low < high {
            let middle = (low + high) / 2;
            let record = &table[middle];
            match record[..32].cmp(&identity.0[..]) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Some(checked_entry(record)),
            }
        }
        None
    }
    /// Each function span by start, with its name.
    pub fn spans(&self) -> impl ExactSizeIterator<Item = (Span, &'a str)> + 'a {
        let names = self.sections[SectionId::Names as usize];
        let geometry = self.geometry;
        let (mut names_at, mut next_part) = (0, 0);
        let mut from = 0;
        let mut current = usize::MAX;
        self.parted(SectionId::Spans)
            .with_part()
            .map(move |(part, record)| {
                if part != current {
                    while next_part < part {
                        names_at += u32_at(geometry, 4 * (14 + 6 * next_part)) as usize;
                        next_part += 1;
                    }
                    current = part;
                    from = 0;
                }
                let to = u32_at(record, 8) as usize;
                let name = std::str::from_utf8(&names[names_at + from..names_at + to])
                    .expect("checked by parse");
                from = to;
                (
                    Span {
                        start: u32_at(record, 0),
                        length: u32_at(record, 4),
                    },
                    name,
                )
            })
    }
    pub fn cfi(&self) -> &'a [u8] {
        &self.sections[8][..self.word(7) as usize]
    }
    pub fn sites(&self) -> &'a [u8] {
        &self.sections[9][..self.word(9) as usize]
    }
}

/// The live records of a partitioned section.
#[derive(Clone)]
struct Parted<'a> {
    geometry: &'a [u8],
    bytes: &'a [u8],
    base: usize,
    stride: usize,
    parts: usize,
    record: usize,
    part: usize,
    index: usize,
    /// The current partition's offset in `bytes`.
    start: usize,
    left: usize,
}

impl<'a> Parted<'a> {
    fn part_words(&self, part: usize) -> (usize, usize) {
        let at = 4 * (self.base + self.stride * part);
        (
            u32_at(self.geometry, at) as usize,
            u32_at(self.geometry, at + 4) as usize,
        )
    }

    /// The next whole partition: its index, live records and padding.
    fn next_part(&mut self) -> Option<(usize, &'a [u8], &'a [u8])> {
        if self.part >= self.parts {
            return None;
        }
        let (cap, count) = self.part_words(self.part);
        let region = &self.bytes[self.start..self.start + self.record * cap];
        let part = self.part;
        self.part += 1;
        self.start += self.record * cap;
        self.index = 0;
        self.left -= count;
        let (live, padding) = region.split_at(self.record * count);
        Some((part, live, padding))
    }

    /// Each live record with its partition.
    fn with_part(self) -> impl ExactSizeIterator<Item = (usize, &'a [u8])> + 'a {
        WithPart(self)
    }
}

struct WithPart<'a>(Parted<'a>);

impl<'a> Iterator for WithPart<'a> {
    type Item = (usize, &'a [u8]);
    fn next(&mut self) -> Option<Self::Item> {
        let parted = &mut self.0;
        while parted.part < parted.parts {
            let (cap, count) = parted.part_words(parted.part);
            if parted.index < count {
                let at = parted.start + parted.record * parted.index;
                parted.index += 1;
                parted.left -= 1;
                return Some((parted.part, &parted.bytes[at..at + parted.record]));
            }
            parted.start += parted.record * cap;
            parted.part += 1;
            parted.index = 0;
        }
        None
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.0.left, Some(self.0.left))
    }
}

impl ExactSizeIterator for WithPart<'_> {}

impl<'a> Iterator for Parted<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<&'a [u8]> {
        while self.part < self.parts {
            let (cap, count) = self.part_words(self.part);
            if self.index < count {
                let at = self.start + self.record * self.index;
                self.index += 1;
                self.left -= 1;
                return Some(&self.bytes[at..at + self.record]);
            }
            self.start += self.record * cap;
            self.part += 1;
            self.index = 0;
        }
        None
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for Parted<'_> {}

fn fixup(record: &[u8]) -> Fixup {
    Fixup {
        site: u32_at(record, 0),
        kind: Kind::of(record[4]).expect("checked by parse"),
        bias: record[5],
        addend: i64::from_le_bytes(record[8..16].try_into().unwrap()),
    }
}

fn checked_entry(record: &[u8]) -> Entry {
    entry(
        record,
        EntryRole::decode(u32_at(record, 76)).expect("validated role"),
    )
}

fn entry(record: &[u8], role: EntryRole) -> Entry {
    Entry {
        role,
        identity: hash_at(record, 0),
        signature: hash_at(record, 32),
        text: u32_at(record, 64),
        descriptor: u32_at(record, 68),
        waits: u32_at(record, 72) == 1,
    }
}
