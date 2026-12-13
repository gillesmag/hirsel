//! Static views and source bindings use the same ELF writer as generated code.
use super::*;
use hirsel_core_layout::{
    ObjectFormat,
    source_positions::{self, SOURCE_ROW_BYTES},
};
use std::mem::offset_of;

const SOURCE_FILES: &str = "__hirsel_source_files";

pub(super) struct Tables {
    pub loaders: Option<DataId>,
    pub foreign_pins: Option<DataId>,
    pub parameters: DataId,
    pub names: DataId,
    pub directories: DataId,
    pub net_rules: DataId,
    pub secret_grants: DataId,
    pub cred_grants: DataId,
    pub env_patterns: DataId,
    pub exec_bindings: DataId,
    pub sources: DataId,
}

pub(super) fn bytes(
    object: &mut ObjectModule,
    name: Option<&str>,
    bytes: Vec<u8>,
    align: u64,
) -> Result<DataId> {
    define(object, name, bytes, align, &[])
}
/// The revision carrier of `revision`, exported as `symbol`: its length word,
/// 32, then its bytes (`hirsel_core_ir::revision_symbol`).
pub(super) fn carrier(
    object: &mut ObjectModule,
    symbol: &str,
    revision: &[u8; 32],
) -> Result<DataId> {
    let mut row = 32u64.to_le_bytes().to_vec();
    row.extend_from_slice(revision);
    define(object, Some(symbol), row, 8, &[])
}
/// The descriptor index of a recording entry that can spawn units: a `u64`
/// count, then the address of each code descriptor `names` gives
/// (`{code, length, revision}` then the identity bytes, PROG-9).
pub(super) fn descriptors(object: &mut ObjectModule, names: &[Vec<u8>]) -> Result<DataId> {
    let mut rows = (names.len() as u64).to_le_bytes().to_vec();
    let mut pointers = Vec::with_capacity(names.len());
    for name in names {
        let name = std::str::from_utf8(name).map_err(error)?;
        let id = object
            .declare_data(name, Linkage::Import, false, false)
            .map_err(error)?;
        pointers.push((u32::try_from(rows.len()).map_err(error)?, id));
        rows.extend_from_slice(&0u64.to_le_bytes());
    }
    define(object, None, rows, 8, &pointers)
}

/// The link's spawn table: a `u64` count, then per row the descriptor's
/// address, its spawn entry's address, and a `u64` flags word
/// (`SPAWN_OPAQUE = 1`, `tape/run/identities.rs`).
pub(super) fn spawns(
    object: &mut ObjectModule,
    rows: &[(Vec<u8>, Vec<u8>)],
    opaque: &std::collections::BTreeSet<Vec<u8>>,
) -> Result<DataId> {
    const SPAWN_OPAQUE: u64 = 1;
    let mut bytes = (rows.len() as u64).to_le_bytes().to_vec();
    let mut pointers = Vec::with_capacity(2 * rows.len());
    for (descriptor, entry) in rows {
        for name in [descriptor, entry] {
            let name = std::str::from_utf8(name).map_err(error)?;
            let id = object
                .declare_data(name, Linkage::Import, false, false)
                .map_err(error)?;
            pointers.push((u32::try_from(bytes.len()).map_err(error)?, id));
            bytes.extend_from_slice(&0u64.to_le_bytes());
        }
        let flags = if opaque.contains(descriptor) {
            SPAWN_OPAQUE
        } else {
            0
        };
        bytes.extend_from_slice(&flags.to_le_bytes());
    }
    define(object, None, bytes, 8, &pointers)
}

pub(super) fn define(
    object: &mut ObjectModule,
    name: Option<&str>,
    bytes: Vec<u8>,
    align: u64,
    pointers: &[(u32, DataId)],
) -> Result<DataId> {
    let local;
    let (name, linkage) = if let Some(name) = name {
        (name, Linkage::Export)
    } else {
        // The next data object's index. The declarations' iterator knows
        // its length; counting it would make an entry of n carriers cost n².
        let declared = object.declarations().get_data_objects();
        let count = match declared.size_hint() {
            (low, Some(high)) if low == high => low,
            _ => declared.count(),
        };
        local = format!("__hirsel_data_{count}");
        (local.as_str(), Linkage::Local)
    };
    let id = object
        .declare_data(name, linkage, false, false)
        .map_err(error)?;
    define_contents(object, id, bytes, align, pointers)?;
    Ok(id)
}

fn define_contents(
    object: &mut ObjectModule,
    id: DataId,
    bytes: Vec<u8>,
    align: u64,
    pointers: &[(u32, DataId)],
) -> Result<()> {
    let mut data = description(bytes, align);
    for &(offset, target) in pointers {
        let reference = object.declare_data_in_data(target, &mut data);
        data.write_data_addr(offset, reference, 0);
    }
    object.define_data(id, &data).map_err(error)
}
fn description(mut bytes: Vec<u8>, align: u64) -> DataDescription {
    if bytes.is_empty() {
        bytes.resize(8, 0);
    }
    let mut data = DataDescription::new();
    data.define(bytes.into_boxed_slice());
    data.set_align(align);
    data
}
fn views<'a>(object: &mut ObjectModule, strings: impl Iterator<Item = &'a str>) -> Result<DataId> {
    let mut rows = Vec::new();
    let mut pointers = Vec::new();
    for string in strings {
        let data = bytes(object, None, string.as_bytes().to_vec(), 1)?;
        pointers.push((rows.len() as u32, data));
        rows.extend_from_slice(&0u64.to_le_bytes());
        rows.extend_from_slice(&(string.len() as u64).to_le_bytes());
    }
    define(object, None, rows, 8, &pointers)
}
pub(super) fn write(
    object: &mut ObjectModule,
    format: ObjectFormat,
    plan: &Plan<'_>,
    sources: &hirsel_core_ir::source::SourceMap,
    linked_sites: bool,
) -> Result<Tables> {
    let mut requirements = Vec::new();
    for (i, p) in plan.parameters.iter().enumerate() {
        if plan.slot_is_sim_net(i, p.kind()) || plan.slot_is_sim_fs(i, p.kind()) {
            // Virtual world-level Net/Dir grants are bound inside the adapter; keep
            // the requirement slot count aligned without requiring host Net rules or openat2.
            requirements.extend_from_slice(
                &u64::from(hirsel_core_ids::launch::GrantKind::Args as u8).to_le_bytes(),
            );
            requirements.extend_from_slice(&0u64.to_le_bytes());
        } else {
            requirements.extend_from_slice(&u64::from(p.kind() as u8).to_le_bytes());
            requirements.extend_from_slice(&p.requirement_index().to_le_bytes());
        }
    }
    let parameters = bytes(object, None, requirements, 8)?;
    let loader_pools: Vec<&str> = hirsel_core_net::bound_loader_pools(plan.parameters).collect();
    let loaders = if loader_pools.is_empty() || plan.replay.is_some() {
        None
    } else {
        let names = views(object, loader_pools.iter().copied())?;
        let mut table = vec![0; 24];
        table[8..16].copy_from_slice(&(loader_pools.len() as u64).to_le_bytes());
        let mut table = description(table, 8);
        let names = object.declare_data_in_data(names, &mut table);
        table.write_data_addr(0, names, 0);
        let sig = signature(object, &[I64, I64], Some(I64));
        let opener = object
            .declare_function("hirsel_pack_open_pool", Linkage::Import, &sig)
            .map_err(error)?;
        let opener = object.declare_func_in_data(opener, &mut table);
        table.write_function_addr(16, opener);
        let id = object
            .declare_data("__hirsel_loader_grants", Linkage::Local, false, false)
            .map_err(error)?;
        object.define_data(id, &table).map_err(error)?;
        Some(id)
    };
    let names = views(object, plan.parameters.iter().map(|p| p.name.as_str()))?;
    let directories = views(object, hirsel_core_net::bound_directories(plan.parameters))?;
    use hirsel_core_net::RuleView;
    let mut rules = Vec::new();
    let mut pointers = Vec::new();
    for (view, patterns) in hirsel_core_net::launch_rule_rows(plan.net_rules, plan.unix_roots) {
        let mut row = [0; size_of::<RuleView>()];
        if let Some(patterns) = patterns {
            let offset = rules.len() + offset_of!(RuleView, patterns);
            let data = bytes(object, None, patterns.into_bytes(), 1)?;
            pointers.push((u32::try_from(offset).map_err(error)?, data));
        }
        let address = view.address;
        row[0] = address.dir;
        row[1] = address.family;
        row[8..16].copy_from_slice(&address.hi.to_le_bytes());
        row[16..24].copy_from_slice(&address.lo.to_le_bytes());
        row[24] = address.bits;
        row[25] = address.reach;
        row[26..28].copy_from_slice(&address.first.to_le_bytes());
        row[28..30].copy_from_slice(&address.last.to_le_bytes());
        let len = offset_of!(RuleView, patterns_len);
        row[len..len + 8].copy_from_slice(&(view.patterns_len as u64).to_le_bytes());
        row[offset_of!(RuleView, trust)] = view.trust;
        let roots = offset_of!(RuleView, roots);
        row[roots..roots + 32].copy_from_slice(&view.roots);
        rules.extend(row);
    }
    let net_rules = define(object, None, rules, 8, &pointers)?;
    let secret_rows: Vec<[String; 3]> = hirsel_core_net::bound_secret_grants(plan.parameters)
        .map(|grant| {
            grant.map_or_else(
                || [String::new(), String::new(), String::new()],
                |g| {
                    [
                        g.parameter().to_owned(),
                        g.source().text(),
                        g.policy().text(),
                    ]
                },
            )
        })
        .collect();
    let secret_grants = views(
        object,
        secret_rows
            .iter()
            .flat_map(|row| row.iter().map(String::as_str)),
    )?;
    let cred_rows: Vec<[String; 3]> = hirsel_core_net::bound_cred_grants(plan.parameters)
        .map(|grant| {
            grant.map_or_else(
                || [String::new(), String::new(), String::new()],
                |g| {
                    [
                        g.parameter().to_owned(),
                        g.source().text(),
                        g.policy().text(),
                    ]
                },
            )
        })
        .collect();
    let cred_grants = views(
        object,
        cred_rows
            .iter()
            .flat_map(|row| row.iter().map(String::as_str)),
    )?;
    let env_patterns = bytes(
        object,
        None,
        plan.env_patterns
            .as_deref()
            .unwrap_or("")
            .as_bytes()
            .to_vec(),
        1,
    )?;
    let mut exec_rows = Vec::new();
    let mut exec_pointers = Vec::new();
    for (request, workdir, digest) in &plan.exec {
        let text = bytes(object, None, request.as_bytes().to_vec(), 1)?;
        exec_pointers.push((u32::try_from(exec_rows.len()).map_err(error)?, text));
        exec_rows.extend_from_slice(&0u64.to_le_bytes());
        exec_rows.extend_from_slice(&(request.len() as u64).to_le_bytes());
        let base = bytes(object, None, workdir.clone(), 1)?;
        exec_pointers.push((u32::try_from(exec_rows.len()).map_err(error)?, base));
        exec_rows.extend_from_slice(&0u64.to_le_bytes());
        exec_rows.extend_from_slice(&(workdir.len() as u64).to_le_bytes());
        exec_rows.extend_from_slice(digest);
    }
    let exec_bindings = define(object, None, exec_rows, 8, &exec_pointers)?;
    let (files_id, file_count, decoder_symbol) = if linked_sites {
        let points = object
            .declare_data(
                source_positions::LINKED_TABLE_START,
                Linkage::Import,
                false,
                false,
            )
            .map_err(error)?;
        (
            points,
            source_positions::LINKED_TABLE,
            source_positions::LINKED_TABLE_SYMBOL,
        )
    } else {
        let (files, file_count) = source_files(sources)?;
        let files_id = object
            .declare_data(SOURCE_FILES, Linkage::Local, false, false)
            .map_err(error)?;
        let mut files = description(files, 8);
        files.set_custom_section(match format {
            ObjectFormat::Elf => source_positions::ELF_SECTION,
            ObjectFormat::MachO => "__TEXT,__hirsel_sites",
        });
        object.define_data(files_id, &files).map_err(error)?;
        (files_id, file_count, source_positions::TABLE_SYMBOL)
    };
    // The decoder symbol binds the generated entry and Context ABI to the runtime.
    let decoder = object
        .declare_data(decoder_symbol, Linkage::Import, false, false)
        .map_err(error)?;
    let mut table = vec![0; 24];
    table[8..16].copy_from_slice(&(file_count as u64).to_le_bytes());
    let sources = define(object, None, table, 8, &[(0, files_id), (16, decoder)])?;
    if plan.charge_report.is_some() {
        let mut label = DataDescription::new();
        label.define(
            b"Hirsel observation build: timings are not performance samples\0"
                .to_vec()
                .into_boxed_slice(),
        );
        label.used = true;
        let id = object
            .declare_data("__hirsel_observation_build", Linkage::Local, false, false)
            .map_err(error)?;
        object.define_data(id, &label).map_err(error)?;
    }
    let foreign_pins = if plan.foreign_pins.is_empty() {
        None
    } else {
        Some(bytes(object, None, plan.foreign_pins.clone(), 1)?)
    };
    Ok(Tables {
        loaders,
        foreign_pins,
        parameters,
        names,
        directories,
        net_rules,
        secret_grants,
        cred_grants,
        env_patterns,
        exec_bindings,
        sources,
    })
}

/// Encode a module's `SourceMap` into `.hirsel-mod` section 8 (`sites`), using
/// the same self-contained `SourceFile` directory format as standalone binaries.
pub(crate) fn encode_module_sources(sources: &SourceMap) -> Result<Vec<u8>> {
    let (files, count) = source_files(sources)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(8 + files.len());
    out.extend_from_slice(&(count as u64).to_le_bytes());
    out.extend_from_slice(&files);
    Ok(out)
}

fn source_files(sources: &SourceMap) -> Result<(Vec<u8>, usize)> {
    let starts = sources.site_starts()?;
    let mut rows = Vec::new();
    for (file, &start) in sources.files.iter().zip(&starts) {
        let positions = match sources.points.get(&file.path) {
            Some(points) => source_positions::encode_points(
                &points
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(i, point)| (i as u32, point))
                    .collect::<Vec<_>>(),
            ),
            _ => source_positions::encode(&file.text),
        };
        rows.push((file.path.as_str(), start, positions, file.digest.0));
    }
    let count = rows.len();
    let rows: Vec<_> = rows
        .iter()
        .map(|&(path, start, ref positions, digest)| (path, start, positions.as_slice(), digest))
        .collect();
    let files = source_positions::encode_source_rows(&rows);
    Ok((files, count))
}

/// Resolve a corpus report's native word against the same file and coordinates
/// the linked program uses for failure diagnostics.
pub fn source_site(binary: &std::path::Path, site: u64) -> Option<String> {
    use object::{Object as _, ObjectSection as _, read::ReadCache};

    if !(1..source_positions::SITE_END).contains(&site) {
        return None;
    }
    let file = ReadCache::new(std::fs::File::open(binary).ok()?);
    let image = object::File::parse(&file).ok()?;
    let section = match hirsel_native_link::native_debug::object_format(image.format()).ok()? {
        ObjectFormat::Elf => source_positions::ELF_SECTION,
        ObjectFormat::MachO => source_positions::MACHO_SECTION,
    };
    let data = image.section_by_name(section)?.data().ok()?;
    let word = |row: &[u8], at| u64::from_le_bytes(row[at..at + 8].try_into().unwrap());
    if word(data.get(..8)?, 0) == source_positions::LINKED_TABLE as u64 {
        let (path, line, column) = source_positions::linked_position(data, site)?;
        return Some(format!("{path}:{line}:{column}"));
    }
    // The first path starts immediately after the file rows.
    let rows_end = word(data.get(..SOURCE_ROW_BYTES)?, 0) as usize;
    let (rows, _) = data.get(..rows_end)?.as_chunks::<SOURCE_ROW_BYTES>();
    let file = rows
        .partition_point(|row| word(row, 32) <= site)
        .checked_sub(1)?;
    let row = &rows[file];
    let view = |at| {
        let start = word(row, at) as usize;
        data.get(start..start.checked_add(word(row, at + 8) as usize)?)
    };
    let path = std::str::from_utf8(view(0)?).ok()?;
    let (tag, positions) = view(16)?.split_first()?;
    let offset = (site - word(row, 32)) as usize;
    let (line, column) = match *tag {
        source_positions::TAG => source_positions::position(positions, offset),
        source_positions::POINTS_TAG => source_positions::point_position(positions, offset)?,
        _ => return None,
    };
    Some(format!("{path}:{line}:{column}"))
}
