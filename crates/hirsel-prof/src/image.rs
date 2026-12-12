use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gimli::{AttributeValue, EndianArcSlice, LittleEndian, UnitOffset, UnitRef};
use hirsel_native_link::native_debug::linked_dwarf_section;
use object::{Object, ObjectSection, ObjectSegment, ObjectSymbol};
use sha2::{Digest, Sha256};

pub(crate) use crate::capture::SymbolSource;
use crate::compact::CompactUnwind;
use crate::profile::Result;
use crate::record::Mapping;
use crate::unwind::{Registers, Stack, Step, UnwindInfo};

mod linkage;

type Reader = EndianArcSlice<LittleEndian>;

pub(crate) fn local_symbols(image: &[u8]) -> SymbolSource {
    let Ok(file) = object::File::parse(image) else {
        return SymbolSource::OffsetsOnly;
    };
    if file.section_by_name(".debug_info").is_some() {
        SymbolSource::EmbeddedDwarf
    } else if !text_symbols(&file, false).is_empty() {
        SymbolSource::SymtabOnly
    } else {
        SymbolSource::OffsetsOnly
    }
}

pub(crate) struct Image {
    pub(crate) build_id: Option<String>,
    pub(crate) digest: String,
    pub(crate) unwind: UnwindInfo,
    linkage_jumps: Vec<Range<u64>>,
    popped_fp_epilogues: Vec<u64>,
    pub(crate) main: bool,
    /// A Mach-O image's `LC_MAIN` entry, which dyld calls.
    entry: Option<u64>,
    pub(crate) remarks: Vec<SourceRemark>,
    pub(crate) source_digests: BTreeMap<String, hirsel_core_ids::ContentHash>,
    dwarf: Option<addr2line::Context<Reader>>,
    linked_dwarf: Option<addr2line::Context<Reader>>,
    symbols: Vec<Symbol>,
    segments: Vec<Segment>,
    /// A slab image's text (Gavel CS-3), which its host maps anonymously.
    slab: bool,
}

/// Definition, instance, source file, line, column, kind, outcome, count and LLVM details.
pub(crate) type SourceRemark = (
    String,
    String,
    String,
    u32,
    u32,
    String,
    String,
    u64,
    Option<serde_json::Map<String, serde_json::Value>>,
);

struct Symbol {
    name: String,
    start: u64,
    end: u64,
    /// The definition a slab image names for this symbol; DWARF names it otherwise.
    definition: Option<String>,
}

struct Segment {
    offset: u64,
    len: u64,
    address: u64,
    align: u64,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct Function {
    pub(crate) def_path: Option<String>,
    pub(crate) instance: String,
    pub(crate) name: String,
    pub(crate) kind: &'static str,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) struct Symbolized {
    pub(crate) function: Option<Function>,
    pub(crate) file: Option<String>,
    pub(crate) line: Option<u32>,
    pub(crate) col: Option<u32>,
    pub(crate) source_digest: Option<hirsel_core_ids::ContentHash>,
    pub(crate) inlined: bool,
}

/// The image's defined code symbols by address. A Mach-O symbol carries no
/// size and its name a leading `_`: it ends where the next symbol or its
/// section does, and its name is the one the source gave.
fn text_symbols(file: &object::File<'_>, detached: bool) -> Vec<Symbol> {
    let macho = file.format() == object::BinaryFormat::MachO;
    let mut symbols = Vec::new();
    for symbol in file.symbols().chain(file.dynamic_symbols()) {
        // object classifies GNU IFUNC as text but excludes it from is_definition.
        let ifunc = matches!(
            symbol.flags(),
            object::SymbolFlags::Elf { st_info, .. } if st_info.0 & 15 == object::elf::STT_GNU_IFUNC.0
        ) && symbol.section_index().is_some();
        let linked = symbol.is_definition()
            || ifunc
            || (detached && symbol.section() == object::SymbolSection::Absolute);
        if !linked || symbol.kind() != object::SymbolKind::Text {
            continue;
        }
        let Ok(name) = symbol.name() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let end = if macho {
            symbol
                .section_index()
                .and_then(|index| file.section_by_index(index).ok())
                .and_then(|section| section.address().checked_add(section.size()))
        } else {
            symbol
                .address()
                .checked_add(symbol.size())
                .filter(|_| symbol.size() != 0)
        };
        if let Some(end) = end {
            symbols.push(Symbol {
                name: if macho {
                    name.strip_prefix('_').unwrap_or(name)
                } else {
                    name
                }
                .to_owned(),
                start: symbol.address(),
                end,
                definition: None,
            });
        }
    }
    symbols.sort_by_key(|symbol| (symbol.start, symbol.end));
    if macho {
        for index in 1..symbols.len() {
            let next = symbols[index].start;
            let previous = &mut symbols[index - 1];
            if next > previous.start {
                previous.end = previous.end.min(next);
            }
        }
    }
    symbols
}

impl Image {
    pub(crate) fn parse(bytes: &[u8], source: SymbolSource, main: bool) -> Result<Self> {
        let file = object::File::parse(bytes)?;
        #[cfg(target_arch = "x86_64")]
        let arch = object::Architecture::X86_64;
        #[cfg(target_arch = "aarch64")]
        let arch = object::Architecture::Aarch64;
        if file.architecture() != arch || !file.is_little_endian() {
            return Err("profiling requires a native little-endian image".into());
        }
        Self::from_object(&file, bytes, source, main)
    }

    pub(crate) fn from_object(
        file: &object::File<'_>,
        bytes: &[u8],
        source: SymbolSource,
        main: bool,
    ) -> Result<Self> {
        let section = |name| {
            file.section_by_name(name)
                .and_then(|s| s.data().ok().map(|data| (s.address(), data)))
        };
        let embedded_frame = section(".debug_frame").map(|(_, data)| data);
        let detached = match &source {
            SymbolSource::DetachedDwarf(debug) => Some(object::File::parse(debug.as_slice())?),
            _ => None,
        };
        let debug_file = if matches!(source, SymbolSource::EmbeddedDwarf) {
            Some(file)
        } else {
            detached.as_ref()
        };
        let detached_frame = detached
            .as_ref()
            .and_then(|debug| debug.section_by_name(".debug_frame"))
            .and_then(|s| s.data().ok());
        let remarks = debug_file
            .and_then(|file| {
                file.section_by_name(hirsel_observation_format::CODEGEN_REMARK_SECTION)
            })
            .map(|section| {
                Ok::<_, Box<dyn std::error::Error>>(serde_json::from_slice(section.data()?)?)
            })
            .transpose()?
            .unwrap_or_default();
        let source_digests = debug_file
            .and_then(|file| file.section_by_name(hirsel_observation_format::SOURCE_DIGEST_SECTION))
            .map(|section| {
                Ok::<_, Box<dyn std::error::Error>>(serde_json::from_slice(section.data()?)?)
            })
            .transpose()?
            .unwrap_or_default();
        let macho = file.format() == object::BinaryFormat::MachO;
        let text = file
            .segments()
            .find(|s| macho && s.name().ok().flatten() == Some("__TEXT"));
        // `entryoff` and `__unwind_info` function offsets count from `__TEXT`,
        // which starts at file offset zero.
        let entry = text
            .as_ref()
            .filter(|_| file.entry() != 0)
            .and_then(|text| text.address().checked_add(file.entry()));
        let compact = text
            .filter(|_| file.architecture() == object::Architecture::Aarch64)
            .and_then(|text| {
                Some(CompactUnwind::new(
                    text.address(),
                    section("__unwind_info")?.1,
                ))
            });
        // Generated text follows host text. Look it up first so a generated
        // PC doesn't scan backwards through every host FDE on a miss.
        let unwind = UnwindInfo::new(
            [".eh_frame.hirsel", ".eh_frame"]
                .into_iter()
                .filter_map(section),
            embedded_frame.or(detached_frame),
            compact,
            file.section_by_name(".text").map_or(0, |s| s.address()),
            file.section_by_name(".got").map_or(0, |s| s.address()),
        );
        let mut popped_fp_epilogues = Vec::new();
        if file.format() == object::BinaryFormat::Elf
            && file.architecture() == object::Architecture::X86_64
        {
            for section in file
                .sections()
                .filter(|s| s.kind() == object::SectionKind::Text)
            {
                for (offset, bytes) in section.data()?.windows(3).enumerate() {
                    // A plain pop rbp followed by ret or a direct jump. A
                    // possible operand-size or REX.B prefix is ambiguous.
                    let [prior, 0x5d, 0xc3 | 0xe9 | 0xeb] = bytes else {
                        continue;
                    };
                    if *prior == 0x66 || prior & 0xf1 == 0x41 {
                        continue;
                    }
                    // CFI must confirm the stack change at this PC.
                    if let Some(pc) = section.address().checked_add(offset as u64 + 2) {
                        popped_fp_epilogues.push(pc);
                    }
                }
            }
            popped_fp_epilogues.sort_unstable();
        }
        let mut symbols = if matches!(source, SymbolSource::OffsetsOnly) {
            Vec::new()
        } else {
            text_symbols(file, false)
        };
        if let Some(debug) = &detached {
            symbols.extend(text_symbols(debug, true));
            symbols.sort_by_key(|symbol| (symbol.start, symbol.end));
        }
        let jumps = linkage::jumps(file, &symbols);
        symbols.extend(jumps.iter().filter_map(|(range, name)| {
            Some(Symbol {
                name: name.clone()?,
                start: range.start,
                end: range.end,
                definition: None,
            })
        }));
        if !jumps.is_empty() {
            symbols.sort_by_key(|symbol| (symbol.start, symbol.end));
        }
        let dwarf = debug_file
            .map(|debug| dwarf_context(debug, |id| id.name().into()))
            .transpose()?;
        let linked_dwarf = detached
            .as_ref()
            .filter(|debug| {
                debug
                    .section_by_name(&linked_dwarf_section(".debug_info"))
                    .is_some()
            })
            .map(|debug| dwarf_context(debug, |id| linked_dwarf_section(id.name()).into()))
            .transpose()?;
        let segments = file
            .segments()
            .filter_map(|segment| {
                let executable = match segment.flags() {
                    object::SegmentFlags::Elf { p_flags, .. } => {
                        p_flags & object::elf::PF_X == object::elf::PF_X
                    }
                    object::SegmentFlags::MachO { initprot, .. } => {
                        initprot.contains(object::macho::VM_PROT_EXECUTE)
                    }
                    _ => false,
                };
                if !executable {
                    return None;
                }
                let (offset, len) = segment.file_range();
                Some(Segment {
                    offset,
                    len,
                    address: segment.address(),
                    align: segment.align(),
                })
            })
            .collect();
        Ok(Self {
            remarks,
            source_digests,
            build_id: file.build_id()?.map(hirsel_core_ids::hex::encode).or(file
                .mach_uuid()?
                .as_ref()
                .map(|uuid| hirsel_core_ids::hex::encode(uuid))),
            digest: hirsel_core_ids::hex::encode(&Sha256::digest(bytes)),
            unwind,
            linkage_jumps: jumps.into_iter().map(|(range, _)| range).collect(),
            popped_fp_epilogues,
            main,
            entry,
            dwarf,
            linked_dwarf,
            symbols,
            segments,
            slab: false,
        })
    }

    /// A slab image's text (Gavel CS-3) as its host installed it: one executable
    /// band at address zero whose symbols name their definitions. It carries no
    /// unwind tables, so stacks above a slab frame follow frame pointers.
    pub(crate) fn slab(script: &[u8], image: &hirsel_mod::slab::Image) -> Self {
        Self {
            build_id: None,
            digest: hirsel_core_ids::hex::encode(&Sha256::digest(script)),
            unwind: UnwindInfo::new(None, None, None, 0, 0),
            linkage_jumps: Vec::new(),
            popped_fp_epilogues: Vec::new(),
            main: false,
            entry: None,
            remarks: Vec::new(),
            source_digests: BTreeMap::new(),
            dwarf: None,
            linked_dwarf: None,
            symbols: image
                .symbols
                .iter()
                .map(|symbol| Symbol {
                    name: symbol.name.clone(),
                    start: symbol.start.into(),
                    end: u64::from(symbol.start) + u64::from(symbol.len),
                    definition: Some(symbol.definition.clone()).filter(|d| !d.is_empty()),
                })
                .collect(),
            segments: vec![Segment {
                offset: 0,
                len: image.text.len() as u64,
                address: 0,
                align: 1,
            }],
            slab: true,
        }
    }

    /// Whether `mapping` is the anonymous text a slab host installed for this
    /// slab image: perf reports it as `//anon` and procfs by its name, both only
    /// as large as the text's pages.
    pub(crate) fn installs(&self, mapping: &Mapping) -> bool {
        use std::os::unix::ffi::OsStrExt as _;
        let path = mapping.path.as_os_str().as_bytes();
        // SAFETY: sysconf reads a constant of this host.
        let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
        self.slab
            && (path.is_empty() || path == b"//anon" || path.starts_with(b"[anon:"))
            && mapping.end.checked_sub(mapping.start)
                == Some(self.segments[0].len.next_multiple_of(page).max(page))
    }

    pub(crate) fn virtual_start(&self, mapping: &Mapping) -> Option<u64> {
        // A slab's text mapping is exactly its text, whatever offset perf reports
        // for an anonymous mapping.
        if self.slab {
            return Some(0);
        }
        self.segments.iter().find_map(|segment| {
            let alignment = segment.align.max(1);
            let lower = segment.offset - segment.offset % alignment;
            if !(lower..segment.offset.checked_add(segment.len)?).contains(&mapping.offset) {
                return None;
            }
            let delta = i128::from(mapping.offset) - i128::from(segment.offset);
            u64::try_from(i128::from(segment.address) + delta).ok()
        })
    }

    pub(crate) fn contains_code(&self, address: u64) -> bool {
        self.segments.iter().any(|segment| {
            address
                .checked_sub(segment.address)
                .is_some_and(|offset| offset < segment.len)
        })
    }

    /// Whether `address` lies in the main image's Mach-O entry function.
    pub(crate) fn in_entry(&self, address: u64) -> bool {
        let name = |address| self.physical_name(address);
        self.main
            && self
                .entry
                .is_some_and(|entry| name(entry).is_some() && name(entry) == name(address))
    }

    fn symbol(&self, address: u64) -> Option<&Symbol> {
        let before = self
            .symbols
            .partition_point(|symbol| symbol.start <= address);
        self.symbols[..before].last().filter(|s| address < s.end)
    }

    pub(crate) fn physical_name(&self, address: u64) -> Option<&str> {
        self.symbol(address).map(|s| s.name.as_str())
    }

    pub(crate) fn unwind_step(
        &self,
        address: u64,
        context: &mut gimli::UnwindContext<usize>,
        registers: &Registers,
        stack: &Stack<'_>,
        sampled_pc: bool,
    ) -> Step {
        let popped_fp = sampled_pc && self.popped_fp_epilogues.binary_search(&address).is_ok();
        let step = self
            .unwind
            .step(address, context, registers, stack, popped_fp);
        if !matches!(step, Step::MissingCfi | Step::FramePointerFallback(_))
            || !self
                .linkage_jumps
                .iter()
                .any(|jump| jump.contains(&address))
        {
            return step;
        }
        let Some(pc) = stack.word(registers.sp) else {
            return Step::Truncated;
        };
        let Some(sp) = registers.sp.checked_add(8).filter(|_| pc != 0) else {
            return Step::EvalError;
        };
        Step::Caller(Registers {
            pc,
            sp,
            link: Some(pc),
            probe: None,
            ..*registers
        })
    }

    pub(crate) fn frames(&self, address: u64) -> Result<Vec<Symbolized>> {
        let physical = self.physical_name(address);
        for dwarf in [&self.dwarf, &self.linked_dwarf].into_iter().flatten() {
            let unit = dwarf.find_dwarf_and_unit(address).skip_all_loads();
            if unit.is_none() {
                continue;
            }
            let hirsel_unit = unit.map(is_hirsel_unit).transpose()?.unwrap_or(false);
            let mut rows = dwarf.find_frames(address).skip_all_loads()?;
            let mut frames = Vec::new();
            while let Some(frame) = rows.next()? {
                let visible = frame
                    .function
                    .as_ref()
                    .map(|func| func.demangle())
                    .transpose()?;
                let raw = frame
                    .function
                    .as_ref()
                    .map(|func| func.raw_name())
                    .transpose()?
                    .filter(|name| !name.is_empty());
                let def_name = match (unit, frame.dw_die_offset) {
                    (Some(unit), Some(offset)) => dwarf_name(unit, offset, &[gimli::DW_AT_name])?,
                    _ => None,
                };
                let loc = frame.location;
                let linkage = match (raw.as_ref(), unit, frame.dw_die_offset) {
                    (None, Some(unit), Some(offset)) => dwarf_name(
                        unit,
                        offset,
                        &[gimli::DW_AT_linkage_name, gimli::DW_AT_MIPS_linkage_name],
                    )?,
                    _ => None,
                };
                let mut function = raw
                    .as_deref()
                    .or(linkage.as_deref())
                    .or(def_name.as_deref())
                    .map(|raw| {
                        let visible = visible
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| addr2line::demangle_auto(Cow::Borrowed(raw), None));
                        function(
                            raw,
                            def_name.as_deref().unwrap_or(&visible),
                            def_name.as_deref(),
                            hirsel_unit,
                        )
                    });
                // A generated ABI forwarding call can have an inline stack but
                // no source statement. Attribute that frame to its own DWARF
                // declaration, never to a neighbouring PC or another frame.
                let decl = match (hirsel_unit, unit, frame.dw_die_offset) {
                    (true, Some(unit), Some(offset))
                        if loc.as_ref().and_then(|l| l.line).is_none() =>
                    {
                        dwarf_origin(unit, offset, declaration)?
                    }
                    _ => None,
                };
                let (file, line, col) = match decl.as_ref() {
                    Some((path, line, col)) => (Some(path.as_str()), Some(*line), *col),
                    None => (
                        loc.as_ref().and_then(|l| l.file),
                        loc.as_ref().and_then(|l| l.line),
                        loc.and_then(|l| l.column),
                    ),
                };
                let file = file.map(|file| {
                    file.strip_prefix(hirsel_core_ids::source::COMP_DIR)
                        .and_then(|path| path.strip_prefix('/'))
                        .unwrap_or(file)
                });
                if let Some(function) = &mut function
                    && function.kind == "foreign"
                    && file.is_some_and(crate::runtime_names::is_runtime_source)
                {
                    function.kind = "runtime";
                }
                frames.push(Symbolized {
                    function,
                    file: file.map(str::to_owned),
                    source_digest: file.and_then(|file| self.source_digests.get(file)).copied(),
                    line,
                    col,
                    inlined: true,
                });
            }
            if let Some(last) = frames.last_mut() {
                last.inlined = false;
                last.function = match (physical, last.function.take()) {
                    (Some(raw), Some(mut resolved)) => {
                        resolved.instance = raw.to_owned();
                        Some(resolved)
                    }
                    (Some(raw), None) => Some(physical_function(raw)),
                    (None, resolved) => resolved,
                };
                return Ok(frames);
            }
        }
        Ok(vec![Symbolized {
            function: self.symbol(address).map(|symbol| match &symbol.definition {
                Some(definition) => function(&symbol.name, definition, Some(definition), true),
                None => physical_function(&symbol.name),
            }),
            ..Symbolized::default()
        }])
    }
}

fn dwarf_context(
    file: &object::File<'_>,
    section_name: impl Fn(gimli::SectionId) -> Cow<'static, str>,
) -> Result<addr2line::Context<Reader>> {
    let dwarf = gimli::Dwarf::load(|id| -> object::Result<Reader> {
        let name = section_name(id);
        let bytes = file
            .section_by_name(&name)
            .map(|s| s.uncompressed_data())
            .transpose()?;
        Ok(EndianArcSlice::new(
            Arc::from(bytes.unwrap_or_default().as_ref()),
            LittleEndian,
        ))
    })?;
    Ok(addr2line::Context::from_dwarf(dwarf)?)
}

fn physical_function(raw: &str) -> Function {
    let name = addr2line::demangle_auto(Cow::Borrowed(raw), None);
    function(raw, &name, None, false)
}

fn function(raw: &str, name: &str, definition: Option<&str>, hirsel_unit: bool) -> Function {
    let is_hirsel = hirsel_unit
        || raw
            .strip_prefix('h')
            .and_then(|tail| tail.as_bytes().get(..64))
            .is_some_and(|digest| digest.iter().all(u8::is_ascii_hexdigit));
    let kind = if is_hirsel {
        "hirsel"
    } else if crate::runtime_names::is_runtime(raw) {
        "runtime"
    } else {
        "foreign"
    };
    Function {
        def_path: (kind == "hirsel")
            .then(|| definition.map(str::to_owned))
            .flatten(),
        instance: raw.to_owned(),
        name: name.to_owned(),
        kind,
    }
}

fn is_hirsel_unit(unit: UnitRef<'_, Reader>) -> Result<bool> {
    use gimli::Reader as _;
    let mut entries = unit.entries();
    let Some(root) = entries.next_dfs()? else {
        return Ok(false);
    };
    let Some(producer) = root.attr_value(gimli::DW_AT_producer) else {
        return Ok(false);
    };
    Ok(unit.attr_string(producer)?.to_string_lossy()? == "Hirsel")
}

/// Hirsel writes the source-root-relative path in the line table's file name.
fn declaration(
    unit: UnitRef<'_, Reader>,
    entry: &gimli::DebuggingInformationEntry<Reader>,
) -> Result<Option<(String, u32, Option<u32>)>> {
    use gimli::Reader as _;
    let number = |attr| {
        u32::try_from(entry.attr_value(attr)?.udata_value()?)
            .ok()
            .filter(|&n| n != 0)
    };
    let (Some(AttributeValue::FileIndex(index)), Some(line)) = (
        entry.attr_value(gimli::DW_AT_decl_file),
        number(gimli::DW_AT_decl_line),
    ) else {
        return Ok(None);
    };
    let Some(file) = unit
        .line_program
        .as_ref()
        .and_then(|p| p.header().file(index))
    else {
        return Ok(None);
    };
    let path = unit
        .attr_string(file.path_name())?
        .to_string_lossy()?
        .into_owned();
    Ok(Some((path, line, number(gimli::DW_AT_decl_column))))
}

fn dwarf_name(
    unit: UnitRef<'_, Reader>,
    offset: UnitOffset<usize>,
    attributes: &[gimli::DwAt],
) -> Result<Option<String>> {
    use gimli::Reader as _;
    dwarf_origin(unit, offset, |unit, entry| {
        for &attribute in attributes {
            if let Some(name) = entry.attr_value(attribute) {
                let name = unit.attr_string(name)?.to_string_lossy()?.into_owned();
                if !name.is_empty() {
                    return Ok(Some(name));
                }
            }
        }
        Ok(None)
    })
}

fn dwarf_origin<T>(
    original: UnitRef<'_, Reader>,
    mut offset: UnitOffset<usize>,
    read: impl Fn(UnitRef<'_, Reader>, &gimli::DebuggingInformationEntry<Reader>) -> Result<Option<T>>,
) -> Result<Option<T>> {
    let mut visited = HashSet::new();
    let mut other = None;
    loop {
        let unit = other.as_ref().map_or(original, |u: &gimli::Unit<Reader>| {
            u.unit_ref(original.dwarf)
        });
        if !visited.insert(offset.to_unit_section_offset(&unit.header)) {
            return Err("DWARF definition origin contains a cycle".into());
        }
        let entry = unit.entry(offset)?;
        if let Some(value) = read(unit, &entry)? {
            return Ok(Some(value));
        }
        match entry
            .attr_value(gimli::DW_AT_abstract_origin)
            .or_else(|| entry.attr_value(gimli::DW_AT_specification))
        {
            Some(AttributeValue::UnitRef(next)) => offset = next,
            Some(AttributeValue::DebugInfoRef(next)) => {
                let mut headers = unit.dwarf.units();
                loop {
                    let Some(header) = headers.next()? else {
                        return Ok(None);
                    };
                    if let Some(next_offset) = next.to_unit_offset(&header) {
                        other = Some(unit.dwarf.unit(header)?);
                        offset = next_offset;
                        break;
                    }
                }
            }
            _ => return Ok(None),
        }
    }
}

pub(crate) fn host_fiber_invocation(name: &str) -> bool {
    let name = addr2line::demangle_auto(Cow::Borrowed(name), None);
    name.starts_with("<hirsel_rt_kernel::fiber::Stack>::call::invoke")
        || name.starts_with("hirsel_rt_kernel::fiber::Stack::call::invoke")
}

pub(crate) fn fiber_boundary(name: &str) -> bool {
    let name = addr2line::demangle_auto(Cow::Borrowed(name), None);
    name.contains("hirsel_stack::fiber_start") || name.contains("hirsel_stack::switch")
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[test]
    fn sampled_x86_return_uses_the_restored_frame_pointer() {
        let elf = include_bytes!("../testdata/host-guest.elf");
        // Replace the `ret` and its alignment padding with a jump to fixture_guest.
        let mut tail_jump = elf.to_vec();
        tail_jump[0x100a..0x100f].copy_from_slice(&[0xe9, 1, 0, 0, 0]);
        let pc = 0x40100a;
        let return_address = 0x40101au64;
        let registers = Registers::new(pc, 0x8000, 0x9000, pc);
        let bytes = return_address.to_le_bytes();
        let stack = Stack {
            base: registers.sp,
            bytes: &bytes,
        };
        for bytes in [elf.as_slice(), tail_jump.as_slice()] {
            let image = Image::parse(bytes, SymbolSource::SymtabOnly, true).unwrap();
            let mut context = gimli::UnwindContext::new();
            let Step::Caller(caller) =
                image.unwind_step(pc, &mut context, &registers, &stack, true)
            else {
                panic!("the sampled epilogue must unwind after RBP has already been popped");
            };
            assert_eq!(
                (caller.pc, caller.sp, caller.fp),
                (return_address, 0x8008, Some(0x9000))
            );
            assert!(matches!(
                image.unwind_step(pc, &mut context, &registers, &stack, false),
                Step::Truncated
            ));
        }
    }

    #[test]
    fn static_ifunc_jump_names_the_resolver_and_unwinds_to_the_call() {
        let elf = include_bytes!("../testdata/iplt.elf");
        let image = Image::parse(elf, SymbolSource::SymtabOnly, true).unwrap();
        let pc = 0x12e0;
        let caller = 0x12c5u64;
        let registers = Registers::new(pc, 0x8000, 0x9000, pc);
        let word = caller.to_le_bytes();
        let stack = Stack {
            base: registers.sp,
            bytes: &word,
        };
        let mut context = gimli::UnwindContext::new();

        assert_eq!(
            image.frames(pc).unwrap()[0].function.as_ref().unwrap().name,
            "pick@iplt"
        );
        let Step::Caller(next) = image.unwind_step(pc, &mut context, &registers, &stack, true)
        else {
            panic!("the indirect jump keeps the caller's return address at RSP");
        };
        assert_eq!((next.pc, next.sp, next.fp), (caller, 0x8008, Some(0x9000)));
        assert!(matches!(
            image.unwind_step(pc + 6, &mut context, &registers, &stack, true),
            Step::MissingCfi
        ));
    }

    #[test]
    fn plt_lazy_binding_instructions_do_not_use_the_jump_rule() {
        let elf = include_bytes!("../testdata/plt.elf");
        let image = Image::parse(elf, SymbolSource::SymtabOnly, true).unwrap();
        let word = 0x13b1u64.to_le_bytes();
        let stack = Stack {
            base: 0x8000,
            bytes: &word,
        };
        let mut context = gimli::UnwindContext::new();
        for pc in [0x13c0, 0x13c6, 0x13d6, 0x13db] {
            let registers = Registers::new(pc, stack.base, 0, pc);
            assert!(matches!(
                image.unwind_step(pc, &mut context, &registers, &stack, true),
                Step::MissingCfi
            ));
        }
    }

    #[test]
    fn detached_debug_preserves_native_source_without_hirsel_rows() {
        let linked = include_bytes!("../testdata/host-guest.debug");
        let stripped = include_bytes!("../testdata/host-guest.elf");
        let debug = hirsel_native_link::native_debug::bind_linked(
            std::iter::empty::<(_, ())>(),
            &hirsel_core_ir::source::SourceMap::default(),
            &[],
            &[],
            linked,
        )
        .unwrap();
        let image = Image::parse(stripped, SymbolSource::DetachedDwarf(debug), true).unwrap();
        let frames = image.frames(0x401004).unwrap();
        assert_eq!(frames[0].function.as_ref().unwrap().name, "fixture_host");
        assert!(frames[0].file.as_ref().unwrap().ends_with("fixture-host.c"));
        assert_eq!(frames[0].line, Some(7));
        assert!(image.frames(0x40100b).unwrap()[0].function.is_none());
    }

    #[test]
    fn symbol_packaging_resolves_host_and_guest_source_only_for_the_matched_image() {
        use hirsel_native_link::native_debug::{Identity, resolve_symbols};

        let executable = include_bytes!("../testdata/host-guest.elf");
        let detached = include_bytes!("../testdata/host-guest.debug");
        let dir = tempfile::tempdir().unwrap();
        let image_path = dir.path().join("hirsel-fixture");
        let file = object::File::parse(executable.as_slice()).unwrap();
        let sidecar = Identity::of(&file, executable).unwrap().path(&image_path);
        std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        std::fs::write(&sidecar, detached).unwrap();
        let symbols = resolve_symbols(&image_path, executable, None).unwrap();
        let image = Image::parse(executable, symbols, true).unwrap();
        let expected = [
            (0x401000, "fixture_host", "fixture-host.c", 7),
            (0x401010, "fixture_guest", "fixture-guest.hirsel", 13),
        ];
        for (pc, name, file, line) in expected {
            let frames = image.frames(pc).unwrap();
            let frame = &frames[0];
            assert_eq!(frame.function.as_ref().unwrap().name, name);
            assert!(frame.file.as_ref().unwrap().ends_with(file), "{frame:?}");
            assert_eq!(frame.line, Some(line));
        }
        // Keep the correct sidecar installed so an explicit mismatched sidecar
        // also tests that resolution does not silently search the default path.
        let wrong = dir.path().join("wrong.debug");
        std::fs::write(&wrong, include_bytes!("../testdata/llvm-inline.debug")).unwrap();
        let symbols = resolve_symbols(&image_path, executable, Some(&wrong)).unwrap();
        let image = Image::parse(executable, symbols, true).unwrap();
        for (pc, _, _, _) in expected {
            assert!(
                image
                    .frames(pc)
                    .unwrap()
                    .iter()
                    .all(|frame| frame.line.is_none())
            );
        }
    }

    #[test]
    fn llvm_inline_names_and_instances_come_from_the_abstract_origin() {
        let debug = include_bytes!("../testdata/llvm-inline.debug");
        let image = Image::parse(debug, SymbolSource::EmbeddedDwarf, true).unwrap();
        for (pc, path, instance) in [
            (
                0xe8460,
                "local/profile_fixture@1/main/hot",
                "h07301edc14ac8801a90e79a09a70a42597e6ecfbd426bf05c48d66cbe0b1db54",
            ),
            (
                0xe8504,
                "local/profile_fixture@1/main/cold",
                "heee59e3450756e1cb1ae2599e6df172589f23f3ee0703d71894c20e849376ff6",
            ),
        ] {
            let frames = image.frames(pc).unwrap();
            let leaf = &frames[0];
            assert!(leaf.inlined);
            let function = leaf.function.as_ref().unwrap();
            assert_eq!(function.name, path);
            assert_eq!(function.def_path.as_deref(), Some(path));
            assert_eq!(function.instance, instance);
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod linked_debug_tests;
