//! Immutable linker input. Only the compiler that emits a changed member reads
//! its ELF. The next layout resolves its neighbors from these symbol and section rows.
use super::*;
use std::sync::OnceLock;

pub struct LinkMember {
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
    pub(super) flags: SectionFlags,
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
    pub(super) rip_load: bool,
}

impl LinkMember {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let file = object::File::parse(bytes).map_err(|e| e.to_string())?;
        if file.format() != object::BinaryFormat::Elf {
            return refuse(format_args!("a {:?} object is not ELF", file.format()));
        }
        let mut sections = BTreeMap::new();
        for section in file.sections() {
            let flags = section.flags();
            let alloc = matches!(flags, SectionFlags::Elf { sh_flags, .. } if sh_flags.contains(elf::SHF_ALLOC));
            // Non-allocated sections cannot contribute bytes or relocations.
            if !alloc {
                continue;
            }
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
                        rip_load,
                    }
                })
                .collect();
            sections.insert(
                section.index().0,
                Section {
                    name: section.name().map_err(|e| e.to_string())?.into(),
                    flags,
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
            symbols.insert(
                symbol.index().0,
                Symbol {
                    name: symbol.name_bytes().map_err(|e| e.to_string())?.into(),
                    global: symbol.is_global(),
                    weak: symbol.is_weak(),
                    undefined: symbol.is_undefined(),
                    home: symbol.section(),
                    address: symbol.address(),
                },
            );
            if symbol.kind() == object::SymbolKind::Text
                && let Some(section) = symbol.section_index().and_then(|i| sections.get_mut(&i.0))
            {
                section.functions.push(Function {
                    address: symbol.address(),
                    size: symbol.size(),
                    name: symbol.index(),
                });
            }
        }
        Ok(Self {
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
            .ok_or_else(|| "invalid ELF symbol index".into())
    }
}

impl Section {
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
