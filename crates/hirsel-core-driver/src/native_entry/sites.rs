//! SITES revision2: the linker owns site ordinals, never their load address.
use super::*;
use cranelift_object::object as emitted_object;
use object::{Object as _, ObjectSymbol as _};

use hirsel_core_ir::source::{ItemSource, site_item_symbol, site_symbol};
use object::ObjectSection as _;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Whether `section` is loaded with the image: every Mach-O section but the
/// debug ones is.
fn allocatable<'data>(section: &impl object::ObjectSection<'data>) -> bool {
    match section.flags() {
        object::SectionFlags::Elf { sh_flags, .. } => sh_flags.0 & object::elf::SHF_ALLOC.0 != 0,
        object::SectionFlags::MachO { flags, .. } => flags.0 & object::macho::S_ATTR_DEBUG.0 == 0,
        _ => false,
    }
}

/// `name` as Hirsel defines it: a Mach-O object's names carry a leading `_`.
fn link_name(format: hirsel_core_layout::ObjectFormat, name: &[u8]) -> &[u8] {
    match format {
        hirsel_core_layout::ObjectFormat::Elf => name,
        hirsel_core_layout::ObjectFormat::MachO => name.strip_prefix(b"_").unwrap_or(name),
    }
}

#[derive(Clone, Copy, Default)]
pub struct RuntimeUses {
    pub(crate) spawns_units: bool,
    pub(crate) reads_secret: bool,
    pub(crate) reads_seat: bool,
    /// True when every scanned link input object was inspected and none
    /// references `hirsel_core_launch_word`, `hirsel_core_prepare_fields`, or
    /// `hirsel_core_serving_fields`. Defaults to `false` (fail-closed).
    pub(crate) no_launch_digest: bool,
}

/// Keep the runtime binders used by the actual link inputs and report which
/// optional runtime entry points they reference. The separate DWARF object is already
/// bound against the complete source map.
/// With the key of `sources` (`recipe_build::bind_annexes`) a resident
/// compiler remembers the result by that key and what the inputs reference.
pub(crate) fn runtime_sources(
    sources: &SourceMap,
    map: Option<hirsel_core_ids::ContentHash>,
    members: &[crate::native::link_input::Member],
    keys: &[(hirsel_core_ids::ContentHash, u64)],
) -> std::io::Result<(std::sync::Arc<SourceMap>, RuntimeUses)> {
    runtime_sources_checked(sources, map, keys, |index| Ok(&members[index]))
}

pub(crate) fn runtime_sources_checked<B: AsRef<[u8]>>(
    sources: &SourceMap,
    map: Option<hirsel_core_ids::ContentHash>,
    keys: &[(hirsel_core_ids::ContentHash, u64)],
    read: impl FnMut(usize) -> std::io::Result<B>,
) -> std::io::Result<(std::sync::Arc<SourceMap>, RuntimeUses)> {
    let scans = scan_inputs(keys, read)?;
    let digests: Vec<_> = scans.iter().map(|scan| scan.digest).collect();
    let key = map.map(|map| (map, digests.clone()));
    crate::working_sets::RUNTIME_SOURCES.get_or(key, || {
        // A resident compiler that rebased its map carries over what it kept
        // of the previous map for the same inputs.
        let rebased = map
            .and_then(crate::source_delta::transition)
            .and_then(|transition| {
                let (prior, uses) =
                    crate::working_sets::RUNTIME_SOURCES.get(&(transition.from, digests))?;
                Some((rebase(sources, &scans, &prior, &transition)?, uses))
            });
        Ok(rebased.unwrap_or_else(|| filter(sources, &scans)))
    })
}

/// Bind only the planned source items used by the cold link.
pub(crate) fn runtime_sources_planned<B: AsRef<[u8]>>(
    plan: &crate::source_delta::SourcePlan,
    map: Option<hirsel_core_ids::ContentHash>,
    keys: &[(hirsel_core_ids::ContentHash, u64)],
    read: impl FnMut(usize) -> std::io::Result<B>,
) -> std::io::Result<(std::sync::Arc<SourceMap>, RuntimeUses)> {
    let scans = scan_inputs(keys, read)?;
    let key = map.map(|map| (map, scans.iter().map(|scan| scan.digest).collect()));
    crate::working_sets::RUNTIME_SOURCES.get_or(key, || {
        let uses = runtime_uses(&scans);
        let has_items = plan.has_items();
        let names = names(&scans);
        let mut sources = plan.project(|item| names.contains(site_symbol(item).as_bytes()));
        if has_items {
            keep_used_files(&mut sources);
        }
        Ok((std::sync::Arc::new(sources), uses))
    })
}

fn scan_inputs<B: AsRef<[u8]>>(
    keys: &[(hirsel_core_ids::ContentHash, u64)],
    mut read: impl FnMut(usize) -> std::io::Result<B>,
) -> std::io::Result<Vec<Referenced>> {
    keys.iter()
        .enumerate()
        .map(|(index, key)| {
            crate::working_sets::REFERENCED.get_or(Some(*key), || referenced(read(index)?.as_ref()))
        })
        .collect()
}

/// The link names of every code descriptor the inputs define, sorted: the
/// index a recording entry gives the runtime, which finds a spawned
/// helper's entry identity by its code word (docs/recording.md).
/// With them the link's spawn table: each spawnable function's descriptor
/// name with the name of its `(X, R)`'s spawn entry, joined from the
/// markers the function's object defines to the entries the spawn sites'
/// objects define. None unless `indexed`.
pub(super) fn descriptors(
    indexed: bool,
    members: &[crate::native::link_input::Member],
    keys: &[(hirsel_core_ids::ContentHash, u64)],
) -> std::io::Result<Descriptors> {
    let mut names = BTreeSet::new();
    let mut spawnables = BTreeSet::new();
    let mut entries = BTreeSet::new();
    for (n, key) in keys.iter().enumerate().filter(|_| indexed) {
        let scan =
            crate::working_sets::REFERENCED.get_or(Some(*key), || referenced(&members[n]))?;
        names.extend(scan.descriptors.iter().cloned());
        spawnables.extend(scan.spawnables.iter().cloned());
        entries.extend(scan.entries.iter().cloned());
    }
    let spawns = spawnables
        .into_iter()
        .filter(|(descriptor, entry)| names.contains(descriptor) && entries.contains(entry))
        .collect();
    Ok(Descriptors {
        names: names.into_iter().collect(),
        spawns,
    })
}

/// The link's descriptor index and spawn table, by link names.
#[derive(Default)]
pub(crate) struct Descriptors {
    pub(crate) names: Vec<Vec<u8>>,
    /// `(descriptor, spawn entry)`, one row per spawnable function.
    pub(crate) spawns: Vec<(Vec<u8>, Vec<u8>)>,
}

/// [`filter`]'s result for `sources` from its result `prior` for the map
/// `transition` was rebased from: none when the files it keeps would change.
fn rebase(
    sources: &SourceMap,
    scans: &[Referenced],
    prior: &SourceMap,
    transition: &crate::source_delta::Transition,
) -> Option<std::sync::Arc<SourceMap>> {
    if sources.items.is_empty() {
        return None;
    }
    let names = names(scans);
    // The kept files, in map order, are a subsequence of the map's.
    let mut kept = prior.files.iter().enumerate().peekable();
    let numbers: Vec<Option<u32>> = sources
        .files
        .iter()
        .map(|file| {
            let (index, _) = kept.next_if(|(_, kept)| kept.path == file.path)?;
            Some(index as u32)
        })
        .collect();
    let mut items = prior.items.clone();
    for item in &transition.removed {
        items.remove(item);
    }
    let mut owners = HashMap::new();
    for item in &transition.bound {
        let named = names.contains(site_symbol(item).as_bytes())
            || hirsel_core_ir::source::numbers_unit_sites(item)
                && *owners
                    .entry(hirsel_core_ir::source::release_site_owner(item))
                    .or_insert_with_key(|owner| names.contains(site_symbol(owner).as_bytes()));
        if named {
            let mut at = sources.items[item];
            at.file = numbers[at.file as usize]?;
            items.insert(item.clone(), at);
        }
    }
    let mut used = vec![false; prior.files.len()];
    for item in items.values() {
        used[item.file as usize] = true;
    }
    used.iter().all(|&used| used).then(|| {
        std::sync::Arc::new(SourceMap {
            files: sources
                .files
                .iter()
                .zip(numbers)
                .filter_map(|(file, number)| number.map(|_| file.clone()))
                .collect(),
            items,
            points: sources.points.clone(),
        })
    })
}

fn names(scans: &[Referenced]) -> HashSet<&[u8]> {
    scans
        .iter()
        .flat_map(|scan| scan.items.iter().map(Vec::as_slice))
        .collect()
}

/// The part of `sources` the inputs reference and their optional runtime uses.
fn filter(sources: &SourceMap, scans: &[Referenced]) -> (std::sync::Arc<SourceMap>, RuntimeUses) {
    let uses = runtime_uses(scans);
    if sources.items.is_empty() {
        return (std::sync::Arc::new(sources.clone()), uses);
    }
    let names = names(scans);
    let named = named_items(sources, &names);
    let mut last_owner = None;
    let retained = sources
        .items
        .iter()
        .zip(named)
        .filter(|((item, _), named)| {
            let item = *item;
            if *named {
                return true;
            }
            if !hirsel_core_ir::source::numbers_unit_sites(item) {
                return false;
            }
            // Numbered items of the same unit share one owner symbol and are
            // adjacent in the source map's item order.
            let owner = (&item.0.package, item.0.modules.as_slice());
            if let Some((prior, used)) = last_owner
                && owner == prior
            {
                return used;
            }
            let used = names.contains(
                site_symbol(&hirsel_core_ir::source::release_site_owner(item)).as_bytes(),
            );
            last_owner = Some((owner, used));
            used
        });
    let retained = retained.map(|(item, _)| item);
    let mut filtered = SourceMap {
        files: sources.files.clone(),
        items: retained.map(|(item, at)| (item.clone(), *at)).collect(),
        points: sources.points.clone(),
    };
    keep_used_files(&mut filtered);
    (std::sync::Arc::new(filtered), uses)
}

fn runtime_uses(scans: &[Referenced]) -> RuntimeUses {
    RuntimeUses {
        spawns_units: scans.iter().any(|scan| scan.uses.spawns_units),
        reads_secret: scans.iter().any(|scan| scan.uses.reads_secret),
        reads_seat: scans.iter().any(|scan| scan.uses.reads_seat),
        no_launch_digest: !scans.is_empty() && scans.iter().all(|scan| scan.uses.no_launch_digest),
    }
}

fn keep_used_files(sources: &mut SourceMap) {
    let mut file_numbers = vec![None; sources.files.len()];
    for item in sources.items.values() {
        file_numbers[item.file as usize] = Some(0);
    }
    let mut next = 0;
    let mut numbers = file_numbers.iter_mut();
    sources.files.retain(|_| {
        let file = numbers.next().expect("a number for each original file");
        if file.is_some() {
            *file = Some(next);
            next += 1;
            true
        } else {
            false
        }
    });
    for item in sources.items.values_mut() {
        item.file = file_numbers[item.file as usize].expect("retained source file");
    }
}

/// Whether each of `sources`' items, in map order, is one of `names` by its
/// own site symbol. The site scan shares the driver's worker budget.
fn named_items(sources: &SourceMap, names: &HashSet<&[u8]>) -> Vec<bool> {
    let items: Vec<&hirsel_core_ids::DefPath> = sources.items.keys().collect();
    let threads = if crate::working_sets::in_link_batch() {
        1
    } else {
        hirsel_guard::jobs()
    };
    let chunk = items.len().div_ceil(threads).max(1024);
    let named = |items: &[&hirsel_core_ids::DefPath]| -> Vec<bool> {
        items
            .iter()
            .map(|item| names.contains(site_symbol(item).as_bytes()))
            .collect()
    };
    if items.len() <= chunk {
        return named(&items);
    }
    std::thread::scope(|scope| {
        let parts: Vec<_> = items
            .chunks(chunk)
            .map(|part| scope.spawn(move || named(part)))
            .collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().expect("a site symbol scan panicked"))
            .collect()
    })
}

/// The site items an input object's allocated sections reference, and
/// whether they call the unit spawn ABI: a function of the object's bytes;
/// and the digest of both.
#[derive(Clone)]
pub(crate) struct Referenced {
    items: std::sync::Arc<[Vec<u8>]>,
    uses: RuntimeUses,
    /// The code descriptors (PROG-9) the object defines, by link name.
    descriptors: std::sync::Arc<[Vec<u8>]>,
    /// The spawnable markers it defines, as `(descriptor, spawn entry)`.
    spawnables: std::sync::Arc<[(Vec<u8>, Vec<u8>)]>,
    /// The spawn entries it defines.
    entries: std::sync::Arc<[Vec<u8>]>,
    digest: hirsel_core_ids::ContentHash,
}

fn referenced(input: &[u8]) -> std::io::Result<Referenced> {
    let mut items = HashSet::new();
    let mut spawns_units = false;
    let mut reads_secret = false;
    let mut reads_seat = false;
    let mut reads_launch_digest = false;
    let object = object::File::parse(input).map_err(std::io::Error::other)?;
    let format = hirsel_native_link::native_debug::object_format(object.format())?;
    let mut descriptors = BTreeSet::new();
    let mut spawnables = BTreeSet::new();
    let mut entries = BTreeSet::new();
    for symbol in object.symbols() {
        if !symbol.is_definition() || !symbol.is_global() {
            continue;
        }
        let Ok(name) = symbol.name_bytes() else {
            continue;
        };
        let name = link_name(format, name);
        if name.ends_with(b"$static") {
            descriptors.insert(name.to_vec());
        } else if name.ends_with(b"$spawn_entry") {
            entries.insert(name.to_vec());
        } else if let Ok(name) = std::str::from_utf8(name)
            && let Some((descriptor, entry)) = hirsel_core_ir::spawnable_parts(name)
        {
            spawnables.insert((descriptor.as_bytes().to_vec(), entry.into_bytes()));
        }
    }
    let descriptors: Vec<_> = descriptors.into_iter().collect();
    let spawnables: Vec<_> = spawnables.into_iter().collect();
    let entries: Vec<_> = entries.into_iter().collect();
    for section in object.sections() {
        if !allocatable(&section) {
            continue;
        }
        for (_, relocation) in section.relocations() {
            let object::RelocationTarget::Symbol(index) = relocation.target() else {
                continue;
            };
            let symbol = object
                .symbol_by_index(index)
                .map_err(std::io::Error::other)?;
            let name = link_name(format, symbol.name_bytes().map_err(std::io::Error::other)?);
            spawns_units |=
                name == b"hirsel_core_spawn_unit" || name == b"hirsel_core_spawn_unit_on";
            reads_secret |= name == b"hirsel_core_stdin_read_secret";
            reads_seat |= name == b"hirsel_core_seat_right";
            reads_launch_digest |= matches!(
                name,
                b"hirsel_core_launch_word"
                    | b"hirsel_core_prepare_fields"
                    | b"hirsel_core_serving_fields"
            );
            if let Some(item) = site_item_symbol(name)
                && !items.contains(item)
            {
                items.insert(item.to_vec());
            }
        }
    }
    let mut items: Vec<_> = items.into_iter().collect();
    items.sort_unstable();
    let digest = hirsel_core_ids::ContentHash::of_parts(
        "hirsel.site-references.v6",
        std::iter::once(
            &[
                u8::from(spawns_units),
                u8::from(reads_secret),
                u8::from(reads_seat),
                u8::from(reads_launch_digest),
            ][..],
        )
        .chain(items.iter().map(Vec::as_slice))
        .chain(std::iter::once(&b"descriptors"[..]))
        .chain(descriptors.iter().map(Vec::as_slice))
        .chain(std::iter::once(&b"spawnables"[..]))
        .chain(
            spawnables
                .iter()
                .flat_map(|(d, e)| [d.as_slice(), e.as_slice()]),
        )
        .chain(std::iter::once(&b"entries"[..]))
        .chain(entries.iter().map(Vec::as_slice)),
    );
    Ok(Referenced {
        items: items.into(),
        uses: RuntimeUses {
            spawns_units,
            reads_secret,
            reads_seat,
            no_launch_digest: !reads_launch_digest,
        },
        descriptors: descriptors.into(),
        spawnables: spawnables.into(),
        entries: entries.into(),
        digest,
    })
}

/// A Place has already encoded its source directory. Consume each item's path
/// as its symbol is defined, freeing the map before writing the object.
pub(crate) fn emit_site_symbols(target: Target, sources: &mut SourceMap) -> Result<Vec<u8>> {
    let mut product = super::object(target)?.finish();
    let starts = sources.site_starts()?;
    let items = std::mem::take(&mut sources.items);
    define_items(
        &mut product.object,
        &starts,
        items.into_iter().map(|(path, at)| (site_symbol(&path), at)),
    );
    crate::working_sets::release_unused_pages();
    product.object.write().map_err(error)
}

pub(super) fn define(
    object: &mut emitted_object::write::Object<'_>,
    sources: &SourceMap,
) -> Result<()> {
    define_items(
        object,
        &sources.site_starts()?,
        sources
            .items
            .iter()
            .map(|(path, &at)| (site_symbol(path), at)),
    );
    Ok(())
}

/// Each item's symbol is its first site word: its file's first site plus the
/// item's offset in that file. A Mach-O entry also defines the origin its
/// units measure their site words from.
fn define_items(
    object: &mut emitted_object::write::Object<'_>,
    starts: &[u64],
    items: impl Iterator<Item = (String, ItemSource)>,
) {
    if object.format() == emitted_object::BinaryFormat::MachO {
        absolute(
            object,
            hirsel_core_ir::source::SITES_ORIGIN_SYMBOL.into(),
            0,
        );
    }
    for (name, binding) in items {
        let site = starts[binding.file as usize] + u64::from(binding.file_offset);
        absolute(object, name, site);
    }
}

pub(super) fn define_release(
    object: &mut emitted_object::write::Object<'_>,
    sources: &SourceMap,
    bindings: &[hirsel_core_ir::source::ReleaseSite],
) -> Result<()> {
    if bindings.is_empty() {
        return Ok(());
    }
    let starts = sources.site_starts()?;
    for binding in bindings {
        if let Some(item) = sources.items.get(&binding.item) {
            absolute(
                object,
                hirsel_core_ir::source::release_site_symbol(
                    &binding.item,
                    binding.ordinal,
                    binding.partition,
                ),
                starts[item.file as usize] + u64::from(item.file_offset) + u64::from(binding.start),
            );
        }
    }
    Ok(())
}

fn absolute(object: &mut emitted_object::write::Object<'_>, name: String, value: u64) {
    // `object` prefixes only text, data and TLS names, so a Mach-O absolute
    // symbol takes its leading `_` here, as the code referring to it does.
    let mut name = name.into_bytes();
    if let Some(prefix) = object.mangling().global_prefix() {
        name.insert(0, prefix);
    }
    object.add_symbol(emitted_object::write::Symbol {
        name,
        value,
        size: 0,
        kind: emitted_object::SymbolKind::Unknown,
        scope: emitted_object::SymbolScope::Linkage,
        weak: false,
        section: emitted_object::write::SymbolSection::Absolute,
        // A Mach-O linkage-scope symbol is private extern already.
        flags: match object.format() {
            emitted_object::BinaryFormat::MachO => emitted_object::SymbolFlags::None,
            _ => emitted_object::SymbolFlags::Elf {
                st_info: emitted_object::elf::STB_GLOBAL << 4,
                st_other: emitted_object::elf::STV_HIDDEN,
            },
        },
    });
}

pub fn check_linked_sites(bytes: &[u8]) -> Result<()> {
    let file = object::File::parse(bytes).map_err(error)?;
    let format = hirsel_native_link::native_debug::object_format(file.format()).map_err(error)?;
    let is_site = |name: &str| link_name(format, name.as_bytes()).starts_with(b"hirsel_core_site_");
    let sites: std::collections::HashMap<_, _> = file
        .dynamic_symbols()
        .filter_map(|s| {
            s.name()
                .ok()
                .filter(|n| is_site(n))
                .map(|name| (s.index(), name))
        })
        .collect();
    if let Some(relocations) = file.dynamic_relocations() {
        for (_, relocation) in relocations {
            if let object::RelocationTarget::Symbol(index) = relocation.target()
                && let Some(name) = sites.get(&index)
            {
                return Err(format!("dynamic relocation against site symbol {name}"));
            }
        }
    }
    // The external linker must preserve the absolute definitions. This also
    // catches a section-relative definition reduced to a nameless RELATIVE.
    for symbol in file.symbols() {
        if let Ok(name) = symbol.name()
            && is_site(name)
            && symbol.section() != object::SymbolSection::Absolute
        {
            return Err(format!("linked site symbol {name} is not absolute"));
        }
    }
    if let object::File::MachO64(file) = file {
        check_chained_rebases(&file, bytes)?;
    }
    Ok(())
}

fn check_chained_rebases(file: &object::read::macho::MachOFile64<'_>, bytes: &[u8]) -> Result<()> {
    use object::ObjectSegment as _;
    use object::read::macho::Fixup;

    let endian = file.endian();
    let mut commands = file.macho_load_commands().map_err(error)?;
    while let Some(command) = commands.next().map_err(error)? {
        let Some(command) = command.dyld_chained_fixups().map_err(error)? else {
            continue;
        };
        let segments: Vec<_> = file.segments().collect();
        let base = segments
            .iter()
            .find(|segment| segment.name_bytes() == Ok(Some(b"__TEXT")))
            .ok_or("Mach-O chained fixups have no __TEXT image base")?
            .address();
        let fixups = command.chained_fixups(endian, bytes).map_err(error)?;
        for chain in fixups.segments(endian).map_err(error)? {
            let chain = chain.map_err(error)?;
            let segment = segments
                .get(chain.index() as usize)
                .ok_or("Mach-O chained fixups name a missing segment")?;
            for entry in chain.fixups(endian, base, segment.data().map_err(error)?) {
                let (offset, fixup) = entry.map_err(error)?;
                // Absolute targets below the base wrap when object converts
                // them to image offsets. Dyld would slide the site's value.
                if let Fixup::Rebase(rebase) = fixup
                    && base.checked_add(rebase.target_offset).is_none()
                {
                    let address = segment.address().saturating_add(offset);
                    let target = base.wrapping_add(rebase.target_offset);
                    return Err(format!(
                        "Mach-O chained rebase at {address:#x} targets {target:#x} below image base {base:#x}"
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    #[test]
    fn cold_source_plan_preserves_owner_aliases_and_file_ranks() {
        use crate::source_delta::{prepare, site_item, unit_item};
        use emitted_object as writer;
        use hirsel_core_ids::ContentHash;
        use hirsel_core_ir::source::{ItemSource, release_site_owner};

        let digest = ContentHash([7; 32]);
        let points = BTreeMap::from([
            (
                "a.hirsel".into(),
                (digest, BTreeSet::from([(1, 1), (2, 1)])),
            ),
            (
                "b.hirsel".into(),
                (digest, BTreeSet::from([(3, 1), (4, 1)])),
            ),
            (
                "c.hirsel".into(),
                (digest, (5..4101).map(|line| (line, 1)).collect()),
            ),
        ]);
        let original = [("a.hirsel".into(), 1, 1)];
        let relocated = [("b.hirsel".into(), 4, 1), ("b.hirsel".into(), 3, 1)];
        let unused: Vec<_> = (5..4101).map(|line| ("c.hirsel".into(), line, 1)).collect();
        let unused_anchors: Vec<_> = (0..4096).map(|index| (index, index)).collect();
        let make_plan = || {
            prepare(
                points.clone(),
                [
                    ("main".into(), &original[..], &[(0, 0)][..]),
                    ("main".into(), &relocated[..], &[(0, 0), (12, 1)][..]),
                    ("unused".into(), &unused[..], &unused_anchors[..]),
                ]
                .into_iter(),
            )
            .unwrap()
        };
        let direct = site_item("a.hirsel", 2, 1);
        let first = unit_item("main", "0".into());
        let next = unit_item("main", "12".into());
        let owner = release_site_owner(&first);
        let mut object = writer::write::Object::new(
            writer::BinaryFormat::Elf,
            writer::Architecture::X86_64,
            writer::Endianness::Little,
        );
        let data = object.add_section(vec![], b".data".to_vec(), writer::SectionKind::Data);
        object.section_mut(data).set_data(vec![0; 16], 8);
        for (i, item) in [direct.clone(), owner].into_iter().enumerate() {
            let symbol = object.add_symbol(writer::write::Symbol {
                name: site_symbol(&item).into_bytes(),
                value: 0,
                size: 0,
                kind: writer::SymbolKind::Unknown,
                scope: writer::SymbolScope::Linkage,
                weak: false,
                section: writer::write::SymbolSection::Undefined,
                flags: writer::SymbolFlags::None,
            });
            object
                .add_relocation(
                    data,
                    writer::write::Relocation {
                        offset: i as u64 * 8,
                        symbol,
                        addend: 0,
                        flags: writer::RelocationFlags::Generic {
                            kind: writer::RelocationKind::Absolute,
                            encoding: writer::RelocationEncoding::Generic,
                            size: 64,
                        },
                    },
                )
                .unwrap();
        }
        let bytes = object.write().unwrap();
        let keys = [(
            ContentHash::of_bytes(&bytes),
            crate::store::checksum(&bytes),
        )];
        let members = [std::sync::Arc::from(bytes)];
        let plan = make_plan();
        use crate::meter::trace;
        trace::begin();
        let (actual, _) =
            runtime_sources_planned(&plan, None, &keys, |index| Ok(&members[index])).unwrap();
        let retained = trace::work("source items retained");
        trace::finish();
        assert_eq!(retained, 3);

        let eager = make_plan().finish();
        assert_eq!(eager.items.len(), 8198);
        use hirsel_native_link::native_debug::SourceBindings;
        for (item, binding) in &eager.items {
            assert_eq!(plan.item(item), Some(*binding));
        }
        assert_eq!(plan.item(&unit_item("unused", "040".into())), None);
        let member_entries: Vec<_> = members
            .iter()
            .cloned()
            .map(crate::store::Entry::Pending)
            .collect();
        let (prior, _) = runtime_sources(&eager, None, &member_entries, &keys).unwrap();
        assert_eq!(actual.files, prior.files);
        assert_eq!(actual.points, prior.points);
        assert_eq!(actual.items, prior.items);
        assert_eq!(
            actual.items,
            BTreeMap::from([
                (
                    direct,
                    ItemSource {
                        file: 0,
                        file_offset: 1
                    }
                ),
                (
                    first,
                    ItemSource {
                        file: 1,
                        file_offset: 1
                    }
                ),
                (
                    next,
                    ItemSource {
                        file: 1,
                        file_offset: 0
                    }
                ),
            ])
        );
    }

    #[test]
    fn absolute_site_symbols_and_section_relative_refusal() {
        use emitted_object as writer;
        for architecture in [writer::Architecture::X86_64, writer::Architecture::Aarch64] {
            let mut object = writer::write::Object::new(
                writer::BinaryFormat::Elf,
                architecture,
                writer::Endianness::Little,
            );
            let path = hirsel_core_ids::DefPath::core("site_binding");
            let sources = SourceMap {
                points: Default::default(),
                files: vec![hirsel_core_ir::source::SourceFile {
                    path: "site.hirsel".into(),
                    digest: hirsel_core_ids::ContentHash([0; 32]),
                    text: String::new(),
                }],
                items: std::collections::BTreeMap::from([(
                    path.clone(),
                    hirsel_core_ir::source::ItemSource {
                        file: 0,
                        file_offset: 0,
                    },
                )]),
            };
            let name = site_symbol(&path);
            assert_eq!(
                named_items(&sources, &HashSet::from([name.as_bytes()])),
                [true]
            );
            assert_eq!(named_items(&sources, &HashSet::new()), [false]);
            define(&mut object, &sources).unwrap();
            let bytes = object.write().unwrap();
            let file = object::File::parse(bytes.as_slice()).unwrap();
            let symbol = file
                .symbols()
                .find(|s| s.name().unwrap() == hirsel_core_ir::source::site_symbol(&path))
                .unwrap();
            assert_eq!(symbol.section(), object::SymbolSection::Absolute);
            assert_eq!(symbol.address(), 1);
            assert_eq!(symbol.size(), 0);
            assert_eq!(symbol.scope(), object::SymbolScope::Linkage);
            assert!(
                matches!(symbol.flags(), object::SymbolFlags::Elf { st_info, st_other } if st_info.0 == object::elf::STB_GLOBAL.0 << 4 && st_other.0 == object::elf::STV_HIDDEN.0)
            );
            check_linked_sites(&bytes).unwrap();
            let mut bad = writer::write::Object::new(
                writer::BinaryFormat::Elf,
                architecture,
                writer::Endianness::Little,
            );
            let section = bad.add_section(vec![], b".data".to_vec(), writer::SectionKind::Data);
            bad.section_mut(section).set_data(vec![0; 8], 8);
            bad.add_symbol(writer::write::Symbol {
                name: hirsel_core_ir::source::site_symbol(&path).into_bytes(),
                value: 0,
                size: 8,
                kind: writer::SymbolKind::Data,
                scope: writer::SymbolScope::Linkage,
                weak: false,
                section: writer::write::SymbolSection::Section(section),
                flags: writer::SymbolFlags::None,
            });
            let bytes = bad.write().unwrap();
            assert!(
                check_linked_sites(&bytes)
                    .unwrap_err()
                    .contains("is not absolute")
            );
        }
    }

    /// A Mach-O C name `x` is the symbol `_x`, which is what the code naming a
    /// site refers to; an unprefixed definition leaves every site undefined at
    /// the link.
    #[test]
    fn macho_site_symbols_take_the_global_prefix() {
        let mut object = emitted_object::write::Object::new(
            emitted_object::BinaryFormat::MachO,
            emitted_object::Architecture::Aarch64,
            emitted_object::Endianness::Little,
        );
        let path = hirsel_core_ids::DefPath::core("site_binding");
        let sources = SourceMap {
            points: Default::default(),
            files: vec![hirsel_core_ir::source::SourceFile {
                path: "site.hirsel".into(),
                digest: hirsel_core_ids::ContentHash([0; 32]),
                text: String::new(),
            }],
            items: std::collections::BTreeMap::from([(
                path.clone(),
                hirsel_core_ir::source::ItemSource {
                    file: 0,
                    file_offset: 0,
                },
            )]),
        };
        define(&mut object, &sources).unwrap();
        let bytes = object.write().unwrap();
        let file = object::File::parse(bytes.as_slice()).unwrap();
        let name = format!("_{}", hirsel_core_ir::source::site_symbol(&path));
        let symbol = file.symbols().find(|s| s.name() == Ok(name.as_str()));
        assert_eq!(
            symbol.map(|s| s.section()),
            Some(object::SymbolSection::Absolute),
            "{name}"
        );
        check_linked_sites(&bytes).unwrap();

        let section = object.add_section(
            b"__DATA".to_vec(),
            b"__data".to_vec(),
            emitted_object::SectionKind::Data,
        );
        object.section_mut(section).set_data(vec![0; 8], 8);
        let relative = "_hirsel_core_site_relative";
        object.add_symbol(emitted_object::write::Symbol {
            name: relative.as_bytes().to_vec(),
            value: 0,
            size: 8,
            kind: emitted_object::SymbolKind::Unknown,
            scope: emitted_object::SymbolScope::Linkage,
            weak: false,
            section: emitted_object::write::SymbolSection::Section(section),
            flags: emitted_object::SymbolFlags::None,
        });
        assert_eq!(
            check_linked_sites(&object.write().unwrap()).unwrap_err(),
            format!("linked site symbol {relative} is not absolute")
        );
    }

    #[test]
    fn launch_digest_relocation_scan_tracks_runtime_symbols() {
        use emitted_object as writer;

        let make_object = |reloc_symbol: Option<&[u8]>| -> Vec<u8> {
            let mut object = writer::write::Object::new(
                writer::BinaryFormat::Elf,
                writer::Architecture::X86_64,
                writer::Endianness::Little,
            );
            let text = object.add_section(vec![], b".text".to_vec(), writer::SectionKind::Text);
            object.section_mut(text).set_data(vec![0; 16], 16);
            if let Some(name) = reloc_symbol {
                let symbol = object.add_symbol(writer::write::Symbol {
                    name: name.to_vec(),
                    value: 0,
                    size: 0,
                    kind: writer::SymbolKind::Text,
                    scope: writer::SymbolScope::Linkage,
                    weak: false,
                    section: writer::write::SymbolSection::Undefined,
                    flags: writer::SymbolFlags::None,
                });
                object
                    .add_relocation(
                        text,
                        writer::write::Relocation {
                            offset: 0,
                            symbol,
                            addend: 0,
                            flags: writer::RelocationFlags::Generic {
                                kind: writer::RelocationKind::Relative,
                                encoding: writer::RelocationEncoding::Generic,
                                size: 32,
                            },
                        },
                    )
                    .unwrap();
            }
            object.write().unwrap()
        };

        let plain = referenced(&make_object(None)).unwrap();
        assert!(plain.uses.no_launch_digest);
        assert!(runtime_uses(&[plain.clone()]).no_launch_digest);
        assert!(
            !runtime_uses(&[]).no_launch_digest,
            "empty scan must fail closed"
        );

        let spawn_only = referenced(&make_object(Some(b"hirsel_core_spawn_unit"))).unwrap();
        assert!(spawn_only.uses.spawns_units);
        assert!(spawn_only.uses.no_launch_digest);
        assert!(runtime_uses(&[plain.clone(), spawn_only]).no_launch_digest);

        for digest_symbol in [
            b"hirsel_core_launch_word".as_slice(),
            b"hirsel_core_prepare_fields".as_slice(),
            b"hirsel_core_serving_fields".as_slice(),
        ] {
            let reader = referenced(&make_object(Some(digest_symbol))).unwrap();
            assert!(
                !reader.uses.no_launch_digest,
                "{} must clear no_launch_digest",
                String::from_utf8_lossy(digest_symbol)
            );
            assert_ne!(reader.digest, plain.digest);
            assert!(
                !runtime_uses(&[plain.clone(), reader]).no_launch_digest,
                "any digest-reading member must clear combined no_launch_digest"
            );
        }
    }
}
