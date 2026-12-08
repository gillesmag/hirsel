//! A development program's link for a slab host (Gavel CS-3). It is the same link
//! with its host import policy ([`Imports::Host`]).
use super::*;

/// Link a development program's objects into a slab image whose entry is the
/// generated `main`. Every name no object defines is a host import, which the slab
/// host resolves against its own symbols at load. `launch` is the program's launch
/// section, which its launcher reads before the host runs. Its symbols name no
/// definitions; the caller knows which link name is which instance.
pub fn link_slab(
    target: hirsel_core_layout::Target,
    objects: &[Arc<LinkMember>],
    launch: Vec<u8>,
) -> Result<hirsel_mod::slab::Image, String> {
    Ok(link_host_atoms(target, objects, launch, Imports::Host)?.image)
}

pub(crate) type Sections = Vec<FxHashMap<usize, (bool, u64)>>;
pub struct ExecutableAtoms {
    pub(crate) protected: u64,
    pub image: hirsel_mod::slab::Image,
    pub(crate) sections: Sections,
}

pub(super) fn placements(headers: &HeaderStore<'_>, at: &Placement) -> Sections {
    (0..headers.len())
        .map(|i| {
            headers
                .get(i)
                .sections()
                .iter()
                .enumerate()
                .filter_map(|(j, s)| {
                    let part = (i, j);
                    Some((
                        s.index as usize,
                        (at.band_of(part)? == Band::Text, at.start_of(part)?),
                    ))
                })
                .collect()
        })
        .collect()
}

/// Reproduce the undefined symbols LLD sees before section GC, in input order.
pub fn archive_demands<'a>(objects: &'a [Arc<LinkMember>]) -> Result<Vec<&'a str>, String> {
    let defined: FxHashSet<_> = objects
        .iter()
        .flat_map(|o| {
            o.symbols()
                .iter()
                .filter(|s| s.global() && !s.undefined())
                .map(|s| o.symbol_name(s))
        })
        .collect();
    let mut seen = FxHashSet::default();
    let mut demands = Vec::new();
    for object in objects {
        for symbol in object.symbols().iter().filter(|s| s.undefined()) {
            let name = object.symbol_name(symbol);
            if name.is_empty() || defined.contains(name) {
                continue;
            }
            if symbol.weak() {
                return Err("unsupported weak executable import".to_owned());
            }
            if seen.insert(name) {
                demands.push(std::str::from_utf8(name).map_err(|e| e.to_string())?);
            }
        }
    }
    Ok(demands)
}

pub fn link_executable(
    target: hirsel_core_layout::Target,
    objects: &[Arc<LinkMember>],
) -> Result<ExecutableAtoms, String> {
    link_host_atoms(target, objects, Vec::new(), Imports::Executable)
}

fn link_host_atoms(
    target: hirsel_core_layout::Target,
    objects: &[Arc<LinkMember>],
    launch: Vec<u8>,
    imports: Imports,
) -> Result<ExecutableAtoms, String> {
    let zero = ContentHash([0; 32]);
    let header = Header {
        target,
        backend: hirsel_mod::Backend::Cranelift,
        policy: 0,
        abi: zero,
        compiler: zero,
        coreir: zero,
        text_align: 0,
        data_align: 0,
        density: hirsel_mod::Density::Packed,
    };
    let root = Root {
        role: hirsel_mod::EntryRole::Program,
        identity: Some(zero),
        symbol: "main",
        descriptor: None,
        signature: zero,
        waits: false,
    };
    let Linked {
        image,
        hosts,
        words,
        sections,
        protected,
    } = link_core(header, objects, &[root], Vec::new(), None, None, imports)?;
    Ok(ExecutableAtoms {
        protected,
        sections,
        image: hirsel_mod::slab::Image {
            target,
            text_align: image.header.text_align,
            data_align: image.header.data_align,
            entry: image.entries[0].text,
            text: image.text.into_owned(),
            data: image.data,
            imports: hosts,
            words,
            text_fixups: image.text_fixups,
            data_fixups: image.data_fixups,
            launch,
            symbols: image
                .spans
                .iter()
                .zip(image.names)
                .map(|(span, name)| hirsel_mod::slab::Symbol {
                    start: span.start,
                    len: span.length,
                    name,
                    definition: String::new(),
                })
                .collect(),
        },
    })
}

/// The startup loader seals the import slots, pointer cells and immutable
/// sections with the host's RELRO, leaving application globals writable.
pub(super) fn executable_data(
    headers: &HeaderStore<'_>,
    cells: &[DataCell],
    items: &[cells::Item],
    base: u64,
    alignment: u64,
) -> Result<(cells::Placed, u64), String> {
    let (writable, immutable): (Vec<_>, Vec<_>) = (0..cells.len()).partition(|&i| {
        let DataCell::Section((member, n), _) = cells[i] else {
            return false;
        };
        let section = headers.get(member).section_at(n);
        section.kind == member::SectionKind::Writable || section.name.starts_with(".bss")
    });
    let mut offsets = vec![0; cells.len()];
    let mut place = |indices: &[usize], start: u64| -> Result<u64, String> {
        let items: Vec<_> = indices.iter().map(|&i| items[i]).collect();
        let placed = cells::place(&items, hirsel_mod::Density::Packed, 8)?;
        for (&i, offset) in indices.iter().zip(placed.offsets) {
            offsets[i] = start + offset;
        }
        Ok(start + placed.len)
    };
    let split = (base + place(&immutable, 0)?).next_multiple_of(alignment);
    let len = place(&writable, split - base)?;
    Ok((cells::Placed { offsets, len }, split))
}

pub(super) fn executable_roots(headers: &HeaderStore<'_>, pending: &mut Vec<Part>) {
    let entry = headers.get(0);
    for sym in entry.symbols() {
        if entry.symbol_name(sym) == b"hirsel_code_revision"
            && let SymbolSection::Section(id) = sym.home()
            && let Some(part) = entry.section_pos_opt(id.0)
        {
            pending.push((0, part));
        }
    }
    for i in 0..headers.len() {
        for (j, section) in headers.get(i).sections().iter().enumerate() {
            if section.retained || (i == 0 && crate::executable::named_data(&section.name)) {
                pending.push((i, j));
            }
        }
    }
}
