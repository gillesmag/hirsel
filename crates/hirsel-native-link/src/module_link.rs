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
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
mod member;
pub use member::LinkMember;
use member::{MemberHeader, Section};
mod tables;
use tables::{
    HeaderStore, Placement, PrehashedMap, PrehashedName, ResolvedLink, chunk_size_for,
    fx_hash_bytes, parallel_in_order, resolve_symbol,
};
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

/// The relocations of one section and the fixups they produced, as ranges of
/// the link's reference and fixup sequences.
struct Applied {
    references: std::ops::Range<usize>,
    text_fixups: std::ops::Range<usize>,
    data_fixups: std::ops::Range<usize>,
}

fn refuse<T>(reason: impl std::fmt::Display) -> Result<T, String> {
    Err(reason.to_string())
}

mod relocation;
use relocation::Use;
mod pass2;
use pass2::{KeptSectionSpec, emit_stubs, fill_trap, relocate_pass};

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
) -> Result<Image, String>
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
    image: Image,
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
    let expected = expected_arch(header.target.arch());
    for member in objects {
        check_member_target(&member.header, header.target, expected)?;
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
    // A strong definition replaces a weak one; among weak ones the first holds.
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
                Some(_) if symbol.weak() => {}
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
            &globals,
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
                &globals,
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

    let mut total_references = 0usize;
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
        total_references += section.relocations.len();
        for relocation in &*section.relocations {
            let reference = relocation::resolve_relocation_with(
                headers,
                |obj, sym, addend| {
                    resolve_symbol(
                        headers,
                        &globals,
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

    let ordered_rows = at.finalize_rows();
    let ordered_row_stubs = at.finalize_row_stubs();
    let ordered_pointers = at.finalize_pointers();

    // Pass 1: assign exact band offsets in `(object, section)` order and gather spans.
    let slots = 8 * u64::from(at.row_count);
    let mut text_cap = 0usize;
    let mut data_cap = 8 * ordered_pointers.len();
    let (mut text_align, mut data_align) = (64u64, 64u64);
    let mut kept_sections: Vec<KeptSectionSpec> = Vec::new();
    let mut dedup_rodata: FxHashMap<(u64, usize, ContentHash), (u64, usize)> = FxHashMap::default();
    let mut deduped_sections: Vec<(Part, std::ops::Range<usize>)> = Vec::new();
    let mut shared_data_starts: FxHashSet<usize> = FxHashSet::default();
    let mut spans: Vec<(u64, u64, &str)> = Vec::new();
    for object in 0..headers.len() {
        let file = headers.get(object);
        for (pos, section) in file.sections().iter().enumerate() {
            let part = (object, pos);
            let Some(band) = at.band_of(part) else {
                continue;
            };
            let align = section.align.max(1);
            let len = section.band_len(band);
            match band {
                Band::Text => {
                    text_align = text_align.max(align);
                    let start = text_cap.next_multiple_of(align as usize);
                    at.set_start(part, start as u64);
                    kept_sections.push(KeptSectionSpec {
                        part,
                        band,
                        buf_start: start,
                        len,
                    });
                    text_cap = start + len;
                    for function in &*section.functions {
                        if function.size != 0 {
                            let name =
                                std::str::from_utf8(file.symbol_name(file.symbol(function.name)?))
                                    .map_err(|e| e.to_string())?;
                            spans.push((start as u64 + function.address, function.size, name));
                        }
                    }
                }
                Band::Data => {
                    if let Some(digest) = section.dedup_digest
                        && let Some(&(canonical_start, canonical_buf_start)) =
                            dedup_rodata.get(&(align, len, digest))
                    {
                        at.set_start(part, canonical_start);
                        if retain_layout {
                            shared_data_starts.insert(canonical_buf_start);
                            deduped_sections
                                .push((part, canonical_buf_start..canonical_buf_start + len));
                        }
                        continue;
                    }
                    data_align = data_align.max(align);
                    let start = (slots as usize + data_cap).next_multiple_of(align as usize);
                    let buf_start = start - slots as usize;
                    at.set_start(part, start as u64);
                    if let Some(digest) = section.dedup_digest {
                        dedup_rodata.insert((align, len, digest), (start as u64, buf_start));
                    }
                    kept_sections.push(KeptSectionSpec {
                        part,
                        band,
                        buf_start,
                        len,
                    });
                    data_cap = buf_start + len;
                }
            }
        }
    }

    let stub_size = match arch {
        Arch::X86_64 => 6,
        Arch::Aarch64 => 12,
    };
    let mut stub_offsets = Vec::with_capacity(ordered_row_stubs.len());
    for &row in &ordered_row_stubs {
        let start = text_cap.next_multiple_of(16);
        at.row_stubs[row as usize] = start as u64;
        stub_offsets.push((row, start));
        text_cap = start + stub_size;
    }

    // Pass 2: allocate bands once and emit stubs + pointer slots.
    let mut text = vec![0u8; text_cap];
    let mut data = vec![0u8; data_cap];
    let stub_fixups = match arch {
        Arch::X86_64 => ordered_row_stubs.len(),
        Arch::Aarch64 => 2 * ordered_row_stubs.len(),
    };
    let mut text_fixups = Vec::with_capacity(stub_fixups + text_fixups_cap);
    let mut data_fixups = Vec::with_capacity(ordered_pointers.len() + data_fixups_cap);
    let mut words = Vec::new();

    // Emit one indirect-jump stub in `.text` for each runtime row called through a
    // direct PLT/PC-relative branch (e.g. LLVM PIC calls / synthesized libcalls).
    let text_sections_end = kept_sections
        .iter()
        .rev()
        .find(|s| s.band == Band::Text)
        .map_or(0, |s| s.buf_start + s.len);
    emit_stubs(
        arch,
        &at,
        &stub_offsets,
        stub_size,
        text_sections_end,
        &mut text,
        &mut text_fixups,
    )?;

    for &target in &ordered_pointers {
        let slot = at.pointers[&target];
        let site = offset32(slots + 8 * u64::from(slot), "data")?;
        match target {
            Target::Absolute(value) => {
                let at_byte = (u64::from(site) - slots) as usize;
                data[at_byte..at_byte + 8].copy_from_slice(&value.to_le_bytes());
            }
            target => {
                let (band, offset) = at.place(target)?;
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

    // For retained dev links, populate pristine sections and snapshot `Layout` before relocating.
    let mut next_layout = if retain_layout {
        let objects = loaded.expect("retained layout requires loaded members");
        let mut ranges =
            FxHashMap::with_capacity_and_hasher(kept_sections.len(), Default::default());
        let mut text_cursor = 0usize;
        for spec in &kept_sections {
            let member = &objects[spec.part.0];
            let section = member.header.section_at(spec.part.1);
            match spec.band {
                Band::Text => {
                    fill_trap(arch, &mut text[text_cursor..spec.buf_start]);
                    layout::copy_retained_section(
                        layout.as_deref(),
                        &mut ranges,
                        &mut text[spec.buf_start..spec.buf_start + spec.len],
                        spec.buf_start..spec.buf_start + spec.len,
                        spec.band,
                        member,
                        section,
                    )?;
                    text_cursor = spec.buf_start + spec.len;
                }
                Band::Data => {
                    layout::copy_retained_section(
                        layout.as_deref(),
                        &mut ranges,
                        &mut data[spec.buf_start..spec.buf_start + spec.len],
                        spec.buf_start..spec.buf_start + spec.len,
                        spec.band,
                        member,
                        section,
                    )?;
                }
            }
        }
        for (part, range) in deduped_sections {
            let member = &objects[part.0];
            let section = member.header.section_at(part.1);
            ranges.insert(
                (Arc::as_ptr(member) as usize, section.index as usize),
                (Band::Data, range),
            );
        }
        Some(Layout::new(
            objects,
            ranges,
            shared_data_starts,
            &text,
            &data,
        ))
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
        uses,
        applied,
    } = relocate_pass(
        arch,
        &resolved,
        loaded,
        load_member,
        retain_layout,
        slots,
        8 * ordered_pointers.len(),
        text_sections_end,
        total_references,
        &kept_sections,
        &mut text,
        &mut data,
        &mut text_fixups,
        &mut data_fixups,
        &mut words,
    )?;
    text_align = text_align.max(pass_align);

    spans.sort_by_key(|&(start, _, _)| start);
    spans.dedup_by_key(|span| span.0);

    let mut image = Image {
        header: Header {
            text_align: offset32(text_align, "text alignment")?,
            data_align: offset32(data_align, "data alignment")?,
            ..header
        },
        imports: match imports {
            Imports::Rows => ordered_rows.into_iter().map(Import::Row).collect(),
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
        next.remember(roots, &image, resolved.at, uses, applied, names);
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
