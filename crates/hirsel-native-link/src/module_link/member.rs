//! Immutable linker input. Only the compiler that emits a changed member reads
//! its object file. The next layout resolves its neighbors from these symbol and section rows.
use super::*;
use std::sync::OnceLock;

pub struct LinkMember {
    pub(super) format: ObjectFormat,
    pub(super) arch: object::Architecture,
    pub(super) symbols: BTreeMap<usize, Symbol>,
    pub(super) sections: BTreeMap<usize, Section>,
}

#[derive(PartialEq)]
pub(super) struct Symbol {
    pub(super) name: Box<[u8]>,
    pub(super) global: bool,
    pub(super) weak: bool,
    pub(super) undefined: bool,
    pub(super) home: SymbolSection,
    pub(super) address: u64,
}

#[derive(PartialEq)]
pub(super) struct Function {
    pub(super) address: u64,
    pub(super) size: u64,
    pub(super) name: SymbolIndex,
}

pub(super) struct Section {
    pub(super) name: String,
    pub(super) kind: SectionKind,
    pub(super) address: u64,
    pub(super) align: u64,
    pub(super) size: u64,
    pub(super) data: Result<Box<[u8]>, String>,
    pub(super) relocations: Vec<Reloc>,
    pub(super) functions: Vec<Function>,
    pub(super) displacements: OnceLock<BTreeMap<u64, u8>>,
}

#[derive(PartialEq)]
pub(super) struct Reloc {
    pub(super) site: u64,
    pub(super) flags: RelocationFlags,
    pub(super) target: RelocationTarget,
    pub(super) addend: i64,
    pub(super) subtractor: Option<SymbolIndex>,
    pub(super) rip_load: bool,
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
        let mut sections = BTreeMap::new();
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
            let relocations = section
                .relocations()
                .map(|(site, relocation)| {
                    let rip_load = site
                        .checked_sub(2)
                        .and_then(|n| usize::try_from(n).ok())
                        .and_then(|i| data.as_ref().ok()?.get(i))
                        == Some(&0x8b);
                    Reloc {
                        site,
                        flags: relocation.flags(),
                        target: relocation.target(),
                        addend: relocation.addend(),
                        subtractor: relocation.subtractor(),
                        rip_load,
                    }
                })
                .collect();
            sections.insert(
                section.index().0,
                Section {
                    name: name.into(),
                    kind,
                    address: section.address(),
                    align: section.align(),
                    size: section.size(),
                    data: data.map(Into::into),
                    relocations,
                    functions: Vec::new(),
                    displacements: OnceLock::new(),
                },
            );
        }
        let mut symbols = BTreeMap::new();
        for symbol in file.symbols() {
            let section = symbol.section_index().and_then(|i| sections.get_mut(&i.0));
            let address = symbol
                .address()
                .checked_sub(section.as_ref().map_or(0, |s| s.address))
                .ok_or("symbol before its section")?;
            let raw = symbol.name_bytes().map_err(|e| e.to_string())?;
            let name = match format {
                ObjectFormat::Elf => raw,
                ObjectFormat::MachO => raw.strip_prefix(b"_").unwrap_or(raw),
            };
            symbols.insert(
                symbol.index().0,
                Symbol {
                    name: name.into(),
                    global: symbol.is_global(),
                    weak: symbol.is_weak(),
                    undefined: symbol.is_undefined(),
                    home: symbol.section(),
                    address,
                },
            );
            if symbol.kind() == object::SymbolKind::Text
                && let Some(section) = section
            {
                section.functions.push(Function {
                    address,
                    size: symbol.size(),
                    name: symbol.index(),
                });
            }
        }
        match format {
            ObjectFormat::Elf => (),
            ObjectFormat::MachO => {
                // Mach-O nlist entries have no size. Function extents end at the
                // next text symbol (or section end), regardless of its nlist order.
                for section in sections.values_mut() {
                    section.functions.sort_by_key(|f| f.address);
                    section.functions.dedup_by_key(|f| f.address);
                    let mut end = section.size;
                    for function in section.functions.iter_mut().rev() {
                        function.size = end
                            .checked_sub(function.address)
                            .ok_or("function outside text")?;
                        end = function.address;
                    }
                }
            }
        }
        Ok(Self {
            format,
            arch: file.architecture(),
            sections,
            symbols,
        })
    }

    pub(super) fn section(&self, n: usize) -> Result<&Section, String> {
        self.sections
            .get(&n)
            .ok_or_else(|| "a reference into an unallocated or missing section".into())
    }
    pub(super) fn symbol(&self, index: SymbolIndex) -> Result<&Symbol, String> {
        self.symbols
            .get(&index.0)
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
    pub(super) fn rip_fields(&self) -> Result<&BTreeMap<u64, u8>, String> {
        let code = self.bytes()?;
        Ok(self.displacements.get_or_init(|| {
            let boundaries = self
                .functions
                .iter()
                .flat_map(|f| [f.address, f.address.saturating_add(f.size)])
                .filter(|&offset| offset < code.len() as u64)
                .map(|offset| offset as usize)
                .collect();
            x86_rip_fields(code, boundaries)
        }))
    }
}
