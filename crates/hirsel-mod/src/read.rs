use crate::{
    AdmissionMode, BLOCK, Backend, DEFAULT_ADMISSION_MODE, DESCRIPTOR, Density, ENTRY, Entry,
    EntryRole, FIXUP, Fixup, Geometry, HEADER, Header, IMPORT, Kind, MAGIC, NO_DESCRIPTOR, POLICY,
    ROWS, SECTIONS, SLOTS, SPAN, SectionId, Span,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Malformed {
    Magic,
    Header,
    Geometry,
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

#[derive(Clone, Copy, Debug)]
pub struct Module<'a> {
    pub header: Header,
    geometry: &'a [u8],
    table: &'a [u8],
    sections: [&'a [u8]; SECTIONS],
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn hash_at(bytes: &[u8], at: usize) -> ContentHash {
    ContentHash(bytes[at..at + 32].try_into().unwrap())
}

impl Header {
    /// Enforce new-admission rules on a decoded header: reject retired backends
    /// and mismatched backend/density pairs.
    pub fn check_new_admission(&self) -> Result<(), Malformed> {
        if self.backend.is_retired() || !self.backend.admits_density(self.density) {
            return Err(Malformed::Header);
        }
        Ok(())
    }

    /// The checked header at the front of `bytes`, which need hold only its
    /// [`HEADER`] bytes. Nothing past the header is checked, so a reader that
    /// trusts the body still goes through [`Module::parse`] and the digest.
    pub fn read(bytes: &[u8]) -> Result<Self, Malformed> {
        Self::read_with_mode(bytes, DEFAULT_ADMISSION_MODE)
    }

    /// Read a header for independent historical receipt / recorded-generation
    /// decoding, preserving retired byte 0 (`Cranelift`) under its original identity.
    pub fn read_historical(bytes: &[u8]) -> Result<Self, Malformed> {
        Self::read_with_mode(bytes, AdmissionMode::Historical)
    }

    /// Read a header for new native admission, refusing retired byte 0 (`Cranelift`).
    pub fn read_for_new_admission(bytes: &[u8]) -> Result<Self, Malformed> {
        Self::read_with_mode(bytes, AdmissionMode::NewAdmission)
    }

    pub fn read_with_mode(bytes: &[u8], mode: AdmissionMode) -> Result<Self, Malformed> {
        if bytes.len() < HEADER {
            return Err(Malformed::Header);
        }
        if bytes[..8] != MAGIC {
            return Err(Malformed::Magic);
        }
        let target = *Target::ALL
            .get(u32_at(bytes, 8) as usize)
            .ok_or(Malformed::Header)?;
        let backend = Backend::of(bytes[12]).ok_or(Malformed::Header)?;
        let density = Density::of(bytes[13]).ok_or(Malformed::Header)?;
        if !backend.admits_density(density) {
            return Err(Malformed::Header);
        }
        if mode == AdmissionMode::NewAdmission && backend.is_retired() {
            return Err(Malformed::Header);
        }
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
    pub fn private_runner_import(&self) -> Option<u32> {
        self.imports().find(|&row| crate::private_runner_row(row))
    }

    /// The module's structure: the head, the geometry and every section's
    /// records. The block table is checked by [`crate::digest`], which a reader
    /// that trusts the bytes compares with the digest it expects.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Malformed> {
        Self::parse_with_delta_and_mode(bytes, None, DEFAULT_ADMISSION_MODE)
    }

    /// Parse a historical receipt or recorded-generation module, preserving
    /// retired byte 0 (`Cranelift`) under its original identity.
    pub fn parse_historical(bytes: &'a [u8]) -> Result<Self, Malformed> {
        Self::parse_with_delta_and_mode(bytes, None, AdmissionMode::Historical)
    }

    /// Parse a module for new native admission, refusing retired byte 0 (`Cranelift`).
    pub fn parse_for_new_admission(bytes: &'a [u8]) -> Result<Self, Malformed> {
        Self::parse_with_delta_and_mode(bytes, None, AdmissionMode::NewAdmission)
    }

    pub fn parse_with_mode(bytes: &'a [u8], mode: AdmissionMode) -> Result<Self, Malformed> {
        Self::parse_with_delta_and_mode(bytes, None, mode)
    }

    /// Structural parse over a file assembled from an already-validated base with
    /// identical geometry (`delta` names every changed block). Clean partitioned
    /// sections (`TextFixups`, `DataFixups`, `Spans`, `Names`) whose blocks are
    /// unchanged are not re-scanned; every other check runs in full.
    pub fn parse_incremental(
        bytes: &'a [u8],
        delta: &crate::assemble::VerifiedDelta,
    ) -> Result<Self, Malformed> {
        Self::parse_with_delta_and_mode(bytes, Some(delta), DEFAULT_ADMISSION_MODE)
    }

    fn parse_with_delta_and_mode(
        bytes: &'a [u8],
        delta: Option<&crate::assemble::VerifiedDelta>,
        mode: AdmissionMode,
    ) -> Result<Self, Malformed> {
        let header = Header::read_with_mode(bytes, mode)?;
        let (geometry_len, _) = crate::geometry::front_lengths(bytes);
        let front = bytes
            .get(..HEADER.saturating_add(geometry_len))
            .ok_or(Malformed::Geometry)?;
        let (_, file) = crate::geometry::read_front_with_mode(front, mode)?;
        if bytes.len() != file.len {
            return Err(Malformed::Sections);
        }
        let table_end = file.front + 32 * file.blocks;
        if !crate::geometry::is_all_zero(&bytes[table_end..file.sections[0].0]) {
            return Err(Malformed::Sections);
        }
        let mut sections = [&bytes[..0]; SECTIONS];
        for (section, &(offset, len)) in sections.iter_mut().zip(&file.sections) {
            let padded = (offset + len).next_multiple_of(8);
            if !crate::geometry::is_all_zero(&bytes[offset + len..padded]) {
                return Err(Malformed::Sections);
            }
            *section = &bytes[offset..offset + len];
        }
        let module = Self {
            header,
            geometry: &bytes[HEADER..file.front],
            table: &bytes[file.front..table_end],
            sections,
        };
        module.check(delta)?;
        Ok(module)
    }

    fn word(&self, index: usize) -> u32 {
        u32_at(self.geometry, 4 * index)
    }

    fn parted(&self, id: SectionId) -> Parted<'a> {
        let geometry = self.geometry();
        let layout = geometry.part_layout(id);
        let counts = geometry.parts(id);
        let parts: Vec<(usize, usize)> = layout
            .parts
            .into_iter()
            .zip(counts)
            .map(|((off, _), part)| (off, part.count as usize))
            .collect();
        let left = parts.iter().map(|&(_, count)| count).sum();
        Parted {
            bytes: self.sections[id as usize],
            parts,
            record: id.record(),
            part: 0,
            index: 0,
            left,
        }
    }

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

    pub fn geometry(&self) -> Geometry {
        Geometry::decode(self.header.density, self.geometry).expect("checked by parse")
    }

    fn find_span_name(
        &self,
        geometry: &Geometry,
        span_layout: &crate::geometry::PartLayout,
        name_layout: &crate::geometry::PartLayout,
        text_offset: u32,
    ) -> Option<&'a str> {
        let part = text_offset as usize / BLOCK;
        let &(sp_off, _) = span_layout.parts.get(part)?;
        let sp_count = geometry.spans.get(part)?.count as usize;
        let live = &self.sections[SectionId::Spans as usize][sp_off..sp_off + sp_count * SPAN];
        let records = live.as_chunks::<SPAN>().0;
        let idx = records
            .binary_search_by_key(&text_offset, |r| u32_at(r, 0))
            .ok()?;
        let from = if idx == 0 {
            0
        } else {
            u32_at(&records[idx - 1], 8) as usize
        };
        let to = u32_at(&records[idx], 8) as usize;
        let nm_off = name_layout.parts[part].0;
        std::str::from_utf8(&self.sections[SectionId::Names as usize][nm_off + from..nm_off + to])
            .ok()
    }

    fn check(&self, delta: Option<&crate::assemble::VerifiedDelta>) -> Result<(), Malformed> {
        let (text, data) = (self.text().len() as u64, self.data().len() as u64);
        let arch = self.header.target.arch();

        let geometry = self.geometry();
        let zeros = crate::geometry::is_all_zero;
        let dirty_blocks_for = |id: SectionId| -> Option<Vec<u32>> {
            let delta = delta?;
            let mut blocks: Vec<u32> = delta
                .changed_blocks
                .iter()
                .filter_map(|&(sec, idx)| (sec == id).then_some(idx))
                .collect();
            blocks.sort_unstable();
            blocks.dedup();
            Some(blocks)
        };
        let check_parted_zeros = |id: SectionId, layout: &[(usize, usize)]| -> bool {
            let section = self.sections[id as usize];
            let counts = geometry.parts(id);
            let record = id.record();
            let mut live: Vec<(usize, usize)> = layout
                .iter()
                .zip(counts)
                .map(|(&(off, _), part)| (off, part.count as usize * record))
                .collect();
            live.sort_unstable();
            let mut cursor = 0usize;
            for (off, len) in live {
                if off < cursor || off + len > section.len() || !zeros(&section[cursor..off]) {
                    return false;
                }
                cursor = off + len;
            }
            zeros(&section[cursor..])
        };
        let check_parted_zeros_dirty =
            |id: SectionId, layout: &[(usize, usize)], dirty: &[u32]| -> bool {
                let section = self.sections[id as usize];
                let counts = geometry.parts(id);
                let record = id.record();
                let mut live: Vec<(usize, usize)> = layout
                    .iter()
                    .zip(counts)
                    .map(|(&(off, _), part)| (off, part.count as usize * record))
                    .collect();
                live.sort_unstable();
                let mut cursor = 0usize;
                for (off, len) in live {
                    if off < cursor || off + len > section.len() {
                        return false;
                    }
                    if off > cursor {
                        for &b in dirty {
                            let b_lo = b as usize * BLOCK;
                            let b_hi = (b_lo + BLOCK).min(section.len());
                            let lo = cursor.max(b_lo);
                            let hi = off.min(b_hi);
                            if lo < hi && !zeros(&section[lo..hi]) {
                                return false;
                            }
                        }
                    }
                    cursor = off + len;
                }
                if cursor < section.len() {
                    for &b in dirty {
                        let b_lo = b as usize * BLOCK;
                        let b_hi = (b_lo + BLOCK).min(section.len());
                        let lo = cursor.max(b_lo);
                        let hi = section.len().min(b_hi);
                        if lo < hi && !zeros(&section[lo..hi]) {
                            return false;
                        }
                    }
                }
                true
            };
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
            let dirty = dirty_blocks_for(id);
            if matches!(dirty.as_deref(), Some([])) {
                continue;
            }
            let layout = geometry.part_layout(id);
            let zeros_ok = match dirty.as_deref() {
                Some(dirty) => check_parted_zeros_dirty(id, &layout.parts, dirty),
                None => check_parted_zeros(id, &layout.parts),
            };
            if !zeros_ok {
                return Err(error);
            }
            let section = if in_text { text } else { data };
            let bytes = self.sections[id as usize];
            let counts = geometry.parts(id);
            let check_part = |part: usize, mut free: u64| -> Result<u64, Malformed> {
                let (off, _) = layout.parts[part];
                let desc = counts[part];
                let live = &bytes[off..off + desc.count as usize * FIXUP];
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
                Ok(free)
            };
            if let Some(dirty) = dirty {
                let mut parts_to_check = Vec::new();
                for (part, &(off, slot)) in layout.parts.iter().enumerate() {
                    if slot == 0 {
                        continue;
                    }
                    let first_b = (off / BLOCK) as u32;
                    let last_b = ((off + slot - 1) / BLOCK) as u32;
                    if dirty.iter().any(|&b| b >= first_b && b <= last_b) {
                        parts_to_check.push(part);
                        if part + 1 < layout.parts.len() {
                            parts_to_check.push(part + 1);
                        }
                    }
                }
                parts_to_check.sort_unstable();
                parts_to_check.dedup();
                for part in parts_to_check {
                    let mut free = if in_text { 0 } else { SLOTS as u64 };
                    for prev in (0..part).rev() {
                        let c = counts[prev].count as usize;
                        if c != 0 {
                            let off = layout.parts[prev].0 + (c - 1) * FIXUP;
                            let rec = &bytes[off..off + FIXUP];
                            let kind = Kind::of(rec[4]).ok_or(error)?;
                            let (site, bias) = (u64::from(u32_at(rec, 0)), rec[5]);
                            free = site + u64::from(kind.width()).max(u64::from(bias));
                            break;
                        }
                    }
                    check_part(part, free)?;
                }
            } else {
                let mut free = if in_text { 0 } else { SLOTS as u64 };
                for part in 0..layout.parts.len() {
                    free = check_part(part, free)?;
                }
            }
        }

        let span_layout = geometry.part_layout(SectionId::Spans);
        let name_layout = geometry.part_layout(SectionId::Names);
        let spans_clean = matches!(dirty_blocks_for(SectionId::Spans).as_deref(), Some([]))
            && matches!(dirty_blocks_for(SectionId::Names).as_deref(), Some([]));
        if !spans_clean {
            if !check_parted_zeros(SectionId::Spans, &span_layout.parts)
                || !check_parted_zeros(SectionId::Names, &name_layout.parts)
            {
                return Err(Malformed::Spans);
            }
            let mut free = 0;
            let span_bytes = self.sections[SectionId::Spans as usize];
            let names = self.sections[SectionId::Names as usize];
            for (part, ((&(sp_off, _), sp_desc), (&(nm_off, _), nm_desc))) in span_layout
                .parts
                .iter()
                .zip(&geometry.spans)
                .zip(name_layout.parts.iter().zip(&geometry.names))
                .enumerate()
            {
                let live = &span_bytes[sp_off..sp_off + sp_desc.count as usize * SPAN];
                let used = nm_desc.count as usize;
                let own = &names[nm_off..nm_off + used];
                let block = (part * BLOCK) as u64..((part + 1) * BLOCK) as u64;
                let mut from = 0;
                for record in live.chunks_exact(SPAN) {
                    let (start, length) =
                        (u64::from(u32_at(record, 0)), u64::from(u32_at(record, 4)));
                    let to = u32_at(record, 8) as usize;
                    if start < free
                        || length == 0
                        || start + length > text
                        || !block.contains(&start)
                    {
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
        let mut activation_descriptor = None;
        let mut factory_descriptor = None;
        let mut install_descriptor = None;
        let mut prepare_descriptor = None;
        for record in entries.chunks_exact(ENTRY) {
            let role = EntryRole::decode(u32_at(record, 76)).ok_or(Malformed::Entries)?;
            let entry = entry(record, role);
            let key = (role == EntryRole::LocalCallable, entry.identity);
            let starts = self
                .find_span_name(&geometry, &span_layout, &name_layout, entry.text)
                .is_some();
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

        for install in self
            .entries()
            .filter(|row| matches!(row.role, EntryRole::ClassInstall | EntryRole::Prepare))
        {
            let symbol = if install.role == EntryRole::Prepare {
                crate::PREPARE
            } else {
                crate::CLASS_INSTALL
            };
            let name = self
                .find_span_name(&geometry, &span_layout, &name_layout, install.text)
                .ok_or(Malformed::Entries)?;
            if name != symbol
                || self
                    .descriptor(&install)?
                    .and_then(|d| d.revision)
                    .is_none()
                || !self
                    .data_fixups_near(install.descriptor as usize..install.descriptor as usize + 8)
                    .any(|fixup| {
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
    pub fn text_fixups(&self) -> impl ExactSizeIterator<Item = Fixup> + 'a {
        self.parted(SectionId::TextFixups).map(fixup)
    }
    pub fn data_fixups(&self) -> impl ExactSizeIterator<Item = Fixup> + 'a {
        self.parted(SectionId::DataFixups).map(fixup)
    }
    pub(crate) fn data_fixups_near(
        &self,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = Fixup> + 'a {
        let first = range.start.saturating_sub(8) / BLOCK;
        let last = range.end / BLOCK;
        let geometry = self.geometry();
        let layout = geometry.part_layout(SectionId::DataFixups);
        let counts = geometry.parts(SectionId::DataFixups);
        let bytes = self.sections[SectionId::DataFixups as usize];
        let slices: Vec<&'a [u8]> = layout
            .parts
            .into_iter()
            .zip(counts)
            .enumerate()
            .filter(|(part, _)| (first..=last).contains(part))
            .map(|(_, ((off, _), desc))| &bytes[off..off + desc.count as usize * FIXUP])
            .collect();
        slices
            .into_iter()
            .flat_map(|live| live.chunks_exact(FIXUP).map(fixup))
    }
    fn entry_table(&self) -> &'a [u8] {
        &self.sections[5][..ENTRY * self.word(5) as usize]
    }
    fn export_table(&self) -> &'a [[u8; ENTRY]] {
        let records = self.entry_table().as_chunks::<ENTRY>().0;
        let end = records.partition_point(|r| u32_at(r, 76) != EntryRole::LocalCallable as u32);
        &records[..end]
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry> + 'a {
        self.export_table().iter().map(|r| checked_entry(r))
    }

    pub fn entry_records(&self) -> impl ExactSizeIterator<Item = Entry> + 'a {
        self.entry_table().chunks_exact(ENTRY).map(checked_entry)
    }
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
    pub fn spans(&self) -> impl ExactSizeIterator<Item = (Span, &'a str)> + 'a {
        let names = self.sections[SectionId::Names as usize];
        let name_offsets: Vec<usize> = self
            .geometry()
            .part_layout(SectionId::Names)
            .parts
            .into_iter()
            .map(|(off, _)| off)
            .collect();
        let mut from = 0;
        let mut current = usize::MAX;
        self.parted(SectionId::Spans)
            .with_part()
            .map(move |(part, record)| {
                if part != current {
                    current = part;
                    from = 0;
                }
                let names_at = name_offsets[part];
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

#[derive(Clone)]
struct Parted<'a> {
    bytes: &'a [u8],
    parts: Vec<(usize, usize)>,
    record: usize,
    part: usize,
    index: usize,
    left: usize,
}

impl<'a> Parted<'a> {
    fn with_part(self) -> impl ExactSizeIterator<Item = (usize, &'a [u8])> + 'a {
        WithPart(self)
    }
}

struct WithPart<'a>(Parted<'a>);

impl<'a> Iterator for WithPart<'a> {
    type Item = (usize, &'a [u8]);
    fn next(&mut self) -> Option<Self::Item> {
        let parted = &mut self.0;
        while parted.part < parted.parts.len() {
            let (start, count) = parted.parts[parted.part];
            if parted.index < count {
                let at = start + parted.record * parted.index;
                parted.index += 1;
                parted.left -= 1;
                return Some((parted.part, &parted.bytes[at..at + parted.record]));
            }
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
        while self.part < self.parts.len() {
            let (start, count) = self.parts[self.part];
            if self.index < count {
                let at = start + self.record * self.index;
                self.index += 1;
                self.left -= 1;
                return Some(&self.bytes[at..at + self.record]);
            }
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
