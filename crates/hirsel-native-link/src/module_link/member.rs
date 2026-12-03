//! Immutable linker input. Only the compiler that emits a changed member reads
//! its object file. The next layout resolves its neighbors from these symbol and section rows.
use super::*;
use std::sync::OnceLock;

pub struct LinkMember {
    pub(super) format: ObjectFormat,
    pub(super) arch: object::Architecture,
    names: Box<[u8]>,
    symbols: Box<[Symbol]>,
    sections: Box<[(u32, Section)]>,
}

const SYM_GLOBAL: u8 = 1 << 0;
const SYM_WEAK: u8 = 1 << 1;
const SYM_UNDEFINED: u8 = 1 << 2;
const SYM_HOME_SHIFT: u8 = 3;
const SYM_HOME_MASK: u8 = 0b111;

const HOME_UNKNOWN: u8 = 0;
const HOME_NONE: u8 = 1;
const HOME_UNDEFINED: u8 = 2;
const HOME_ABSOLUTE: u8 = 3;
const HOME_COMMON: u8 = 4;
const HOME_SECTION: u8 = 5;

#[derive(PartialEq)]
pub(super) struct Symbol {
    pub(super) address: u64,
    pub(super) index: u32,
    name_start: u32,
    name_len: u32,
    home_section: u32,
    flags: u8,
}

impl Symbol {
    pub(super) fn global(&self) -> bool {
        self.flags & SYM_GLOBAL != 0
    }

    pub(super) fn weak(&self) -> bool {
        self.flags & SYM_WEAK != 0
    }

    pub(super) fn undefined(&self) -> bool {
        self.flags & SYM_UNDEFINED != 0
    }

    pub(super) fn home(&self) -> SymbolSection {
        match (self.flags >> SYM_HOME_SHIFT) & SYM_HOME_MASK {
            HOME_UNKNOWN => SymbolSection::Unknown,
            HOME_NONE => SymbolSection::None,
            HOME_UNDEFINED => SymbolSection::Undefined,
            HOME_ABSOLUTE => SymbolSection::Absolute,
            HOME_COMMON => SymbolSection::Common,
            HOME_SECTION => {
                SymbolSection::Section(object::SectionIndex(self.home_section as usize))
            }
            _ => unreachable!("valid symbol section encoding"),
        }
    }
}

#[derive(PartialEq)]
pub(super) struct Function {
    pub(super) address: u64,
    pub(super) size: u64,
    pub(super) name: SymbolIndex,
}

pub(super) struct Section {
    pub(super) name: Box<str>,
    pub(super) kind: SectionKind,
    pub(super) address: u64,
    pub(super) align: u64,
    pub(super) size: u64,
    pub(super) data: Result<Box<[u8]>, String>,
    pub(super) relocations: Box<[Reloc]>,
    pub(super) functions: Box<[Function]>,
    pub(super) displacements: OnceLock<Box<[(u64, u8)]>>,
}

const RELOC_TARGET_MASK: u8 = 0b11;
const RELOC_TARGET_SYMBOL: u8 = 0;
const RELOC_TARGET_SECTION: u8 = 1;
const RELOC_TARGET_OTHER: u8 = 2;

const RELOC_FLAGS_SHIFT: u8 = 2;
const RELOC_FLAGS_MASK: u8 = 0b11;
const RELOC_FLAGS_ELF: u8 = 0;
const RELOC_FLAGS_MACHO: u8 = 1;
const RELOC_FLAGS_OTHER: u8 = 2;

const RELOC_MACHO_PCREL: u8 = 1 << 4;
const RELOC_MACHO_LEN_SHIFT: u8 = 5;
const RELOC_MACHO_LEN_MASK: u8 = 0b11;
const RELOC_RIP_LOAD: u8 = 1 << 7;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Reloc {
    pub(super) site: u64,
    pub(super) addend: i64,
    r_type: u32,
    target: u32,
    subtractor: u32,
    bits: u8,
}

impl Reloc {
    pub(super) fn flags(&self) -> RelocationFlags {
        match (self.bits >> RELOC_FLAGS_SHIFT) & RELOC_FLAGS_MASK {
            RELOC_FLAGS_ELF => RelocationFlags::Elf {
                r_type: elf::RelocationType(self.r_type),
            },
            RELOC_FLAGS_MACHO => RelocationFlags::MachO {
                r_type: object::macho::RelocationType(self.r_type as u8),
                r_pcrel: self.bits & RELOC_MACHO_PCREL != 0,
                r_length: (self.bits >> RELOC_MACHO_LEN_SHIFT) & RELOC_MACHO_LEN_MASK,
            },
            _ => RelocationFlags::Generic {
                kind: object::RelocationKind::Unknown,
                encoding: object::RelocationEncoding::Generic,
                size: 0,
            },
        }
    }

    pub(super) fn target(&self) -> RelocationTarget {
        match self.bits & RELOC_TARGET_MASK {
            RELOC_TARGET_SYMBOL => RelocationTarget::Symbol(SymbolIndex(self.target as usize)),
            RELOC_TARGET_SECTION => {
                RelocationTarget::Section(object::SectionIndex(self.target as usize))
            }
            _ => RelocationTarget::Absolute,
        }
    }

    pub(super) fn subtractor(&self) -> Option<SymbolIndex> {
        (self.subtractor != u32::MAX).then_some(SymbolIndex(self.subtractor as usize))
    }

    pub(super) fn rip_load(&self) -> bool {
        self.bits & RELOC_RIP_LOAD != 0
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SectionKind {
    Band(Band),
    Writable,
    Tls,
}

impl LinkMember {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let file = object::File::parse(bytes).map_err(|e| e.to_string())?;
        let format =
            crate::native_debug::object_format(file.format()).map_err(|e| e.to_string())?;
        let mut sections: Vec<(u32, Section, Vec<Function>)> = Vec::new();
        for section in file.sections() {
            let name = section.name().map_err(|e| e.to_string())?;
            let kind = match section.flags() {
                SectionFlags::Elf { sh_flags, .. } => {
                    if !sh_flags.contains(elf::SHF_ALLOC) || name.starts_with(".eh_frame") {
                        continue;
                    } else if sh_flags.contains(elf::SHF_TLS) {
                        SectionKind::Tls
                    } else if sh_flags.contains(elf::SHF_EXECINSTR) {
                        SectionKind::Band(Band::Text)
                    } else if !sh_flags.contains(elf::SHF_WRITE)
                        || name.starts_with(".data.rel.ro")
                        || name.starts_with(".bss")
                    {
                        SectionKind::Band(Band::Data)
                    } else {
                        SectionKind::Writable
                    }
                }
                SectionFlags::MachO { flags, .. } => {
                    if flags.contains(object::macho::S_ATTR_DEBUG)
                        || matches!(name, "__eh_frame" | "__compact_unwind")
                    {
                        continue;
                    }
                    match (
                        section.segment_name().map_err(|e| e.to_string())?,
                        section.kind(),
                    ) {
                        (Some("__TEXT"), object::SectionKind::Text) => {
                            SectionKind::Band(Band::Text)
                        }
                        (
                            Some("__TEXT" | "__DATA_CONST"),
                            object::SectionKind::ReadOnlyData | object::SectionKind::ReadOnlyString,
                        ) => SectionKind::Band(Band::Data),
                        (Some("__DATA" | "__DATA_CONST"), object::SectionKind::Data)
                            if name == "__const" =>
                        {
                            SectionKind::Band(Band::Data)
                        }
                        (
                            _,
                            object::SectionKind::Tls
                            | object::SectionKind::UninitializedTls
                            | object::SectionKind::TlsVariables,
                        ) => SectionKind::Tls,
                        _ => SectionKind::Writable,
                    }
                }
                flags => return refuse(format_args!("unsupported section flags {flags:?}")),
            };
            let data = section.data().map_err(|e| e.to_string());
            let mut relocations = Vec::new();
            for (site, relocation) in section.relocations() {
                let rip_load = site
                    .checked_sub(2)
                    .and_then(|n| usize::try_from(n).ok())
                    .and_then(|i| data.as_ref().ok()?.get(i))
                    == Some(&0x8b);
                let (target_kind, target) = match relocation.target() {
                    RelocationTarget::Symbol(i) => (
                        RELOC_TARGET_SYMBOL,
                        u32::try_from(i.0).map_err(|_| "relocation symbol index exceeds u32")?,
                    ),
                    RelocationTarget::Section(i) => (
                        RELOC_TARGET_SECTION,
                        u32::try_from(i.0).map_err(|_| "relocation section index exceeds u32")?,
                    ),
                    _ => (RELOC_TARGET_OTHER, 0),
                };
                let (flags_bits, r_type) = match relocation.flags() {
                    RelocationFlags::Elf { r_type } => {
                        (RELOC_FLAGS_ELF << RELOC_FLAGS_SHIFT, r_type.0)
                    }
                    RelocationFlags::MachO {
                        r_type,
                        r_pcrel,
                        r_length,
                    } if r_length <= RELOC_MACHO_LEN_MASK => (
                        (RELOC_FLAGS_MACHO << RELOC_FLAGS_SHIFT)
                            | if r_pcrel { RELOC_MACHO_PCREL } else { 0 }
                            | (r_length << RELOC_MACHO_LEN_SHIFT),
                        u32::from(r_type.0),
                    ),
                    _ => (RELOC_FLAGS_OTHER << RELOC_FLAGS_SHIFT, 0),
                };
                let subtractor = match relocation.subtractor() {
                    Some(i) => {
                        let index = u32::try_from(i.0)
                            .ok()
                            .filter(|&n| n != u32::MAX)
                            .ok_or("relocation subtractor index exceeds u32")?;
                        index
                    }
                    None => u32::MAX,
                };
                let bits = target_kind | flags_bits | if rip_load { RELOC_RIP_LOAD } else { 0 };
                relocations.push(Reloc {
                    site,
                    addend: relocation.addend(),
                    r_type,
                    target,
                    subtractor,
                    bits,
                });
            }
            let index =
                u32::try_from(section.index().0).map_err(|_| "section index exceeds u32")?;
            sections.push((
                index,
                Section {
                    name: name.into(),
                    kind,
                    address: section.address(),
                    align: section.align(),
                    size: section.size(),
                    data: data.map(Into::into),
                    relocations: relocations.into_boxed_slice(),
                    functions: Box::new([]),
                    displacements: OnceLock::new(),
                },
                Vec::new(),
            ));
        }
        sections.sort_unstable_by_key(|(index, _, _)| *index);

        let mut names = Vec::new();
        let mut symbols = Vec::new();
        for symbol in file.symbols() {
            let section_pos = symbol.section_index().and_then(|i| {
                u32::try_from(i.0)
                    .ok()
                    .and_then(|idx| sections.binary_search_by_key(&idx, |(k, _, _)| *k).ok())
            });
            let address = symbol
                .address()
                .checked_sub(section_pos.map_or(0, |pos| sections[pos].1.address))
                .ok_or("symbol before its section")?;
            let raw = symbol.name_bytes().map_err(|e| e.to_string())?;
            let name = match format {
                ObjectFormat::Elf => raw,
                ObjectFormat::MachO => raw.strip_prefix(b"_").unwrap_or(raw),
            };
            let name_start =
                u32::try_from(names.len()).map_err(|_| "symbol name table exceeds 4 GiB")?;
            let name_len = u32::try_from(name.len()).map_err(|_| "symbol name exceeds 4 GiB")?;
            names.extend_from_slice(name);
            let (home_kind, home_section) = match symbol.section() {
                SymbolSection::Unknown => (HOME_UNKNOWN, 0),
                SymbolSection::None => (HOME_NONE, 0),
                SymbolSection::Undefined => (HOME_UNDEFINED, 0),
                SymbolSection::Absolute => (HOME_ABSOLUTE, 0),
                SymbolSection::Common => (HOME_COMMON, 0),
                SymbolSection::Section(i) => (
                    HOME_SECTION,
                    u32::try_from(i.0).map_err(|_| "symbol section index exceeds u32")?,
                ),
                _ => (HOME_UNKNOWN, 0),
            };
            let mut flags = home_kind << SYM_HOME_SHIFT;
            if symbol.is_global() {
                flags |= SYM_GLOBAL;
            }
            if symbol.is_weak() {
                flags |= SYM_WEAK;
            }
            if symbol.is_undefined() {
                flags |= SYM_UNDEFINED;
            }
            let sym_index =
                u32::try_from(symbol.index().0).map_err(|_| "symbol index exceeds u32")?;
            symbols.push(Symbol {
                address,
                index: sym_index,
                name_start,
                name_len,
                home_section,
                flags,
            });
            if symbol.kind() == object::SymbolKind::Text
                && let Some(pos) = section_pos
            {
                sections[pos].2.push(Function {
                    address,
                    size: symbol.size(),
                    name: symbol.index(),
                });
            }
        }
        symbols.sort_unstable_by_key(|s| s.index);

        let sections = sections
            .into_iter()
            .map(|(index, mut section, mut functions)| {
                match format {
                    ObjectFormat::Elf => (),
                    ObjectFormat::MachO => {
                        // Mach-O nlist entries have no size. Function extents end at the
                        // next text symbol (or section end), regardless of its nlist order.
                        functions.sort_by_key(|f| f.address);
                        functions.dedup_by_key(|f| f.address);
                        let mut end = section.size;
                        for function in functions.iter_mut().rev() {
                            function.size = end
                                .checked_sub(function.address)
                                .ok_or("function outside text")?;
                            end = function.address;
                        }
                    }
                }
                section.functions = functions.into_boxed_slice();
                Ok((index, section))
            })
            .collect::<Result<Vec<_>, String>>()?
            .into_boxed_slice();

        Ok(Self {
            format,
            arch: file.architecture(),
            names: names.into_boxed_slice(),
            symbols: symbols.into_boxed_slice(),
            sections,
        })
    }

    pub(super) fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    pub(super) fn sections(&self) -> &[(u32, Section)] {
        &self.sections
    }

    pub(super) fn symbol_name(&self, symbol: &Symbol) -> &[u8] {
        let start = symbol.name_start as usize;
        &self.names[start..start + symbol.name_len as usize]
    }

    pub(super) fn section(&self, n: usize) -> Result<&Section, String> {
        let key =
            u32::try_from(n).map_err(|_| "a reference into an unallocated or missing section")?;
        self.sections
            .binary_search_by_key(&key, |(index, _)| *index)
            .ok()
            .map(|pos| &self.sections[pos].1)
            .ok_or_else(|| "a reference into an unallocated or missing section".into())
    }

    pub(super) fn symbol(&self, index: SymbolIndex) -> Result<&Symbol, String> {
        let key = u32::try_from(index.0).map_err(|_| "invalid object symbol index")?;
        if let Some(first) = self.symbols.first()
            && let Some(offset) = key.checked_sub(first.index)
            && let Some(sym) = self.symbols.get(offset as usize)
            && sym.index == key
        {
            return Ok(sym);
        }
        self.symbols
            .binary_search_by_key(&key, |s| s.index)
            .ok()
            .map(|pos| &self.symbols[pos])
            .ok_or_else(|| "invalid object symbol index".into())
    }
}

impl Section {
    /// The band of a kept section. A slab host keeps its data writable, so a slab
    /// link places writable data there too.
    pub(super) fn band(&self, object: usize, writable: bool) -> Result<Band, String> {
        match self.kind {
            SectionKind::Band(band) => Ok(band),
            SectionKind::Writable if writable => Ok(Band::Data),
            SectionKind::Writable => refuse(format_args!(
                "object {object} has writable data section {}",
                self.name
            )),
            SectionKind::Tls => refuse(format_args!("thread-local section {}", self.name)),
        }
    }

    pub(super) fn bytes(&self) -> Result<&[u8], String> {
        self.data.as_deref().map_err(Clone::clone)
    }

    pub(super) fn compute_rip_fields(&self) -> Result<Box<[(u64, u8)]>, String> {
        let code = self.bytes()?;
        let boundaries = self
            .functions
            .iter()
            .flat_map(|f| [f.address, f.address.saturating_add(f.size)])
            .filter(|&offset| offset < code.len() as u64)
            .map(|offset| offset as usize)
            .collect();
        Ok(relocation::x86_rip_fields(code, boundaries))
    }

    pub(super) fn rip_fields(&self) -> Result<&[(u64, u8)], String> {
        if let Some(fields) = self.displacements.get() {
            return Ok(fields);
        }
        let computed = self.compute_rip_fields()?;
        Ok(self.displacements.get_or_init(|| computed))
    }
}
