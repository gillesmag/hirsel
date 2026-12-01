//! The link of a `.hirsel-mod` (PACK-2): a release's relocatable objects become one
//! pointer-free image. It runs in the `Compiler` worker; a pack host only applies the
//! image's closed fixups.
//!
//! Sections reached from the roots are laid out in two bands. Every call and branch
//! inside the image is resolved here. A reference to an import goes through the import's
//! slot at the start of `data`; a reference the code makes through a global-offset
//! entry goes through a pointer slot after them, or, where the instruction can take the
//! address directly, straight to its target.
use hirsel_core_ids::ContentHash;
use hirsel_core_layout::{Arch, ObjectFormat};
use hirsel_mod::{Class, Entry, Fixup, Header, Image, Import, Kind, NO_DESCRIPTOR, ROWS, Span};
use object::elf;
use object::{
    Object, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget, SectionFlags,
    SymbolIndex, SymbolSection,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
mod member;
pub use member::LinkMember;
use member::Section;
mod layout;
pub use layout::Layout;

#[cfg(test)]
mod tests;

/// An entry the image exports: optional explicit entry identity (else derived from
/// `symbol`), its exported function symbol, optional PROG-9 descriptor symbol, the
/// PACK-14 `hirsel.pack-export.v1` signature digest, and whether it waits.
pub struct Root<'a> {
    pub role: hirsel_mod::EntryRole,
    pub identity: Option<ContentHash>,
    pub symbol: &'a str,
    pub descriptor: Option<&'a str>,
    pub signature: ContentHash,
    pub waits: bool,
}

/// The closed adapters a Place's instances define for its binding table, named
/// by the code identity of each one's local callable descriptor.
#[derive(Default)]
pub struct Binding {
    /// One row per closed adapter; its text offset is filled at link.
    pub candidates: Vec<hirsel_mod::BindingCandidate>,
    /// The table's `fact`, `key` and `release` adapters.
    pub accessors: [Option<ContentHash>; 3],
    pub schema: Option<ContentHash>,
    /// The table's size and alignment.
    pub table: (u32, u32),
    pub table_type: Option<ContentHash>,
    /// Private transfer referenced by the serving factory. The three hashes
    /// identify its descriptor, its registered table type and its result type.
    pub handoff: Option<(ContentHash, ContentHash, ContentHash)>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Band {
    Text,
    Data,
}

/// A section of one object: `(object, section)`.
type Part = (usize, usize);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Target {
    /// An import row.
    Row(u32),
    /// An offset in a section the image holds.
    Place(Part, u64),
    Absolute(u64),
}

struct Link<'a> {
    objects: &'a [Arc<LinkMember>],
    /// The definition every global name resolves to.
    globals: BTreeMap<&'a [u8], (usize, SymbolIndex)>,
    at: Placement,
}

/// Where a link put its kept sections and slots. A retained layout keeps it to
/// relocate a replaced section again without resolving a symbol.
#[derive(Default)]
struct Placement {
    bands: BTreeMap<Part, Band>,
    /// Where each kept section starts in its band.
    starts: BTreeMap<Part, u64>,
    rows: BTreeMap<u32, u32>,
    pointers: BTreeMap<Target, u32>,
    /// The text offset of each runtime row's indirect-jump stub.
    row_stubs: BTreeMap<u32, u64>,
}

/// One resolved relocation of a kept section.
#[derive(Clone, Copy)]
struct Reference {
    part: Part,
    site: u64,
    kind: Use,
    target: Target,
    addend: i64,
    subtract: Option<Target>,
    takes_address: bool,
}

/// The relocations of one section and the fixups they produced, as ranges of
/// the link's reference and fixup sequences.
struct Applied {
    references: std::ops::Range<usize>,
    text_fixups: std::ops::Range<usize>,
    data_fixups: std::ops::Range<usize>,
}

/// The relocated bands and their fixups.
struct Bands<'a> {
    text: &'a mut [u8],
    data: &'a mut [u8],
    text_fixups: &'a mut Vec<Fixup>,
    data_fixups: &'a mut Vec<Fixup>,
    text_align: &'a mut u64,
}

fn refuse<T>(reason: impl std::fmt::Display) -> Result<T, String> {
    Err(reason.to_string())
}

mod relocation;
use relocation::Use;

impl<'a> Link<'a> {
    /// What `symbol` of `object` names, with `addend` applied to a place.
    fn resolve(&self, object: usize, symbol: SymbolIndex, addend: i64) -> Result<Target, String> {
        let file = &self.objects[object];
        let mut found = file.symbol(symbol)?;
        let mut home = object;
        if found.global || found.undefined {
            let name = &*found.name;
            match self.globals.get(name) {
                Some(&(other, index)) => {
                    home = other;
                    found = self.objects[other].symbol(index)?;
                }
                None => {
                    let name = String::from_utf8_lossy(name);
                    let Some(row) = hirsel_mod::row(&name) else {
                        return refuse(format_args!("import {name} is not in the row table"));
                    };
                    let class = ROWS[row as usize].1;
                    if matches!(class, Class::Foreign | Class::Exec) {
                        return refuse(format_args!("the release reaches {name}"));
                    }
                    if addend != 0 {
                        return refuse(format_args!("an offset into import {name}"));
                    }
                    return Ok(Target::Row(row));
                }
            }
        }
        match found.home {
            SymbolSection::Absolute => {
                Ok(Target::Absolute(found.address.wrapping_add_signed(addend)))
            }
            SymbolSection::Section(section) => {
                let offset = found.address.checked_add_signed(addend);
                match offset {
                    Some(offset) => Ok(Target::Place((home, section.0), offset)),
                    None => refuse("a relocation before its section"),
                }
            }
            other => refuse(format_args!("a symbol in {other:?}")),
        }
    }
}

impl Placement {
    fn place(&self, target: Target) -> Result<(Band, u64), String> {
        let Target::Place(part, offset) = target else {
            unreachable!("only a place has an offset")
        };
        match (self.bands.get(&part), self.starts.get(&part)) {
            (Some(&band), Some(&start)) => Ok((band, start + offset)),
            _ => refuse("a reference into a section the image does not hold"),
        }
    }

    /// The data offset of the slot a pointer load of `target` reads.
    fn slot(&self, target: Target) -> u64 {
        match target {
            Target::Row(row) => 8 * u64::from(self.rows[&row]),
            _ => 8 * (self.rows.len() as u64 + u64::from(self.pointers[&target])),
        }
    }

    /// Write one resolved relocation into the bands.
    fn apply(
        &self,
        arch: Arch,
        objects: &[Arc<LinkMember>],
        slots: u64,
        reference: &Reference,
        out: &mut Bands<'_>,
    ) -> Result<(), String> {
        let Reference {
            part,
            site,
            kind,
            target,
            addend,
            subtract,
            takes_address,
        } = *reference;
        let band = self.bands[&part];
        let at = self.starts[&part] + site;
        let field = match band {
            Band::Text => at as usize,
            Band::Data => (at - slots) as usize,
        };
        match kind {
            Use::Word | Use::Distance => {
                let base = if kind == Use::Distance {
                    Some(Target::Place(part, site))
                } else {
                    subtract
                };
                relocation::write_word(
                    self,
                    target,
                    base,
                    addend,
                    at,
                    &mut out.data[field..field + 8],
                    out.data_fixups,
                )?;
            }
            Use::Direct(kind) => {
                let (to, offset) = self.place(target)?;
                match to {
                    Band::Data => out.text_fixups.push(Fixup {
                        site: offset32(at, "text")?,
                        kind,
                        bias: 0,
                        addend: data_target(
                            offset,
                            addend,
                            0,
                            slots + out.data.len() as u64,
                            "AArch64 local-data",
                        )?,
                    }),
                    Band::Text => {
                        // With T on a 4 KiB boundary, ADRP page differences and
                        // low-12 fields inside text are independent of T.
                        *out.text_align = (*out.text_align).max(4096);
                        let target = offset
                            .checked_add_signed(addend)
                            .filter(|&n| n <= out.text.len() as u64)
                            .ok_or("AArch64 local address outside text")?;
                        let word: &mut [u8; 4] =
                            (&mut out.text[field..field + 4]).try_into().unwrap();
                        *word = kind
                            .patch_aarch64(u32::from_le_bytes(*word), at, target)
                            .ok_or("invalid AArch64 local-text instruction or address")?
                            .to_le_bytes();
                    }
                }
            }
            Use::Branch => {
                let (to, offset) = match target {
                    Target::Row(row) => (Band::Text, self.row_stubs[&row]),
                    other => self.place(other)?,
                };
                match (to, arch) {
                    (Band::Data, Arch::X86_64) => {
                        // x86-64 PIC `R_X86_64_PC32` addressing local data (`[rip + disp32]`).
                        // `S + A - P = (D + offset + addend + bias) - (T + at + bias)`.
                        let fields = objects[part.0].section(part.1)?.rip_fields()?;
                        let bias = *fields
                            .get(&site)
                            .ok_or("PC32 is not a RIP-relative displacement")?;
                        out.text_fixups.push(Fixup {
                            site: offset32(at, "text")?,
                            kind: Kind::Rel32Data,
                            bias,
                            addend: data_target(
                                offset,
                                addend,
                                bias,
                                slots + out.data.len() as u64,
                                "PC32",
                            )?,
                        });
                        return Ok(());
                    }
                    (Band::Data, Arch::Aarch64) => return refuse("a branch into data"),
                    (Band::Text, Arch::X86_64) => {
                        let distance = i128::from(offset) + i128::from(addend) - i128::from(at);
                        let Ok(value) = i32::try_from(distance) else {
                            return refuse("a branch farther than 2 GiB");
                        };
                        out.text[field..field + 4].copy_from_slice(&value.to_le_bytes());
                    }
                    (Band::Text, Arch::Aarch64) => {
                        let distance = i128::from(offset) + i128::from(addend) - i128::from(at);
                        if distance % 4 != 0 || !(-(1 << 27)..1 << 27).contains(&distance) {
                            return refuse("a branch farther than 128 MiB");
                        }
                        let word =
                            u32::from_le_bytes(out.text[field..field + 4].try_into().unwrap());
                        let word = word & 0xfc00_0000 | (distance >> 2) as u32 & 0x03ff_ffff;
                        out.text[field..field + 4].copy_from_slice(&word.to_le_bytes());
                    }
                }
            }
            Use::Pointer | Use::PointerLow => {
                let fixed = offset32(at, "text")?;
                let x86 = match arch {
                    Arch::X86_64 => true,
                    Arch::Aarch64 => false,
                };
                let bias = match u8::try_from(-i128::from(addend)) {
                    Ok(bias) if x86 && (4..=8).contains(&bias) => bias,
                    Ok(0) if !x86 => 0,
                    _ => return refuse("a pointer load's addend"),
                };
                if takes_address {
                    let (to, offset) = self.place(target)?;
                    out.text[field - 2] = 0x8d;
                    match to {
                        Band::Text => {
                            let distance = offset as i64 - (at as i64 + i64::from(bias));
                            let Ok(value) = i32::try_from(distance) else {
                                return refuse("code farther than 2 GiB");
                            };
                            out.text[field..field + 4].copy_from_slice(&value.to_le_bytes());
                        }
                        Band::Data => out.text_fixups.push(Fixup {
                            site: fixed,
                            kind: Kind::Rel32Data,
                            bias,
                            addend: offset as i64,
                        }),
                    }
                } else {
                    out.text_fixups.push(Fixup {
                        site: fixed,
                        kind: match (x86, kind) {
                            (true, _) => Kind::Rel32Data,
                            (false, Use::Pointer) => Kind::PageData,
                            (false, _) => Kind::Low12LoadData,
                        },
                        bias,
                        addend: self.slot(target) as i64,
                    });
                }
            }
        }
        Ok(())
    }
}

fn trap(arch: Arch, text: &mut Vec<u8>, to: usize) {
    match arch {
        Arch::X86_64 => text.resize(to, 0xcc),
        Arch::Aarch64 => {
            // `brk #0`. Code sections are instruction-aligned, so a gap is whole words.
            while text.len() < to {
                text.extend_from_slice(&0xd420_0000u32.to_le_bytes());
            }
        }
    }
}

fn offset32(value: u64, what: &str) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| format!("{what} exceeds a module's 4 GiB"))
}

/// Decode the original executable section. ELF function symbols can omit private
/// helpers. Restart at known function boundaries so padding before a symbol
/// cannot change the decoding of that function.
fn x86_rip_fields(code: &[u8], boundaries: BTreeSet<usize>) -> BTreeMap<u64, u8> {
    use iced_x86::{Decoder, DecoderOptions, Register};
    let mut fields = BTreeMap::new();
    let mut start = 0;
    for end in boundaries.iter().copied().chain([code.len()]) {
        let mut decoder =
            Decoder::with_ip(64, &code[start..end], start as u64, DecoderOptions::NONE);
        while decoder.can_decode() {
            let instruction = decoder.decode();
            if instruction.memory_base() == Register::RIP {
                let offsets = decoder.get_constant_offsets(&instruction);
                if offsets.displacement_size() == 4 {
                    let field = instruction.ip() + offsets.displacement_offset() as u64;
                    let bias = instruction.next_ip() - field;
                    if (4..=8).contains(&bias) {
                        fields.insert(field, bias as u8);
                    }
                }
            }
        }
        start = end;
    }
    fields
}

/// A closed fixup names a data byte or the one-past address. Use wide
/// arithmetic so even the extreme ELF addends receive a module diagnostic.
fn data_target(
    offset: u64,
    addend: i64,
    bias: u8,
    length: u64,
    reloc: &str,
) -> Result<i64, String> {
    let target = i128::from(offset) + i128::from(addend) + i128::from(bias);
    if !(0..=i128::from(length)).contains(&target) {
        return refuse(format_args!(
            "{reloc} target {target} outside data of length {length}"
        ));
    }
    i64::try_from(target).map_err(|_| format!("{reloc} target exceeds a signed module addend"))
}

/// Link `objects` into an image whose entries are `roots`.
pub fn link(
    header: Header,
    objects: &[&[u8]],
    roots: &[Root<'_>],
    sites: Vec<u8>,
    binding: Option<Binding>,
) -> Result<Image, String> {
    let objects = objects
        .iter()
        .map(|bytes| LinkMember::read(bytes).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()?;
    link_members(header, &objects, roots, sites, binding, None)
}

/// Link predecoded members. A retained layout supplies unmodified section ranges
/// after an edit. The recipe root and all exported descriptors come from this call.
pub fn link_members(
    header: Header,
    objects: &[Arc<LinkMember>],
    roots: &[Root<'_>],
    sites: Vec<u8>,
    binding: Option<Binding>,
    layout: Option<&mut Layout>,
) -> Result<Image, String> {
    let activation_root = roots
        .iter()
        .any(|root| root.role == hirsel_mod::EntryRole::Activation);
    let refused = match layout
        .as_deref()
        .map(|prior| prior.edit(header, objects, roots))
    {
        Some(Ok(mut image)) => {
            image.sites = sites;
            finish_bindings(&mut image, activation_root, binding)?;
            if let Some(layout) = layout {
                layout.refused = None;
            }
            return Ok(image);
        }
        Some(Err(reason)) => Some(reason),
        None => None,
    };
    let arch = header.target.arch();
    let mut link = Link {
        objects,
        globals: BTreeMap::new(),
        at: Placement::default(),
    };
    for member in objects {
        let expected = match arch {
            Arch::X86_64 => object::Architecture::X86_64,
            Arch::Aarch64 => object::Architecture::Aarch64,
        };
        if member.format != header.target.object_format() {
            return refuse(format_args!(
                "a {:?} object for {}",
                member.format,
                header.target.triple()
            ));
        }
        if member.arch != expected {
            return refuse(format_args!(
                "a {:?} object for {}",
                member.arch,
                header.target.triple()
            ));
        }
    }
    // A strong definition replaces a weak one; among weak ones the first holds.
    let mut strong = BTreeSet::new();
    // The names more than one member can read, kept for a retained layout.
    let mut shared = BTreeSet::new();
    for (i, file) in link.objects.iter().enumerate() {
        for (&index, symbol) in &file.symbols {
            let name = &*symbol.name;
            if layout.is_some() && (symbol.undefined || link.globals.contains_key(name)) {
                shared.insert(name);
            }
            if !symbol.global || symbol.undefined {
                continue;
            }
            if !symbol.weak && !strong.insert(name) {
                return refuse(format_args!(
                    "{} is defined twice",
                    String::from_utf8_lossy(name)
                ));
            }
            if !symbol.weak || !link.globals.contains_key(name) {
                link.globals.insert(name, (i, SymbolIndex(index)));
            }
        }
    }

    // Keep the sections the roots reach.
    let mut pending = Vec::new();
    let mut entries = Vec::new();
    let mut activation = None;
    for root in roots {
        let Some(&(object, symbol)) = link.globals.get(root.symbol.as_bytes()) else {
            return refuse(format_args!("entry {} is not defined", root.symbol));
        };
        let Target::Place(part, _) = link.resolve(object, symbol, 0)? else {
            return refuse(format_args!("entry {} is not code", root.symbol));
        };
        if root.role == hirsel_mod::EntryRole::Activation {
            activation = Some((object, symbol));
        }
        pending.push(part);
        let descriptor = root
            .descriptor
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}$static", root.symbol));
        if let Some(&(object, symbol)) = link.globals.get(descriptor.as_bytes())
            && let Target::Place(part, _) = link.resolve(object, symbol, 0)?
        {
            pending.push(part);
        }
        entries.push((root, (object, symbol)));
    }
    let mut uses = Vec::new();
    while let Some(part) = pending.pop() {
        if link.at.bands.contains_key(&part) {
            continue;
        }
        let section = link.objects[part.0].section(part.1)?;
        let band = section.band(part.0)?;
        link.at.bands.insert(part, band);
        for relocation in &section.relocations {
            let site = relocation.site;
            let (kind, mut addend) = relocation.decode(arch, section)?;
            let subtract = relocation
                .subtractor
                .map(|index| link.resolve(part.0, index, 0))
                .transpose()?;
            let target = match relocation.target {
                RelocationTarget::Symbol(symbol) => {
                    // Absolute words and ELF S+A-P include A in the symbol's offset.
                    let offset = if matches!(kind, Use::Word | Use::Distance) && subtract.is_none()
                    {
                        std::mem::take(&mut addend)
                    } else {
                        0
                    };
                    link.resolve(part.0, symbol, offset)?
                }
                RelocationTarget::Section(index)
                    if matches!(kind, Use::Word) && subtract.is_none() =>
                {
                    // A non-external Mach-O pointer contains the input address of its target.
                    let home = link.objects[part.0].section(index.0)?;
                    let offset = (addend as u64)
                        .checked_sub(home.address)
                        .ok_or("pointer before its input section")?;
                    addend = 0;
                    Target::Place((part.0, index.0), offset)
                }
                _ => return refuse("unsupported section-relative relocation"),
            };
            for operand in [Some(target), subtract].into_iter().flatten() {
                if let Target::Place(to, _) = operand {
                    pending.push(to);
                }
            }
            let takes_address = match arch {
                Arch::X86_64 => relocation.rip_load && matches!(target, Target::Place(..)),
                Arch::Aarch64 => false,
            };
            match (kind, band, target) {
                (Use::Word, Band::Data, Target::Place(..) | Target::Absolute(_)) => {}
                (Use::Distance, Band::Data, Target::Place(..)) => {}
                (Use::Direct(_) | Use::Branch, Band::Text, Target::Place(..)) => {}
                (Use::Branch, Band::Text, Target::Row(row)) => {
                    link.at.rows.insert(row, 0);
                    link.at.row_stubs.insert(row, 0);
                }
                (Use::Pointer | Use::PointerLow, Band::Text, Target::Row(row)) => {
                    link.at.rows.insert(row, 0);
                }
                (Use::Pointer | Use::PointerLow, Band::Text, _) => {
                    if !takes_address {
                        link.at.pointers.insert(target, 0);
                    }
                }
                _ => {
                    return refuse(format_args!(
                        "relocation {:?} ({kind:?} in {band:?} -> {target:?}) at {site:#x} of {}",
                        relocation.flags, section.name
                    ));
                }
            }
            uses.push(Reference {
                part,
                site,
                kind,
                target,
                addend,
                subtract,
                takes_address,
            });
        }
    }
    for (i, slot) in link.at.rows.values_mut().enumerate() {
        *slot = i as u32;
    }
    for (i, slot) in link.at.pointers.values_mut().enumerate() {
        *slot = i as u32;
    }

    // Lay the kept sections out, in object and section order.
    let mut text = Vec::new();
    let mut data = vec![0u8; 8 * link.at.pointers.len()];
    let slots = 8 * link.at.rows.len() as u64;
    let (mut text_align, mut data_align) = (64u64, 64u64);
    let mut spans = BTreeMap::new();
    let mut ranges = layout.as_ref().map(|_| BTreeMap::new());
    for (&part, &band) in &link.at.bands {
        let file = &link.objects[part.0];
        let section = file.section(part.1)?;
        let align = section.align.max(1);
        match band {
            Band::Text => {
                text_align = text_align.max(align);
                let start = text.len().next_multiple_of(align as usize);
                trap(arch, &mut text, start);
                layout::append(
                    layout.as_deref(),
                    ranges.as_mut(),
                    &mut text,
                    band,
                    file,
                    part.1,
                    section,
                )?;
                link.at.starts.insert(part, start as u64);
                for function in &section.functions {
                    if function.size != 0 {
                        let name = std::str::from_utf8(&file.symbol(function.name)?.name)
                            .map_err(|e| e.to_string())?;
                        spans
                            .entry(start as u64 + function.address)
                            .or_insert((function.size, name));
                    }
                }
            }
            Band::Data => {
                data_align = data_align.max(align);
                let start = (slots as usize + data.len()).next_multiple_of(align as usize);
                data.resize(start - slots as usize, 0);
                layout::append(
                    layout.as_deref(),
                    ranges.as_mut(),
                    &mut data,
                    band,
                    file,
                    part.1,
                    section,
                )?;
                link.at.starts.insert(part, start as u64);
            }
        }
    }

    let mut next_layout = ranges.map(|ranges| Layout::new(objects, ranges, &text, &data));
    let mut text_fixups = Vec::new();
    let mut data_fixups = Vec::new();
    // Emit one indirect-jump stub in `.text` for each runtime row called through a
    // direct PLT/PC-relative branch (e.g. LLVM PIC calls / synthesized libcalls).
    for (&row, stub_offset) in &mut link.at.row_stubs {
        let start = text.len().next_multiple_of(16);
        trap(arch, &mut text, start);
        *stub_offset = start as u64;
        let slot_off = 8 * i64::from(link.at.rows[&row]);
        match arch {
            Arch::X86_64 => {
                // `jmp qword ptr [rip + slot]`
                text.extend_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
                text_fixups.push(Fixup {
                    site: offset32(start as u64 + 2, "text")?,
                    kind: Kind::Rel32Data,
                    bias: 4,
                    addend: slot_off,
                });
            }
            Arch::Aarch64 => {
                // `adrp x16, slot; ldr x16, [x16, lo12(slot)]; br x16`
                for word in [0x9000_0010u32, 0xf940_0210, 0xd61f_0200] {
                    text.extend_from_slice(&word.to_le_bytes());
                }
                text_fixups.push(Fixup {
                    site: offset32(start as u64, "text")?,
                    kind: Kind::PageData,
                    bias: 0,
                    addend: slot_off,
                });
                text_fixups.push(Fixup {
                    site: offset32(start as u64 + 4, "text")?,
                    kind: Kind::Low12LoadData,
                    bias: 0,
                    addend: slot_off,
                });
            }
        }
    }
    for (target, slot) in &link.at.pointers {
        let site = offset32(slots + 8 * u64::from(*slot), "data")?;
        match *target {
            Target::Absolute(value) => {
                let at = (u64::from(site) - slots) as usize;
                data[at..at + 8].copy_from_slice(&value.to_le_bytes());
            }
            target => {
                let (band, offset) = link.at.place(target)?;
                data_fixups.push(Fixup {
                    site,
                    kind: match band {
                        Band::Text => Kind::Abs64Text,
                        Band::Data => Kind::Abs64Data,
                    },
                    bias: 0,
                    addend: offset as i64,
                });
            }
        }
    }
    let mut applied = BTreeMap::new();
    let mut first = 0;
    for group in uses.chunk_by(|a, b| a.part == b.part) {
        let fixups = (text_fixups.len(), data_fixups.len());
        for reference in group {
            link.at.apply(
                arch,
                objects,
                slots,
                reference,
                &mut Bands {
                    text: &mut text,
                    data: &mut data,
                    text_fixups: &mut text_fixups,
                    data_fixups: &mut data_fixups,
                    text_align: &mut text_align,
                },
            )?;
        }
        applied.insert(
            group[0].part,
            Applied {
                references: first..first + group.len(),
                text_fixups: fixups.0..text_fixups.len(),
                data_fixups: fixups.1..data_fixups.len(),
            },
        );
        first += group.len();
    }

    let mut image = Image {
        header: Header {
            text_align: offset32(text_align, "text alignment")?,
            data_align: offset32(data_align, "data alignment")?,
            ..header
        },
        imports: link.at.rows.keys().map(|row| Import::Row(*row)).collect(),
        text_fixups,
        data_fixups,
        entries: Vec::new(),
        spans: Vec::new(),
        cfi: Vec::new(),
        sites: Vec::new(),
        names: Vec::new(),
        text,
        data,
    };
    offset32(image.text.len() as u64, "text")?;
    offset32(slots + image.data.len() as u64, "data")?;
    if let Some((object, symbol)) = activation {
        let (band, address) = link.at.place(link.resolve(object, symbol, 0)?)?;
        let (size, name) = spans
            .get_mut(&address)
            .ok_or("activation has no function span")?;
        if band != Band::Text || *size == 0 {
            return refuse("activation has no executable text");
        }
        *name = hirsel_mod::ACTIVATOR;
    }
    let mut free = 0;
    for (start, (size, name)) in spans {
        // Two names of one function keep its first.
        if start >= free {
            image.spans.push(Span {
                start: start as u32,
                length: size as u32,
            });
            image.names.push(name.to_owned());
            free = start + size;
        }
    }
    for (root, (object, symbol)) in entries {
        let Some(identity) = root.identity.or_else(|| identity(root.symbol)) else {
            return refuse(format_args!("entry {} has no code identity", root.symbol));
        };
        let (band, offset) = link.at.place(link.resolve(object, symbol, 0)?)?;
        if band != Band::Text {
            return refuse(format_args!("entry {} is not code", root.symbol));
        }
        let descriptor = root
            .descriptor
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}$static", root.symbol));
        let descriptor = match link.globals.get(descriptor.as_bytes()) {
            Some(&(object, symbol)) => link.at.place(link.resolve(object, symbol, 0)?)?.1 as u32,
            None => NO_DESCRIPTOR,
        };
        let text = if root.role == hirsel_mod::EntryRole::Activation {
            image
                .data_fixups
                .iter()
                .find(|fixup| fixup.site == descriptor && fixup.kind == Kind::Rel64Text)
                .and_then(|fixup| u32::try_from(fixup.addend).ok())
                .ok_or("activation descriptor lacks its registration text")?
        } else {
            offset32(offset, "entry text")?
        };
        image.entries.push(Entry {
            role: root.role,
            identity,
            signature: root.signature,
            text,
            descriptor,
            waits: root.waits,
        });
    }
    local_callables(&link, &mut image)?;
    if let Some(next) = &mut next_layout {
        let names = layout::Names {
            defined: link
                .globals
                .iter()
                .map(|(&name, &(object, symbol))| (name.into(), (object, symbol.0)))
                .collect(),
            shared: shared.into_iter().map(Into::into).collect(),
        };
        next.refused = refused;
        next.remember(roots, &image, link.at, uses, applied, names);
    }
    image.sites = sites;
    finish_bindings(&mut image, activation.is_some(), binding)?;
    if let (Some(layout), Some(next)) = (layout, next_layout) {
        *layout = next;
    }
    Ok(image)
}

fn finish_bindings(
    image: &mut Image,
    activation: bool,
    binding: Option<Binding>,
) -> Result<(), String> {
    if activation {
        let binding = binding.ok_or("an activation has no binding table")?;
        // An adapter the Place's code never names has no descriptor and no row.
        let texts: BTreeMap<ContentHash, u32> = image
            .entries
            .iter()
            .filter(|entry| entry.role == hirsel_mod::EntryRole::LocalCallable)
            .map(|entry| (entry.identity, entry.text))
            .collect();
        let mut rows: Vec<_> = binding
            .candidates
            .into_iter()
            .filter_map(|mut row| {
                row.adapter = *texts.get(&row.identity)?;
                Some(row)
            })
            .collect();
        let accessor = |at: usize| {
            binding.accessors[at]
                .and_then(|identity| texts.get(&identity).copied())
                .ok_or("the binding table lacks an accessor")
        };
        let handoff = if hirsel_mod::has_bindings_getter(image.imports.iter().copied()) {
            let (identity, input, output) =
                binding.handoff.ok_or("serving factory lacks its handoff")?;
            if Some(input) != binding.table_type {
                return Err("serving factory requires another registration type".into());
            }
            let entry = image
                .entries
                .iter()
                .find(|entry| {
                    entry.role == hirsel_mod::EntryRole::LocalCallable && entry.identity == identity
                })
                .ok_or("serving handoff is missing its descriptor")?;
            Some(hirsel_mod::Handoff {
                descriptor: entry.descriptor,
                output,
            })
        } else {
            None
        };
        let table = hirsel_mod::BindingTable {
            schema: binding.schema,
            handoff,
            fact: accessor(0)?,
            key: accessor(1)?,
            release: accessor(2)?,
            size: binding.table.0,
            align: binding.table.1,
        };
        image.append_bindings(&mut rows, table)?;
    }
    Ok(())
}

fn local_callables(link: &Link<'_>, image: &mut Image) -> Result<(), String> {
    let named: BTreeSet<u32> = image.entries.iter().map(|row| row.descriptor).collect();
    let text_targets: BTreeMap<u32, i64> = image
        .data_fixups
        .iter()
        .filter(|fixup| fixup.kind == Kind::Rel64Text)
        .map(|fixup| (fixup.site, fixup.addend))
        .collect();
    for (&name, &(object, symbol)) in &link.globals {
        let Some(adapter) = name.strip_suffix(hirsel_core_ir::PACK_CALLABLE_SUFFIX.as_bytes())
        else {
            continue;
        };
        let Target::Place(part, offset) = link.resolve(object, symbol, 0)? else {
            continue;
        };
        let Some(start) = link.at.starts.get(&part) else {
            continue;
        };
        let descriptor = offset32(start + offset, "local callable descriptor")?;
        if named.contains(&descriptor) {
            continue;
        }
        let text = text_targets
            .get(&descriptor)
            .and_then(|&n| u32::try_from(n).ok())
            .ok_or("local callable descriptor lacks a text fixup")?;
        let identity = std::str::from_utf8(adapter)
            .ok()
            .and_then(identity)
            .ok_or("local callable has no adapter identity")?;
        image.entries.push(Entry {
            role: hirsel_mod::EntryRole::LocalCallable,
            identity,
            signature: ContentHash([0; 32]),
            text,
            descriptor,
            waits: false,
        });
    }
    Ok(())
}

/// The code identity a function symbol `h<64 hex digits>` spells.
fn identity(symbol: &str) -> Option<ContentHash> {
    let hex = symbol.strip_prefix('h')?.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(hex.chunks_exact(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(ContentHash(out))
}
