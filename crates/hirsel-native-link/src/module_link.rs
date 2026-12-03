//! The link of a `.hirsel-mod` (PACK-2): a release's relocatable objects become one
//! pointer-free image. It runs in the `Compiler` worker; a pack host only applies the
//! image's closed fixups.
//!
//! Sections reached from the roots are laid out in two bands. Every call and branch
//! inside the image is resolved here. A reference to an import goes through the import's
//! slot at the start of `data`; a reference the code makes through a global-offset
//! entry goes through a pointer slot after them, or, where the instruction can take the
//! address directly, straight to its target.
//!
//! The same linker links a development program for a slab host ([`link_slab`], Gavel
//! CS-3): there an import is any host symbol by name, a data word may hold an import's
//! address, and writable data is kept, since the slab host leaves its data band
//! writable. Nothing but the import policy differs.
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
mod entries;
use entries::{finish_bindings, identity, local_callables};
mod slab;
pub use slab::link_slab;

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
    /// An import: a runtime row of a pack image, or the index of a host symbol's
    /// name in a slab image.
    Import(u32),
    /// An offset in a section the image holds.
    Place(Part, u64),
    Absolute(u64),
}

/// What an undefined name may resolve to.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Imports {
    /// A runtime row a pack loader admits (PACK-7).
    Rows,
    /// Any symbol of the slab host, by name.
    Host,
}

struct Link<'a> {
    objects: &'a [Arc<LinkMember>],
    /// The definition every global name resolves to: `(object, symbol, strong)`.
    globals: BTreeMap<&'a [u8], (usize, SymbolIndex, bool)>,
    at: Placement,
    imports: Imports,
    /// The host names a slab link imports, in the order they were first named.
    hosts: std::cell::RefCell<BTreeMap<&'a [u8], u32>>,
}

/// Where a link put its kept sections and slots. A retained layout keeps it to
/// relocate a replaced section again without resolving a symbol.
#[derive(Default)]
struct Placement {
    bands: BTreeMap<Part, Band>,
    /// Where each kept section starts in its band.
    starts: BTreeMap<Part, u64>,
    /// The slot of each import.
    rows: BTreeMap<u32, u32>,
    pointers: BTreeMap<Target, u32>,
    /// The text offset of each import's indirect-jump stub.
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
    /// Data words that hold an import's address, which a slab host fills.
    words: &'a mut Vec<hirsel_mod::slab::Word>,
    text_align: &'a mut u64,
    /// Per-section scratch RIP displacement table for cold links so `LinkMember`'s
    /// `OnceLock` does not retain decoded tables across every section.
    cold_rip_fields: Option<&'a mut Option<Box<[(u64, u8)]>>>,
}

fn refuse<T>(reason: impl std::fmt::Display) -> Result<T, String> {
    Err(reason.to_string())
}

mod relocation;
use relocation::Use;

impl<'a> Link<'a> {
    /// What `symbol` of `object` names, with `addend` applied to a place.
    fn resolve(&self, object: usize, symbol: SymbolIndex, addend: i64) -> Result<Target, String> {
        let file: &'a LinkMember = &self.objects[object];
        let mut found = file.symbol(symbol)?;
        let mut home = object;
        if found.global() || found.undefined() {
            let name = file.symbol_name(found);
            match self.globals.get(name) {
                Some(&(other, index, _)) => {
                    home = other;
                    found = self.objects[other].symbol(index)?;
                }
                None if self.imports == Imports::Host => {
                    let mut hosts = self.hosts.borrow_mut();
                    let next = hosts.len() as u32;
                    return Ok(Target::Import(*hosts.entry(name).or_insert(next)));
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
                    return Ok(Target::Import(row));
                }
            }
        }
        match found.home() {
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
            Target::Import(row) => 8 * u64::from(self.rows[&row]),
            _ => 8 * (self.rows.len() as u64 + u64::from(self.pointers[&target])),
        }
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
    let linked = link_core(
        header,
        objects,
        roots,
        sites,
        binding,
        layout,
        Imports::Rows,
    )?;
    Ok(linked.image)
}

struct Linked {
    image: Image,
    /// A slab link's host import names, by slot.
    hosts: Vec<String>,
    words: Vec<hirsel_mod::slab::Word>,
}

fn link_core(
    header: Header,
    objects: &[Arc<LinkMember>],
    roots: &[Root<'_>],
    sites: Vec<u8>,
    binding: Option<Binding>,
    layout: Option<&mut Layout>,
    imports: Imports,
) -> Result<Linked, String> {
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
            return Ok(Linked {
                image,
                hosts: Vec::new(),
                words: Vec::new(),
            });
        }
        Some(Err(reason)) => Some(reason),
        None => None,
    };
    let arch = header.target.arch();
    let mut link = Link {
        objects,
        globals: BTreeMap::new(),
        at: Placement::default(),
        imports,
        hosts: Default::default(),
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
    // The names more than one member can read, kept for a retained layout.
    let mut shared = BTreeSet::new();
    for (i, file) in link.objects.iter().enumerate() {
        for symbol in file.symbols() {
            let index = symbol.index as usize;
            let name = file.symbol_name(symbol);
            if layout.is_some() && (symbol.undefined() || link.globals.contains_key(name)) {
                shared.insert(name);
            }
            if !symbol.global() || symbol.undefined() {
                continue;
            }
            match link.globals.get(name) {
                Some(&(_, _, true)) if !symbol.weak() => {
                    return refuse(format_args!(
                        "{} is defined twice",
                        String::from_utf8_lossy(name)
                    ));
                }
                Some(_) if symbol.weak() => {}
                _ => {
                    link.globals
                        .insert(name, (i, SymbolIndex(index), !symbol.weak()));
                }
            }
        }
    }

    // Keep the sections the roots reach.
    let mut pending = Vec::new();
    let mut entries = Vec::new();
    let mut activation = None;
    for root in roots {
        let Some(&(object, symbol, _)) = link.globals.get(root.symbol.as_bytes()) else {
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
        if let Some(&(object, symbol, _)) = link.globals.get(descriptor.as_bytes())
            && let Target::Place(part, _) = link.resolve(object, symbol, 0)?
        {
            pending.push(part);
        }
        entries.push((root, (object, symbol)));
    }
    let mut kept_order = Vec::new();
    let mut total_references = 0usize;
    let mut text_fixups_cap = 0usize;
    let mut data_fixups_cap = 0usize;
    while let Some(part) = pending.pop() {
        if link.at.bands.contains_key(&part) {
            continue;
        }
        let section = link.objects[part.0].section(part.1)?;
        let band = section.band(part.0, imports == Imports::Host)?;
        link.at.bands.insert(part, band);
        kept_order.push(part);
        total_references += section.relocations.len();
        for relocation in &*section.relocations {
            let reference = link.resolve_relocation(arch, part, section, relocation)?;
            for operand in [Some(reference.target), reference.subtract]
                .into_iter()
                .flatten()
            {
                if let Target::Place(to, _) = operand {
                    pending.push(to);
                }
            }
            match (reference.kind, band, reference.target) {
                (Use::Word, Band::Data, Target::Place(..) | Target::Absolute(_)) => {
                    data_fixups_cap += 1;
                }
                (Use::Distance, Band::Data, Target::Place(..)) => {
                    data_fixups_cap += 1;
                }
                (Use::Direct(_), Band::Text, Target::Place(..)) => {
                    text_fixups_cap += 1;
                }
                (Use::Branch, Band::Text, Target::Place(..)) => {}
                (Use::Branch, Band::Text, Target::Import(row)) => {
                    link.at.rows.insert(row, 0);
                    link.at.row_stubs.insert(row, 0);
                }
                (Use::Pointer | Use::PointerLow, Band::Text, Target::Import(row)) => {
                    link.at.rows.insert(row, 0);
                    text_fixups_cap += 1;
                }
                (Use::Word, Band::Data, Target::Import(row))
                    if imports == Imports::Host && reference.subtract.is_none() =>
                {
                    link.at.rows.insert(row, 0);
                }
                (Use::Pointer | Use::PointerLow, Band::Text, _) => {
                    if !reference.takes_address {
                        link.at.pointers.insert(reference.target, 0);
                        text_fixups_cap += 1;
                    }
                }
                _ => {
                    return refuse(format_args!(
                        "relocation {:?} ({:?} in {band:?} -> {:?}) at {:#x} of {}",
                        relocation.flags(),
                        reference.kind,
                        reference.target,
                        reference.site,
                        section.name
                    ));
                }
            }
        }
    }
    for (i, slot) in link.at.rows.values_mut().enumerate() {
        *slot = i as u32;
    }
    for (i, slot) in link.at.pointers.values_mut().enumerate() {
        *slot = i as u32;
    }

    // Lay the kept sections out, in object and section order, pre-sized to avoid doubling.
    let slots = 8 * link.at.rows.len() as u64;
    let mut text_cap = 0usize;
    let mut data_cap = 8 * link.at.pointers.len();
    for (&part, &band) in &link.at.bands {
        let section = link.objects[part.0].section(part.1)?;
        let align = section.align.max(1) as usize;
        match band {
            Band::Text => {
                let start = text_cap.next_multiple_of(align);
                let len = section
                    .data
                    .as_ref()
                    .map_or(section.size as usize, |b| b.len());
                text_cap = start + len;
            }
            Band::Data => {
                let start = (slots as usize + data_cap).next_multiple_of(align);
                let len = section.data.as_ref().map_or(section.size as usize, |b| {
                    if b.is_empty() {
                        section.size as usize
                    } else {
                        b.len()
                    }
                });
                data_cap = (start - slots as usize) + len;
            }
        }
    }
    let stub_size = match arch {
        Arch::X86_64 => 6,
        Arch::Aarch64 => 12,
    };
    for _ in 0..link.at.row_stubs.len() {
        text_cap = text_cap.next_multiple_of(16) + stub_size;
    }
    let mut text = Vec::with_capacity(text_cap);
    let mut data = Vec::with_capacity(data_cap);
    data.resize(8 * link.at.pointers.len(), 0);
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
                for function in &*section.functions {
                    if function.size != 0 {
                        let name =
                            std::str::from_utf8(file.symbol_name(file.symbol(function.name)?))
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
    let stub_fixups = match arch {
        Arch::X86_64 => link.at.row_stubs.len(),
        Arch::Aarch64 => 2 * link.at.row_stubs.len(),
    };
    let mut text_fixups = Vec::with_capacity(stub_fixups + text_fixups_cap);
    let mut data_fixups = Vec::with_capacity(link.at.pointers.len() + data_fixups_cap);
    let mut words = Vec::new();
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
    // Cold links stream resolved relocations directly into the bands without
    // materializing a flat `Vec<Reference>`. Retained dev links pre-size `uses`
    // to the exact count so it never reallocates.
    let retain_uses = next_layout.is_some();
    let mut uses = if retain_uses {
        Vec::with_capacity(total_references)
    } else {
        Vec::new()
    };
    let mut applied = BTreeMap::new();
    for &part in &kept_order {
        let section = link.objects[part.0].section(part.1)?;
        if section.relocations.is_empty() {
            continue;
        }
        let first = uses.len();
        let fixups = (text_fixups.len(), data_fixups.len());
        let mut scratch_rip_fields = None;
        for relocation in &*section.relocations {
            let reference = link.resolve_relocation(arch, part, section, relocation)?;
            link.at.apply(
                arch,
                objects,
                slots,
                &reference,
                &mut Bands {
                    text: &mut text,
                    data: &mut data,
                    text_fixups: &mut text_fixups,
                    data_fixups: &mut data_fixups,
                    words: &mut words,
                    text_align: &mut text_align,
                    cold_rip_fields: (!retain_uses).then_some(&mut scratch_rip_fields),
                },
            )?;
            if retain_uses {
                uses.push(reference);
            }
        }
        if retain_uses {
            applied.insert(
                part,
                Applied {
                    references: first..uses.len(),
                    text_fixups: fixups.0..text_fixups.len(),
                    data_fixups: fixups.1..data_fixups.len(),
                },
            );
        }
    }

    let mut image = Image {
        header: Header {
            text_align: offset32(text_align, "text alignment")?,
            data_align: offset32(data_align, "data alignment")?,
            ..header
        },
        imports: match imports {
            Imports::Rows => link.at.rows.keys().map(|row| Import::Row(*row)).collect(),
            Imports::Host => Vec::new(),
        },
        text_fixups,
        data_fixups,
        entries: Vec::with_capacity(entries.len()),
        spans: Vec::with_capacity(spans.len()),
        cfi: Vec::new(),
        sites: Vec::new(),
        names: Vec::with_capacity(spans.len()),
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
            Some(&(object, symbol, _)) => link.at.place(link.resolve(object, symbol, 0)?)?.1 as u32,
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
    if imports == Imports::Rows {
        local_callables(&link, &mut image)?;
    }
    let mut hosts = vec![String::new(); link.at.rows.len()];
    for (&name, import) in link.hosts.borrow().iter() {
        if let Some(&slot) = link.at.rows.get(import) {
            hosts[slot as usize] = String::from_utf8_lossy(name).into_owned();
        }
    }
    if let Some(next) = &mut next_layout {
        let names = layout::Names {
            defined: link
                .globals
                .iter()
                .map(|(&name, &(object, symbol, _))| (name.into(), (object, symbol.0)))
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
    Ok(Linked {
        image,
        hosts: match imports {
            Imports::Rows => Vec::new(),
            Imports::Host => hosts,
        },
        words,
    })
}
