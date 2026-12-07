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
use hirsel_mod::{Class, Entry, Fixup, Header, Image, Kind, NO_DESCRIPTOR, ROWS, Span};
use object::elf;
use object::{
    Object, ObjectSection, ObjectSymbol, RelocationFlags, RelocationTarget, SectionFlags,
    SymbolIndex, SymbolSection,
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
mod member;
pub use member::LinkMember;
use member::{MemberHeader, Section};
mod cells;
mod tables;
use tables::{
    HeaderStore, Placement, PrehashedMap, PrehashedName, ResolvedLink, chunk_size_for,
    fx_hash_bytes, parallel_in_order, resolve_symbol,
};
mod layout;
pub use layout::{Layout, Text};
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
    pub prepare: Option<hirsel_mod::PinnedDescriptor>,
    pub class_install: Option<hirsel_mod::PinnedDescriptor>,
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

/// A section of one object: `(object, dense_section_pos)`.
type Part = (usize, usize);

/// Sentinel dense section position for a symbol referencing an unallocated or missing section.
const MISSING_SECTION: usize = usize::MAX;

/// The cells of each band start on a page past its stubs or slots, so neither the
/// rows a link reaches nor its alignments below a page move a cell.
const PAGE: u64 = 4096;

/// A data cell: a kept section of this many bytes, or the pointer a load reads.
#[derive(Clone, Copy)]
enum DataCell {
    Section(Part, usize),
    Pointer(Target),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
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

/// The fixups the relocations of one section produced, as ranges of the
/// image's fixup sequences.
struct Applied {
    text_fixups: std::ops::Range<usize>,
    data_fixups: std::ops::Range<usize>,
}

fn refuse<T>(reason: impl std::fmt::Display) -> Result<T, String> {
    Err(reason.to_string())
}

mod relocation;
use relocation::Use;
mod pass2;
use pass2::{KeptSectionSpec, emit_stubs, relocate_pass};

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
    let shared: Vec<Arc<[u8]>> = objects.iter().map(|bytes| Arc::from(*bytes)).collect();
    let members = LinkMember::read_all_shared(shared)?;
    link_members(header, &members, roots, sites, binding, None)
        .map(|image| image.map_text(Text::into_owned))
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
) -> Result<Image<Text>, String> {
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

/// Two-pass streaming cold module link: Pass 1 parses compact symbol/section headers
/// in parallel via `hirsel_guard::in_order` and immediately drops each member's raw
/// object bytes; Pass 2 reloads only kept members on demand in parallel, copying
/// sections directly into pre-sized disjoint band slices and relocating in place.
pub fn link_streaming<B, F>(
    header: Header,
    member_count: usize,
    load_member: F,
    roots: &[Root<'_>],
    sites: Vec<u8>,
    binding: Option<Binding>,
) -> Result<Image<Text>, String>
where
    B: AsRef<[u8]>,
    F: Fn(usize) -> Result<B, String> + Sync,
{
    let expected = expected_arch(header.target.arch());
    let headers = parse_headers_streaming(member_count, header.target, expected, &load_member)?;
    let store = HeaderStore::Streamed(headers);
    let linked = link_engine(
        header,
        &store,
        None,
        Some(&load_member),
        roots,
        sites,
        binding,
        None,
        None,
        Imports::Rows,
    )?;
    Ok(linked.image)
}

struct Linked {
    image: Image<Text>,
    /// A slab link's host import names, by slot.
    hosts: Vec<String>,
    words: Vec<hirsel_mod::slab::Word>,
}

fn expected_arch(arch: Arch) -> object::Architecture {
    match arch {
        Arch::X86_64 => object::Architecture::X86_64,
        Arch::Aarch64 => object::Architecture::Aarch64,
    }
}

fn check_member_target(
    member: &MemberHeader,
    target: hirsel_core_layout::Target,
    expected: object::Architecture,
) -> Result<(), String> {
    if member.format != target.object_format() {
        return refuse(format_args!(
            "a {:?} object for {}",
            member.format,
            target.triple()
        ));
    }
    if member.arch != expected {
        return refuse(format_args!(
            "a {:?} object for {}",
            member.arch,
            target.triple()
        ));
    }
    Ok(())
}

fn parse_headers_streaming<B, F>(
    member_count: usize,
    target: hirsel_core_layout::Target,
    expected: object::Architecture,
    load_member: &F,
) -> Result<Vec<MemberHeader>, String>
where
    B: AsRef<[u8]>,
    F: Fn(usize) -> Result<B, String> + Sync,
{
    if member_count <= 1 || hirsel_guard::jobs() <= 1 {
        let mut headers = Vec::with_capacity(member_count);
        for i in 0..member_count {
            let raw = load_member(i)?;
            let parsed = MemberHeader::parse(raw.as_ref())?;
            drop(raw);
            check_member_target(&parsed, target, expected)?;
            headers.push(parsed);
        }
        return Ok(headers);
    }
    let chunk_size = chunk_size_for(member_count, 8);
    let ranges: Vec<std::ops::Range<usize>> = (0..member_count)
        .step_by(chunk_size)
        .map(|start| start..(start + chunk_size).min(member_count))
        .collect();
    let chunks = parallel_in_order(ranges, |range| {
        let mut out = Vec::with_capacity(range.len());
        for i in range {
            let raw = load_member(i)?;
            let parsed = MemberHeader::parse(raw.as_ref())?;
            drop(raw);
            check_member_target(&parsed, target, expected)?;
            out.push(parsed);
        }
        Ok(out)
    })?;
    let mut headers = Vec::with_capacity(member_count);
    for chunk in chunks {
        headers.extend(chunk);
    }
    Ok(headers)
}

fn link_core(
    header: Header,
    objects: &[Arc<LinkMember>],
    roots: &[Root<'_>],
    sites: Vec<u8>,
    binding: Option<Binding>,
    mut layout: Option<&mut Layout>,
    imports: Imports,
) -> Result<Linked, String> {
    let activation_root = roots
        .iter()
        .any(|root| root.role == hirsel_mod::EntryRole::Activation);
    let refused = match layout
        .as_deref()
        .map(|prior| prior.edit(header, objects, roots))
    {
        Some(Ok((mut image, edit_dirty))) => {
            let (pre_bind_data, pre_bind_df) = (image.data.len(), image.data_fixups.len());
            image.sites = sites;
            finish_bindings(&mut image, activation_root, binding)?;
            if let Some(layout) = layout {
                layout.record_edit_dirty(
                    edit_dirty,
                    pre_bind_data,
                    pre_bind_df,
                    &image,
                    activation_root,
                );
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
    let expected = expected_arch(header.target.arch());
    for member in objects {
        check_member_target(&member.header, header.target, expected)?;
    }
    if let Some(prior) = layout.as_deref_mut() {
        // A full link no longer needs the predecessor's relocated bands and
        // placement tables. Drop them before allocating their replacement.
        *prior = Layout::default();
    }
    let store = HeaderStore::Loaded(objects);
    let no_loader: Option<&fn(usize) -> Result<&'static [u8], String>> = None;
    link_engine(
        header,
        &store,
        Some(objects),
        no_loader,
        roots,
        sites,
        binding,
        layout,
        refused,
        imports,
    )
}

#[allow(clippy::too_many_arguments)]
fn link_engine<'a, B, F>(
    header: Header,
    headers: &'a HeaderStore<'a>,
    loaded: Option<&'a [Arc<LinkMember>]>,
    load_member: Option<&F>,
    roots: &[Root<'_>],
    sites: Vec<u8>,
    binding: Option<Binding>,
    layout: Option<&mut Layout>,
    refused: Option<&'static str>,
    imports: Imports,
) -> Result<Linked, String>
where
    B: AsRef<[u8]>,
    F: Fn(usize) -> Result<B, String> + Sync,
{
    let arch = header.target.arch();
    let retain_layout = layout.is_some();

    // Pass 1: build the prehashed global symbol table.
    // A strong definition replaces a weak one; among weak ones the member of the
    // least key holds, then the member of the least bytes, so member order never
    // chooses.
    let estimated_globals: usize = (0..headers.len())
        .map(|i| {
            headers
                .get(i)
                .symbols()
                .iter()
                .filter(|s| s.global() && !s.undefined())
                .count()
        })
        .sum();
    let mut globals: PrehashedMap<'a, (usize, SymbolIndex, bool)> =
        PrehashedMap::with_capacity_and_hasher(estimated_globals, Default::default());
    let mut shared: FxHashSet<&'a [u8]> = FxHashSet::default();
    for i in 0..headers.len() {
        let file = headers.get(i);
        for symbol in file.symbols() {
            let index = symbol.index as usize;
            let name = file.symbol_hashed_name(symbol);
            if retain_layout && (symbol.undefined() || globals.contains_key(&name)) {
                shared.insert(name.bytes);
            }
            if !symbol.global() || symbol.undefined() {
                continue;
            }
            match globals.get(&name) {
                Some(&(_, _, true)) if !symbol.weak() => {
                    return refuse(format_args!(
                        "{} is defined twice",
                        String::from_utf8_lossy(name.bytes)
                    ));
                }
                Some(&(_, _, true)) => {}
                Some(&(other, _, false)) if symbol.weak() => {
                    let prior = headers.get(other);
                    if (&file.key, &file.digest) < (&prior.key, &prior.digest) {
                        globals.insert(name, (i, SymbolIndex(index), false));
                    }
                }
                _ => {
                    globals.insert(name, (i, SymbolIndex(index), !symbol.weak()));
                }
            }
        }
    }

    // Pass 1: keep the sections reached from `roots`.
    let mut at = Placement::new(headers);
    let mut hosts: PrehashedMap<'a, u32> = PrehashedMap::default();
    let mut pending = Vec::new();
    let mut entries = Vec::new();
    let mut activation = None;
    for root in roots {
        let root_key = PrehashedName::from_bytes(root.symbol.as_bytes());
        let Some(&(object, symbol, _)) = globals.get(&root_key) else {
            return refuse(format_args!("entry {} is not defined", root.symbol));
        };
        let Target::Place(part, _) = resolve_symbol(
            headers,
            |name| globals.get(&name).map(|&(other, index, _)| (other, index)),
            imports,
            |name| {
                let next = hosts.len() as u32;
                *hosts.entry(name).or_insert(next)
            },
            object,
            symbol,
            0,
        )?
        else {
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
        let descriptor_key = PrehashedName::from_bytes(descriptor.as_bytes());
        if let Some(&(object, symbol, _)) = globals.get(&descriptor_key)
            && let Target::Place(part, _) = resolve_symbol(
                headers,
                |name| globals.get(&name).map(|&(other, index, _)| (other, index)),
                imports,
                |name| {
                    let next = hosts.len() as u32;
                    *hosts.entry(name).or_insert(next)
                },
                object,
                symbol,
                0,
            )?
        {
            pending.push(part);
        }
        entries.push((root, (object, symbol)));
    }

    let mut text_fixups_cap = 0usize;
    let mut data_fixups_cap = 0usize;
    while let Some(part) = pending.pop() {
        if part.1 == MISSING_SECTION {
            return refuse("a reference into an unallocated or missing section");
        }
        if at.band_of(part).is_some() {
            continue;
        }
        let section = headers.get(part.0).section_at(part.1);
        let band = section.band(part.0, imports == Imports::Host)?;
        at.set_band(part, band);
        for relocation in &*section.relocations {
            let reference = relocation::resolve_relocation_with(
                headers,
                |obj, sym, addend| {
                    resolve_symbol(
                        headers,
                        |name| globals.get(&name).map(|&(other, index, _)| (other, index)),
                        imports,
                        |name| {
                            let next = hosts.len() as u32;
                            *hosts.entry(name).or_insert(next)
                        },
                        obj,
                        sym,
                        addend,
                    )
                },
                arch,
                part,
                section,
                relocation,
            )?;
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
                    at.mark_row(row);
                    at.mark_row_stub(row);
                }
                (Use::Pointer | Use::PointerLow, Band::Text, Target::Import(row)) => {
                    at.mark_row(row);
                    text_fixups_cap += 1;
                }
                (Use::Word, Band::Data, Target::Import(row))
                    if imports == Imports::Host && reference.subtract.is_none() =>
                {
                    at.mark_row(row);
                }
                (Use::Pointer | Use::PointerLow, Band::Text, _) => {
                    if !reference.takes_address {
                        at.pointers.insert(reference.target, 0);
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

    let ordered_rows = at.finalize_rows(imports);
    let ordered_row_stubs = at.finalize_row_stubs();
    let slots = 8 * u64::from(at.row_count);

    // Pass 1: name every kept section and pointer by a key member order never
    // reaches. A section that holds the definition of a global name takes the least
    // such name; a constant the link shares takes its bytes; any other takes its
    // member's key, its name and its place among the member's sections of that name.
    let mut definers: FxHashMap<Part, &'a [u8]> = FxHashMap::default();
    for (name, &(object, symbol, _)) in &globals {
        if name.bytes.starts_with(member::DEBUG_ALIAS) {
            continue;
        }
        let file = headers.get(object);
        let SymbolSection::Section(section) = file.symbol(symbol)?.home() else {
            continue;
        };
        let Some(pos) = file.section_pos_opt(section.0) else {
            continue;
        };
        definers
            .entry((object, pos))
            .and_modify(|least| *least = (*least).min(name.bytes))
            .or_insert(name.bytes);
    }
    let (mut text_align, mut data_align) = (64u64, 64u64);
    let mut part_keys: FxHashMap<Part, ContentHash> = FxHashMap::default();
    let mut text_cells: Vec<(Part, usize)> = Vec::new();
    let mut text_items: Vec<cells::Item> = Vec::new();
    let mut data_cells: Vec<DataCell> = Vec::new();
    let mut data_items: Vec<cells::Item> = Vec::new();
    let mut consts: FxHashMap<ContentHash, usize> = FxHashMap::default();
    let mut deduped: Vec<(Part, usize)> = Vec::new();
    for object in 0..headers.len() {
        let file = headers.get(object);
        let mut ordinals: FxHashMap<&str, u64> = FxHashMap::default();
        for (pos, section) in file.sections().iter().enumerate() {
            let ordinal = ordinals.entry(&section.name).or_insert(0);
            let nth = *ordinal;
            *ordinal += 1;
            let part = (object, pos);
            let Some(band) = at.band_of(part) else {
                continue;
            };
            let align = section.align.max(1);
            let len = section.band_len(band);
            let key = match (band, section.dedup_digest, definers.get(&part)) {
                (Band::Data, Some(digest), _) => ContentHash::of_parts(
                    "hirsel.link.cell.constant",
                    [
                        &align.to_le_bytes()[..],
                        &(len as u64).to_le_bytes(),
                        &digest.0,
                    ],
                ),
                (_, _, Some(name)) => ContentHash::of_parts("hirsel.link.cell.global", [*name]),
                _ => ContentHash::of_parts(
                    "hirsel.link.cell.local",
                    [&file.key.0[..], section.name.as_bytes(), &nth.to_le_bytes()],
                ),
            };
            part_keys.insert(part, key);
            let item = cells::Item {
                key,
                align,
                len: len as u64,
            };
            match band {
                Band::Text => {
                    text_align = text_align.max(align);
                    text_cells.push((part, len));
                    text_items.push(item);
                }
                Band::Data => {
                    if section.dedup_digest.is_some() {
                        if let Some(&cell) = consts.get(&key) {
                            // The copy of the least member key is the one relocated.
                            let DataCell::Section(held, _) = &mut data_cells[cell] else {
                                unreachable!("a constant's cell is a section")
                            };
                            if file.key < headers.get(held.0).key {
                                deduped.push((std::mem::replace(held, part), cell));
                            } else {
                                deduped.push((part, cell));
                            }
                            continue;
                        }
                        consts.insert(key, data_cells.len());
                    }
                    data_align = data_align.max(align);
                    data_cells.push(DataCell::Section(part, len));
                    data_items.push(item);
                }
            }
        }
    }
    let mut pointer_cells: FxHashMap<ContentHash, usize> = FxHashMap::default();
    let mut pointer_of: Vec<(Target, usize)> = Vec::with_capacity(at.pointers.len());
    for &target in at.pointers.keys() {
        let key = match target {
            Target::Absolute(value) => {
                ContentHash::of_parts("hirsel.link.cell.absolute", [&value.to_le_bytes()[..]])
            }
            Target::Place(part, offset) => {
                let Some(cell) = part_keys.get(&part) else {
                    return refuse("a pointer into a section the image does not hold");
                };
                ContentHash::of_parts(
                    "hirsel.link.cell.pointer",
                    [&cell.0[..], &offset.to_le_bytes()],
                )
            }
            Target::Import(_) => unreachable!("a load of an import reads its slot"),
        };
        let cell = *pointer_cells.entry(key).or_insert_with(|| {
            data_cells.push(DataCell::Pointer(target));
            data_items.push(cells::Item {
                key,
                align: 8,
                len: 8,
            });
            data_cells.len() - 1
        });
        pointer_of.push((target, cell));
    }

    // Pass 1: place the cells. Text holds a 16-byte stub slot for every slot in
    // data, then the text cells; data holds the slots, then the data cells.
    let density = header.density;
    let text_placed = cells::place(&text_items, density, 16)?;
    let data_placed = cells::place(&data_items, density, 8)?;
    let text_base = (16 * u64::from(at.row_count)).next_multiple_of(PAGE.max(text_align));
    let data_base = slots.next_multiple_of(PAGE.max(data_align)) - slots;
    let mut kept_sections: Vec<KeptSectionSpec> =
        Vec::with_capacity(text_cells.len() + data_cells.len());
    let mut spans: Vec<(u64, u64, &str)> = Vec::new();
    for (&(part, len), &offset) in text_cells.iter().zip(&text_placed.offsets) {
        let start = text_base + offset;
        at.set_start(part, start);
        kept_sections.push(KeptSectionSpec {
            part,
            band: Band::Text,
            buf_start: start as usize,
            len,
        });
        let file = headers.get(part.0);
        for function in &*file.section_at(part.1).functions {
            if function.size != 0 {
                let name = std::str::from_utf8(file.symbol_name(file.symbol(function.name)?))
                    .map_err(|e| e.to_string())?;
                spans.push((start + function.address, function.size, name));
            }
        }
    }
    let cell_starts: Vec<u64> = data_placed
        .offsets
        .iter()
        .map(|&offset| slots + data_base + offset)
        .collect();
    for (cell, &start) in data_cells.iter().zip(&cell_starts) {
        if let DataCell::Section(part, len) = *cell {
            at.set_start(part, start);
            kept_sections.push(KeptSectionSpec {
                part,
                band: Band::Data,
                buf_start: (start - slots) as usize,
                len,
            });
        }
    }
    let mut deduped_sections: Vec<(Part, std::ops::Range<usize>)> = Vec::new();
    for &(part, cell) in &deduped {
        at.set_start(part, cell_starts[cell]);
        if retain_layout {
            let DataCell::Section(_, len) = data_cells[cell] else {
                unreachable!("a constant's cell is a section")
            };
            let buf_start = (cell_starts[cell] - slots) as usize;
            deduped_sections.push((part, buf_start..buf_start + len));
        }
    }
    for &(target, cell) in &pointer_of {
        at.pointers.insert(target, cell_starts[cell]);
    }
    for &row in &ordered_row_stubs {
        at.row_stubs[row as usize] = 16 * u64::from(at.row_slot(row));
    }

    // Pass 2: allocate bands once and emit stubs + pointer cells.
    let mut text =
        vec![0u8; usize::try_from(text_base + text_placed.len).map_err(|e| e.to_string())?];
    pass2::fill_trap(arch, &mut text);
    let mut data =
        vec![0u8; usize::try_from(data_base + data_placed.len).map_err(|e| e.to_string())?];
    let stub_fixups = match arch {
        Arch::X86_64 => ordered_row_stubs.len(),
        Arch::Aarch64 => 2 * ordered_row_stubs.len(),
    };
    let mut text_fixups = Vec::with_capacity(stub_fixups + text_fixups_cap);
    let mut data_fixups = Vec::with_capacity(pointer_cells.len() + data_fixups_cap);
    let mut words = Vec::new();

    // Emit one indirect-jump stub in `.text` for each runtime row called through a
    // direct PLT/PC-relative branch (e.g. LLVM PIC calls / synthesized libcalls).
    emit_stubs(arch, &at, &ordered_row_stubs, &mut text, &mut text_fixups)?;

    for (cell, &start) in data_cells.iter().zip(&cell_starts) {
        let DataCell::Pointer(target) = *cell else {
            continue;
        };
        match target {
            Target::Absolute(value) => {
                let at_byte = (start - slots) as usize;
                data[at_byte..at_byte + 8].copy_from_slice(&value.to_le_bytes());
            }
            target => {
                let (band, offset) = at.place(target)?;
                data_fixups.push(Fixup {
                    site: offset32(start, "data")?,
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

    // Keep the ranges in the linked image. The member objects still own their input bytes.
    let mut next_layout = if retain_layout {
        let objects = loaded.expect("retained layout requires loaded members");
        let mut ranges =
            FxHashMap::with_capacity_and_hasher(kept_sections.len(), Default::default());
        for spec in &kept_sections {
            let member = &objects[spec.part.0];
            let section = member.header.section_at(spec.part.1);
            ranges.insert(
                (Arc::as_ptr(member) as usize, section.index as usize),
                (spec.band, spec.buf_start..spec.buf_start + spec.len),
            );
        }
        for (part, range) in deduped_sections {
            let member = &objects[part.0];
            let section = member.header.section_at(part.1);
            ranges.insert(
                (Arc::as_ptr(member) as usize, section.index as usize),
                (Band::Data, range),
            );
        }
        Some(Layout::new(objects, ranges))
    } else {
        None
    };

    // Freeze Pass-1 state for lock-free parallel Pass 2.
    let resolved = ResolvedLink {
        headers,
        globals,
        at,
        imports,
        hosts,
    };

    let pass2::RelocatedPass {
        text_align: pass_align,
        applied,
    } = relocate_pass(
        arch,
        &resolved,
        loaded,
        load_member,
        retain_layout,
        slots,
        &kept_sections,
        &mut text,
        &mut data,
        &mut text_fixups,
        &mut data_fixups,
        &mut words,
    )?;
    text_align = text_align.max(pass_align);

    // Two names of one function keep the least.
    spans.sort_unstable_by(|a, b| (a.0, a.2).cmp(&(b.0, b.2)));
    spans.dedup_by_key(|span| span.0);

    let mut image = Image {
        header: Header {
            text_align: offset32(text_align, "text alignment")?,
            data_align: offset32(data_align, "data alignment")?,
            ..header
        },
        imports: match imports {
            Imports::Rows => ordered_rows,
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
        let (band, address) = resolved.at.place(resolved.resolve(object, symbol, 0)?)?;
        let idx = spans
            .binary_search_by_key(&address, |&(start, _, _)| start)
            .map_err(|_| "activation has no function span")?;
        if band != Band::Text || spans[idx].1 == 0 {
            return refuse("activation has no executable text");
        }
        spans[idx].2 = hirsel_mod::ACTIVATOR;
    }
    let mut free = 0;
    for (start, size, name) in spans {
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
        let (band, offset) = resolved.at.place(resolved.resolve(object, symbol, 0)?)?;
        if band != Band::Text {
            return refuse(format_args!("entry {} is not code", root.symbol));
        }
        let descriptor = root
            .descriptor
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}$static", root.symbol));
        let descriptor_key = PrehashedName::from_bytes(descriptor.as_bytes());
        let descriptor = match resolved.globals.get(&descriptor_key) {
            Some(&(object, symbol, _)) => {
                resolved.at.place(resolved.resolve(object, symbol, 0)?)?.1 as u32
            }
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
        local_callables(&resolved, &mut image)?;
    }
    let mut host_names = vec![String::new(); resolved.at.row_count as usize];
    for (name, &import) in &resolved.hosts {
        if let Some(slot) = resolved.at.row_slot_opt(import) {
            host_names[slot as usize] = String::from_utf8_lossy(name.bytes).into_owned();
        }
    }
    let mut image = image.map_text(|text| {
        if retain_layout {
            Text::shared(text)
        } else {
            Text::owned(text)
        }
    });
    if let Some(next) = &mut next_layout {
        let names = layout::Names {
            defined: resolved
                .globals
                .iter()
                .map(|(name, &(object, symbol, _))| (name.bytes.into(), (object, symbol.0)))
                .collect(),
            shared: shared.into_iter().map(Into::into).collect(),
        };
        next.refused = refused;
        next.remember(roots, &image, resolved.at, applied, names);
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
            Imports::Host => host_names,
        },
        words,
    })
}
