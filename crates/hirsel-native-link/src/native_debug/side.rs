mod lines;
use super::elf::{self, error};
use gimli::write::{self, Address, AttributeValue, FileId, LineProgram, LineString, UnitEntryId};
use hirsel_core_ids::DefPath;
use hirsel_core_ir::source::*;
use rustc_hash::FxHashMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Position {
    file: FileId,
    line: u64,
    column: u64,
}

struct FileIndex {
    lines: Vec<usize>,
    // Cumulative excess UTF-8 bytes, indexed at each non-ASCII scalar's end.
    excess: Vec<(usize, usize)>,
}
impl FileIndex {
    fn new(text: &str) -> Self {
        let mut lines = vec![0];
        let mut excess = Vec::new();
        let mut total = 0;
        for (at, c) in text.char_indices() {
            if c == '\n' {
                lines.push(at + 1);
            } else if !c.is_ascii() {
                total += c.len_utf8() - 1;
                excess.push((at + c.len_utf8(), total));
            }
        }
        Self { lines, excess }
    }
    fn excess(&self, byte: usize) -> usize {
        let n = self.excess.partition_point(|&(at, _)| at <= byte);
        n.checked_sub(1).map_or(0, |i| self.excess[i].1)
    }
    fn position(&self, byte: usize) -> (u64, u64) {
        let line = self.lines.partition_point(|&at| at <= byte) - 1;
        let start = self.lines[line];
        (
            line as u64 + 1,
            (byte - start - (self.excess(byte) - self.excess(start))) as u64 + 1,
        )
    }
}

struct File<'a> {
    points: Option<&'a [(u32, u32)]>,
    index: Option<FileIndex>,
}

#[derive(Clone, Copy, Debug)]
pub struct Located {
    pub file: Option<u32>,
    at: Option<(u64, u64)>,
}

pub trait ProductLocations {
    fn resolve(
        &mut self,
        location: Option<NativeLocation>,
        locate: impl FnOnce() -> Located,
    ) -> Located;
    fn finish(self);
}

impl ProductLocations for () {
    fn resolve(&mut self, _: Option<NativeLocation>, locate: impl FnOnce() -> Located) -> Located {
        locate()
    }

    fn finish(self) {}
}

pub trait SourceBindings {
    fn files(&self) -> &[SourceFile];
    fn points(&self, file: &str) -> Option<&[(u32, u32)]>;
    fn item(&self, item: &DefPath) -> Option<ItemSource>;
}

impl SourceBindings for SourceMap {
    fn files(&self) -> &[SourceFile] {
        &self.files
    }

    fn points(&self, file: &str) -> Option<&[(u32, u32)]> {
        self.points.get(file).map(Vec::as_slice)
    }

    fn item(&self, item: &DefPath) -> Option<ItemSource> {
        self.items.get(item).copied()
    }
}

struct Sources<'a> {
    map: &'a dyn SourceBindings,
    files: FxHashMap<u32, File<'a>>,
    ids: FxHashMap<u32, FileId>,
    release: FxHashMap<DefPath, Vec<Option<(ItemSource, u32)>>>,
}
impl<'a> Sources<'a> {
    fn new(map: &'a dyn SourceBindings, release: &[ReleaseSite]) -> Self {
        let mut sources = Self {
            map,
            files: FxHashMap::default(),
            ids: FxHashMap::default(),
            release: FxHashMap::default(),
        };
        for binding in release {
            let item = sources.map.item(&binding.item);
            let rows = sources
                .release
                .entry(release_debug_owner(&binding.item, binding.partition))
                .or_default();
            debug_assert_eq!(rows.len(), binding.ordinal as usize);
            rows.push(item.map(|item| (item, binding.start)));
        }
        sources
    }

    fn resolve(&self, owner: &DefPath, start: u32) -> Option<(ItemSource, u32)> {
        if let Some(item) = self.map.item(owner) {
            Some((item, start))
        } else {
            self.release
                .get(owner)?
                .get(start as usize)
                .copied()
                .flatten()
        }
    }

    fn locate(
        &mut self,
        items: &[DefPath],
        owners: &mut [Option<Option<ItemSource>>],
        location: Option<NativeLocation>,
    ) -> Located {
        let resolved = location.and_then(|location| {
            let index = location.item as usize;
            let map = self.map;
            match *owners[index].get_or_insert_with(|| map.item(&items[index])) {
                Some(item) => Some((item, location.start)),
                None => self
                    .release
                    .get(&items[index])?
                    .get(location.start as usize)
                    .copied()
                    .flatten(),
            }
        });
        match resolved {
            Some((item, start)) => Located {
                file: Some(item.file),
                at: self.coordinates(item, start),
            },
            None => Located {
                file: None,
                at: None,
            },
        }
    }

    fn coordinates(&mut self, item: ItemSource, start: u32) -> Option<(u64, u64)> {
        let map = self.map;
        let source = &map.files()[item.file as usize];
        let file = self.files.entry(item.file).or_insert_with(|| File {
            points: map.points(&source.path),
            index: None,
        });
        let offset = item.file_offset as usize + start as usize;
        match file.points {
            Some(points) => {
                let &(line, column) = points.get(offset)?;
                Some((u64::from(line), u64::from(column)))
            }
            None => Some(
                file.index
                    .get_or_insert_with(|| FileIndex::new(&source.text))
                    .position(offset),
            ),
        }
    }

    fn position(&mut self, located: Located, lines: &mut LineProgram) -> Option<Position> {
        let file = located.file?;
        let map = self.map;
        let id = *self.ids.entry(file).or_insert_with(|| {
            lines.add_file(
                LineString::String(map.files()[file as usize].path.as_bytes().to_vec()),
                lines.default_directory(),
                None,
            )
        });
        let (line, column) = located.at?;
        Some(Position {
            file: id,
            line,
            column,
        })
    }

    fn position_at(
        &mut self,
        item: ItemSource,
        start: u32,
        lines: &mut LineProgram,
    ) -> Option<Position> {
        let located = Located {
            file: Some(item.file),
            at: self.coordinates(item, start),
        };
        self.position(located, lines)
    }
}

fn write_remarks(
    object: &mut object::write::Object<'_>,
    lines: &mut LineProgram,
    sources: &dyn SourceBindings,
    release: &[ReleaseSite],
    remarks: &[CodegenRemark],
) -> Result<(), String> {
    if remarks.is_empty() {
        return Ok(());
    }
    let mut sources = Sources::new(sources, release);
    let mut counts = std::collections::BTreeMap::new();
    for remark in remarks {
        let Some((item, start)) = sources.resolve(&remark.owner, remark.start) else {
            continue;
        };
        let Some(pos) = sources.position_at(item, start, lines) else {
            continue;
        };
        let file = &sources.map.files()[item.file as usize].path;
        *counts
            .entry((
                &remark.definition,
                &remark.linkage,
                file,
                pos.line,
                pos.column,
                &remark.kind,
            ))
            .or_insert(0u64) += 1;
    }
    let records = counts
        .into_iter()
        .map(|((definition, linkage, file, line, col, kind), count)| {
            let (kind, outcome, llvm) = match kind {
                RemarkKind::BoundsCheck => ("bounds_check", "elided", None),
                RemarkKind::OverflowCheck => ("overflow_check", "elided", None),
                RemarkKind::StepSync => ("step_sync", "coalesced", None),
                RemarkKind::LlvmPipeline(pipeline) => (
                    "llvm_pipeline",
                    "selected",
                    Some(serde_json::json!({ "pipeline": pipeline })),
                ),
                RemarkKind::LlvmVectorization {
                    pipeline,
                    pass,
                    outcome,
                    reason,
                    vector_width,
                    interleave,
                } => {
                    let outcome = match outcome {
                        LlvmVectorizationOutcome::Passed => "passed",
                        LlvmVectorizationOutcome::Missed => "missed",
                        LlvmVectorizationOutcome::Analysis => "analysis",
                    };
                    let mut details = serde_json::json!({
                        "pipeline": pipeline,
                        "pass": pass,
                        "reason": reason,
                    });
                    if let Some(width) = vector_width {
                        details["vector_width"] = (*width).into();
                    }
                    if let Some(count) = interleave {
                        details["interleave"] = (*count).into();
                    }
                    ("llvm_vectorization", outcome, Some(details))
                }
            };
            (
                definition.to_string(),
                linkage,
                file,
                line,
                col,
                kind,
                outcome,
                count,
                llvm,
            )
        })
        .collect::<Vec<_>>();
    let data = serde_json::to_vec(&records).map_err(error)?;
    let section = object.add_section(
        vec![],
        hirsel_observation_format::CODEGEN_REMARK_SECTION
            .as_bytes()
            .to_vec(),
        object::SectionKind::Debug,
    );
    object.append_section_data(section, &data, 1);
    Ok(())
}

fn location(unit: &mut write::Unit, id: UnitEntryId, p: Option<Position>, call: bool) {
    if let Some(p) = p {
        let (file, line, column) = if call {
            (
                gimli::DW_AT_call_file,
                gimli::DW_AT_call_line,
                gimli::DW_AT_call_column,
            )
        } else {
            (
                gimli::DW_AT_decl_file,
                gimli::DW_AT_decl_line,
                gimli::DW_AT_decl_column,
            )
        };
        let entry = unit.get_mut(id);
        entry.set(file, AttributeValue::FileIndex(Some(p.file)));
        entry.set(line, AttributeValue::Udata(p.line));
        entry.set(column, AttributeValue::Udata(p.column));
    }
}

fn range(
    unit: &mut write::Unit,
    id: UnitEntryId,
    ranges: &[CodeRange],
    address: impl Fn(CodeRange) -> Option<Address>,
) {
    let ranges = ranges
        .iter()
        .filter_map(|&r| {
            Some(write::Range::StartLength {
                begin: address(r)?,
                length: r.end - r.begin,
            })
        })
        .collect::<Vec<_>>();
    if ranges.is_empty() {
        return;
    }
    let ranges = unit.ranges.add(write::RangeList(ranges));
    unit.get_mut(id)
        .set(gimli::DW_AT_ranges, AttributeValue::RangeListRef(ranges));
}

pub fn bind<'a>(
    products: impl IntoIterator<Item = &'a NativeDebug>,
    sources: &dyn SourceBindings,
    release: &[ReleaseSite],
    remarks: &[CodegenRemark],
    target: &str,
) -> Result<Vec<u8>, String> {
    let architecture = match hirsel_core_layout::Target::from_triple(target) {
        Some(hirsel_core_layout::Target::X86_64Linux) => object::Architecture::X86_64,
        Some(hirsel_core_layout::Target::Aarch64Linux) => object::Architecture::Aarch64,
        // ld64 copies no DWARF into an image, so a Mach-O image's rows bind
        // once it is linked ([`bind_linked`]), into its detached debug file.
        Some(hirsel_core_layout::Target::Aarch64Darwin) => {
            return Err(format!(
                "a {target} image cannot embed DWARF; its detached debug file (a .dSYM for a release link) holds the rows"
            ));
        }
        Some(
            hirsel_core_layout::Target::Aarch64Ios | hirsel_core_layout::Target::Aarch64IosSim,
        ) => {
            return Err(format!("debug image rows are not built for {target}"));
        }
        None => return Err(format!("no native debug target {target}")),
    };
    let mut object = debug_object(architecture);
    let mut symbols = Vec::new();
    let products = products.into_iter().map(|product| (product, ()));
    let (mut dwarf, rows) = unit(products, sources, release, |section| {
        let index = symbols.len();
        symbols.push(object.add_symbol(object::write::Symbol {
            name: section.symbol.as_bytes().to_vec(),
            value: 0,
            size: 0,
            kind: object::SymbolKind::Unknown,
            scope: object::SymbolScope::Linkage,
            weak: false,
            section: object::write::SymbolSection::Undefined,
            flags: object::SymbolFlags::None,
        }));
        Some(Address::Symbol {
            symbol: index,
            addend: 0,
        })
    })
    .map_err(error)?;
    let mut sections = write::Sections::new(elf::Section::default());
    write_source_digests(&mut object, sources)?;
    write_remarks(
        &mut object,
        &mut dwarf.unit.line_program,
        sources,
        release,
        remarks,
    )?;
    dwarf.write(&mut sections).map_err(error)?;
    rows.append(&mut sections.debug_line).map_err(error)?;
    elf::write_sections(&mut object, &sections, &symbols)?;
    object.write().map_err(error)
}

fn debug_object(architecture: object::Architecture) -> object::write::Object<'static> {
    object::write::Object::new(
        object::BinaryFormat::Elf,
        architecture,
        object::Endianness::Little,
    )
}

fn write_source_digests(
    object: &mut object::write::Object<'_>,
    sources: &dyn SourceBindings,
) -> Result<(), String> {
    let files: std::collections::BTreeMap<_, _> = sources
        .files()
        .iter()
        .filter(|file| file.digest.0 != [0; 32])
        .map(|file| (&file.path, file.digest))
        .collect();
    if !files.is_empty() {
        let section = object.add_section(
            vec![],
            hirsel_observation_format::SOURCE_DIGEST_SECTION
                .as_bytes()
                .to_vec(),
            object::SectionKind::Debug,
        );
        object.append_section_data(section, &serde_json::to_vec(&files).map_err(error)?, 1);
    }
    Ok(())
}

pub fn bind_linked<'a, L: ProductLocations>(
    products: impl IntoIterator<Item = (&'a NativeDebug, L)>,
    sources: &dyn SourceBindings,
    release: &[ReleaseSite],
    remarks: &[CodegenRemark],
    image: &[u8],
) -> Result<Vec<u8>, String> {
    use object::{Object as _, ObjectSection as _, ObjectSymbol as _};
    let file = object::File::parse(image).map_err(error)?;
    let symbols = match super::detached::format(file.format()).map_err(error)? {
        hirsel_core_layout::ObjectFormat::Elf => file
            .symbols()
            .filter_map(|symbol| {
                let name = symbol.name().ok()?;
                (name.starts_with("__hirsel_debug_") && symbol.section_index().is_some())
                    .then_some((name, symbol.address()))
            })
            .collect::<FxHashMap<_, _>>(),
        // ld64 places Mach-O code function by function, so a Mach-O code
        // piece is a function, named by its symbol without the leading `_`.
        // A name two local symbols share binds no rows.
        hirsel_core_layout::ObjectFormat::MachO => {
            let mut named = FxHashMap::default();
            for symbol in file.symbols() {
                let Some(name) = symbol.name().ok().and_then(|name| name.strip_prefix('_')) else {
                    continue;
                };
                if symbol.section_index().is_some() {
                    named
                        .entry(name)
                        .and_modify(|address| *address = None)
                        .or_insert(Some(symbol.address()));
                }
            }
            named
                .into_iter()
                .filter_map(|(name, address)| Some((name, address?)))
                .collect()
        }
    };
    let (mut dwarf, rows) = unit(products, sources, release, |section| {
        symbols
            .get(section.symbol.as_str())
            .copied()
            .map(Address::Constant)
    })
    .map_err(error)?;
    let mut object = debug_object(file.architecture());
    if file.format() == object::BinaryFormat::Elf {
        // Keep linked Rust/C DWARF in a separate section namespace. Offsets
        // inside those sections belong to the linker's original DWARF.
        for section in file.sections() {
            let Ok(name) = section.name() else { continue };
            if !name.starts_with(".debug_") || section.size() == 0 {
                continue;
            }
            let index = object.add_section(
                vec![],
                super::linked_dwarf_section(name).into_bytes(),
                object::SectionKind::Debug,
            );
            object.append_section_data(index, &section.uncompressed_data().map_err(error)?, 1);
        }
        // The delivered ELF can drop its symbol table after this binding.
        // Store linked virtual addresses in the sidecar's absolute symbols.
        for symbol in file.symbols().filter(|symbol| {
            symbol.kind() == object::SymbolKind::Text
                && symbol.is_definition()
                && symbol.size() != 0
        }) {
            object.add_symbol(object::write::Symbol {
                name: symbol.name_bytes().map_err(error)?.to_vec(),
                value: symbol.address(),
                size: symbol.size(),
                kind: object::SymbolKind::Text,
                scope: object::SymbolScope::Compilation,
                weak: false,
                section: object::write::SymbolSection::Absolute,
                flags: object::SymbolFlags::None,
            });
        }
    }
    write_source_digests(&mut object, sources)?;
    write_remarks(
        &mut object,
        &mut dwarf.unit.line_program,
        sources,
        release,
        remarks,
    )?;
    let mut sections = write::Sections::new(write::EndianVec::new(gimli::LittleEndian));
    dwarf.write(&mut sections).map_err(error)?;
    rows.append(&mut sections.debug_line).map_err(error)?;
    sections.for_each(|id, section| {
        if !section.slice().is_empty() {
            let index = object.add_section(
                vec![],
                id.name().as_bytes().to_vec(),
                object::SectionKind::Debug,
            );
            object.append_section_data(index, section.slice(), 1);
        }
        Ok::<_, String>(())
    })?;
    super::detached::Identity::of(&file, image)
        .map_err(error)?
        .write_note(&mut object);
    object.write().map_err(error)
}

fn unit<'a, L: ProductLocations>(
    products: impl IntoIterator<Item = (&'a NativeDebug, L)>,
    sources: &dyn SourceBindings,
    release: &[ReleaseSite],
    mut section_address: impl FnMut(&CodeSection) -> Option<Address>,
) -> write::Result<(write::DwarfUnit, lines::Rows)> {
    let encoding = gimli::Encoding {
        format: gimli::Format::Dwarf32,
        version: 5,
        address_size: 8,
    };
    let mut dwarf = write::DwarfUnit::new(encoding);
    let root = dwarf.unit.root();
    dwarf.unit.get_mut(root).set(
        gimli::DW_AT_name,
        AttributeValue::String(b"Hirsel".to_vec()),
    );
    dwarf.unit.get_mut(root).set(
        gimli::DW_AT_producer,
        AttributeValue::String(b"Hirsel".to_vec()),
    );
    let comp_dir = hirsel_core_ids::source::COMP_DIR.as_bytes().to_vec();
    dwarf.unit.get_mut(root).set(
        gimli::DW_AT_comp_dir,
        AttributeValue::String(comp_dir.clone()),
    );
    let mut lines = LineProgram::new(
        encoding,
        gimli::LineEncoding::default(),
        LineString::String(comp_dir),
        None,
        LineString::String(b"Hirsel".to_vec()),
        None,
    );
    let mut row_program = lines::Rows::new();
    let mut sources = Sources::new(sources, release);
    let mut unit_ranges = Vec::new();
    let mut abstracts = FxHashMap::default();
    for (product, mut lookups) in products {
        let addresses = product
            .sections
            .iter()
            .map(&mut section_address)
            .collect::<Vec<_>>();
        for (section, &begin) in product.sections.iter().zip(&addresses) {
            if let Some(begin) = begin.filter(|_| section.size != 0) {
                unit_ranges.push(write::Range::StartLength {
                    begin,
                    length: section.size,
                });
            }
        }
        let address = |r: CodeRange| match addresses[r.section as usize]? {
            Address::Constant(base) => Some(Address::Constant(base + r.begin)),
            Address::Symbol { symbol, addend } => Some(Address::Symbol {
                symbol,
                addend: addend + r.begin as i64,
            }),
        };
        let mut owners = vec![None; product.items.len()];
        let mut positions = FxHashMap::default();
        let mut position = |loc: Option<NativeLocation>, lines: &mut LineProgram| {
            if let Some(&p) = positions.get(&loc) {
                return p;
            }
            let at = lookups.resolve(loc, || sources.locate(&product.items, &mut owners, loc));
            let p = sources.position(at, lines);
            positions.insert(loc, p);
            p
        };
        for sequence in &product.sequences {
            let r = sequence.range;
            let Some(begin) = address(r) else { continue };
            row_program.sequence(&mut lines, begin, sequence, &mut position)?;
        }
        let mut scopes = Vec::with_capacity(product.scopes.len());
        for scope in &product.scopes {
            let parent = scope.parent.map_or(root, |id| scopes[id as usize]);
            let declaration = position(scope.declaration, &mut lines);
            let abstract_key = match &scope.kind {
                ScopeKind::Function { linkage } if scope.ranges.is_empty() => {
                    Some((linkage.clone(), scope.name.clone(), declaration))
                }
                _ => None,
            };
            if let Some(id) = abstract_key.as_ref().and_then(|key| abstracts.get(key)) {
                scopes.push(*id);
                continue;
            }
            let tag = match scope.kind {
                ScopeKind::Function { .. } => gimli::DW_TAG_subprogram,
                ScopeKind::Inline => gimli::DW_TAG_inlined_subroutine,
            };
            let id = dwarf.unit.add(parent, tag);
            scopes.push(id);
            if let Some(key) = abstract_key {
                abstracts.insert(key, id);
                dwarf.unit.get_mut(id).set(
                    gimli::DW_AT_inline,
                    AttributeValue::Inline(gimli::DW_INL_inlined),
                );
            }
            let name = dwarf.strings.add(scope.name.as_bytes());
            dwarf
                .unit
                .get_mut(id)
                .set(gimli::DW_AT_name, AttributeValue::StringRef(name));
            if let ScopeKind::Function { linkage } = &scope.kind {
                let linkage = dwarf.strings.add(linkage.as_bytes());
                dwarf.unit.get_mut(id).set(
                    gimli::DW_AT_linkage_name,
                    AttributeValue::StringRef(linkage),
                );
            }
            location(&mut dwarf.unit, id, declaration, false);
            location(&mut dwarf.unit, id, position(scope.call, &mut lines), true);
            range(&mut dwarf.unit, id, &scope.ranges, address);
        }
        for (scope, id) in product.scopes.iter().zip(&scopes) {
            if let Some(origin) = scope.origin {
                dwarf.unit.get_mut(*id).set(
                    gimli::DW_AT_abstract_origin,
                    AttributeValue::UnitRef(scopes[origin as usize]),
                );
            }
        }
        lookups.finish();
    }
    if !unit_ranges.is_empty() {
        let ranges = dwarf.unit.ranges.add(write::RangeList(unit_ranges));
        dwarf
            .unit
            .get_mut(root)
            .set(gimli::DW_AT_ranges, AttributeValue::RangeListRef(ranges));
    }
    dwarf.unit.line_program = lines;
    Ok((dwarf, row_program))
}

#[cfg(test)]
mod tests;
