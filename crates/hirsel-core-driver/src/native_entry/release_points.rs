//! Keep source records under the same ELF GC as the code that uses them.
//! The original absolute relocation still writes the numeric site word.
use super::{Result, SourceMap, error};
use hirsel_core_ir::source::site_item_symbol;
use hirsel_core_layout::source_positions::{LINKED_FILE_SECTION, LINKED_POINT_PREFIX, SITE_END};
use object::elf::{self, FileHeader64, Rela64, SectionHeader64, Sym64};
use object::pod::bytes_of_slice;
use object::read::elf::{ElfFile64, SectionHeader as _, Sym as _};
use object::{LittleEndian as Le, Object as _, ObjectSymbol as _, SectionIndex};
use std::collections::{BTreeSet, HashMap};

pub(crate) struct Points<'a> {
    bindings: HashMap<&'a [u8], u64>,
    referenced: BTreeSet<u64>,
}

impl<'a> Points<'a> {
    pub(crate) fn from_entry(entry: &'a [u8]) -> Result<Self> {
        let entry = ElfFile64::<Le>::parse(entry).map_err(error)?;
        let bindings = entry
            .symbols()
            .filter_map(|symbol| {
                let name = symbol.name_bytes().ok()?;
                site_item_symbol(name)?;
                Some((name, symbol.address()))
            })
            .collect();
        Ok(Self {
            bindings,
            referenced: BTreeSet::new(),
        })
    }

    /// Append replacement relocation and symbol tables when this member
    /// references sites. Preserve every original section and symbol index.
    pub(crate) fn mark(
        &mut self,
        member: &[u8],
        tables: &mut Vec<u8>,
    ) -> Result<Option<FileHeader64<Le>>> {
        let elf = ElfFile64::<Le>::parse(member).map_err(error)?;
        let endian = elf.endian();
        let sections = elf.elf_section_table();
        let symbols = elf.elf_symbol_table();
        let strings = symbols.strings();
        let bindings: Vec<_> = symbols
            .symbols()
            .iter()
            .map(|symbol| {
                let name = symbol.name(endian, strings).map_err(error)?;
                Ok(self.bindings.get(name).copied())
            })
            .collect::<Result<_>>()?;
        if bindings.iter().all(Option::is_none) {
            return Ok(None);
        }
        let mut headers: Vec<_> = sections.iter().copied().collect();
        let mut extra = HashMap::new();
        let mut names = Vec::new();
        let mut relocations = Vec::new();
        let str_index = symbols.string_section();
        let str_header = sections.section(str_index).map_err(error)?;
        let str_data = str_header.data(endian, member).map_err(error)?;
        for (index, section) in sections.enumerate() {
            if section.sh_type(endian) != elf::SHT_RELA || section.link(endian) != symbols.section()
            {
                continue;
            }
            let target = sections
                .section(SectionIndex(section.sh_info(endian) as usize))
                .map_err(error)?;
            if target.sh_flags(endian).0 & elf::SHF_ALLOC.0 == 0 {
                continue;
            }
            let entries: &[Rela64<Le>] = section.data_as_array(endian, member).map_err(error)?;
            relocations.clear();
            for entry in entries {
                relocations.push(*entry);
                let symbol = entry.r_sym(endian, false) as usize;
                let Some(base) = bindings.get(symbol).copied().flatten() else {
                    continue;
                };
                let site = base
                    .checked_add_signed(entry.r_addend.get(endian))
                    .filter(|site| (1..SITE_END).contains(site))
                    .ok_or_else(|| format!("source site outside the linked site space: {base}"))?;
                self.referenced.insert(site);
                let count = extra.len();
                let ordinal = match extra.entry(site) {
                    std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let number = u32::try_from(symbols.len() + count).map_err(error)?;
                        let name = u32::try_from(str_data.len() + names.len()).map_err(error)?;
                        names.extend_from_slice(point_symbol(site).as_bytes());
                        names.push(0);
                        e.insert(number);
                        number
                    }
                };
                let mut edge = *entry;
                // R_X86_64_NONE and R_AARCH64_NONE both use relocation type
                // zero. LLD follows its target for GC without writing bytes.
                edge.r_info.set(endian, u64::from(ordinal) << 32);
                edge.r_addend.set(endian, 0);
                relocations.push(edge);
            }
            if relocations.len() != entries.len() {
                replace(
                    tables,
                    member.len(),
                    &mut headers[index.0],
                    bytes_of_slice(&relocations),
                );
            }
        }
        if extra.is_empty() {
            return Ok(None);
        }
        replace(tables, member.len(), &mut headers[str_index.0], str_data);
        tables.extend_from_slice(&names);
        headers[str_index.0]
            .sh_size
            .set(endian, (str_data.len() + names.len()) as u64);

        let mut extended = symbols.symbols().to_vec();
        let mut offset = str_data.len();
        for name in names.split_inclusive(|&byte| byte == 0) {
            let mut symbol = Sym64::default();
            symbol
                .st_name
                .set(endian, u32::try_from(offset).map_err(error)?);
            symbol.st_info = elf::SymbolInfo::new(elf::STB_GLOBAL, elf::STT_NOTYPE);
            symbol.st_other = elf::STV_HIDDEN.into();
            extended.push(symbol);
            offset += name.len();
        }
        replace(
            tables,
            member.len(),
            &mut headers[symbols.section().0],
            bytes_of_slice(&extended),
        );
        for (index, section) in sections.enumerate() {
            if section.sh_type(endian) == elf::SHT_SYMTAB_SHNDX
                && section.link(endian) == symbols.section()
            {
                let data = section.data(endian, member).map_err(error)?;
                replace(tables, member.len(), &mut headers[index.0], data);
                tables.resize(tables.len() + extra.len() * 4, 0);
                headers[index.0]
                    .sh_size
                    .set(endian, (data.len() + extra.len() * 4) as u64);
            }
        }
        let mut header: FileHeader64<Le> = *elf.elf_header();
        let aligned = (member.len() + tables.len()).next_multiple_of(8);
        tables.resize(aligned - member.len(), 0);
        header.e_shoff.set(endian, aligned as u64);
        tables.extend_from_slice(bytes_of_slice(&headers));
        Ok(Some(header))
    }

    pub(crate) fn emit(
        self,
        sources: &SourceMap,
        architecture: object::Architecture,
    ) -> Result<Vec<u8>> {
        use hirsel_core_layout::source_positions::LINKED_POINT_BYTES;
        use object::write::{Object, Relocation, Symbol, SymbolSection};
        use object::{
            BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags, SymbolKind,
            SymbolScope,
        };

        let mut output = Object::new(BinaryFormat::Elf, architecture, Endianness::Little);
        let starts = sources.site_starts()?;
        let positions = sources.positions();
        let mut file_symbols = HashMap::new();
        let relative = match architecture {
            object::Architecture::X86_64 => elf::R_X86_64_PC32,
            object::Architecture::Aarch64 => elf::R_AARCH64_PREL32,
            _ => return Err(format!("unsupported release site target {architecture:?}")),
        };
        for site in self.referenced {
            let index = starts.partition_point(|&start| start <= site) - 1;
            let suffix = (site - starts[index]) as usize;
            let (line, column) = positions.file_position(index, suffix).ok_or_else(|| {
                format!(
                    "linked site {site} is outside {}",
                    sources.files[index].path
                )
            })?;
            let file = &sources.files[index];
            let file_symbol = *file_symbols.entry(index).or_insert_with(|| {
                let section = output.add_section(
                    Vec::new(),
                    LINKED_FILE_SECTION.as_bytes().into(),
                    SectionKind::ReadOnlyData,
                );
                let mut bytes = (file.path.len() as u32).to_le_bytes().to_vec();
                bytes.extend_from_slice(&file.digest.0);
                bytes.extend_from_slice(file.path.as_bytes());
                output.set_section_data(section, bytes, 1);
                output.section_symbol(section)
            });
            let section = output.add_section(
                Vec::new(),
                format!("{LINKED_POINT_PREFIX}{site:08x}").into_bytes(),
                SectionKind::ReadOnlyData,
            );
            let mut point = Vec::with_capacity(LINKED_POINT_BYTES);
            for word in [site as u32, line, column, 0] {
                point.extend_from_slice(&word.to_le_bytes());
            }
            output.set_section_data(section, point, 4);
            output.add_symbol(Symbol {
                name: point_symbol(site).into_bytes(),
                value: 0,
                size: LINKED_POINT_BYTES as u64,
                kind: SymbolKind::Data,
                scope: SymbolScope::Linkage,
                weak: false,
                section: SymbolSection::Section(section),
                flags: SymbolFlags::None,
            });
            output
                .add_relocation(
                    section,
                    Relocation {
                        offset: 12,
                        symbol: file_symbol,
                        addend: 0,
                        flags: RelocationFlags::Elf { r_type: relative },
                    },
                )
                .map_err(error)?;
        }
        output.write().map_err(error)
    }
}

fn point_symbol(site: u64) -> String {
    format!("__hirsel_linked_point_{site:08x}")
}

fn replace(output: &mut Vec<u8>, base: usize, header: &mut SectionHeader64<Le>, bytes: &[u8]) {
    let align = header.sh_addralign.get(Le) as usize;
    let aligned = (base + output.len()).next_multiple_of(align.max(1));
    output.resize(aligned - base, 0);
    header.sh_offset.set(Le, aligned as u64);
    header.sh_size.set(Le, bytes.len() as u64);
    output.extend_from_slice(bytes);
}

pub(crate) fn linker_script(linked_sites: bool) -> String {
    let sites = hirsel_core_layout::source_positions::ELF_SECTION;
    let members = if linked_sites {
        use hirsel_core_layout::source_positions as source;
        format!(
            "HIDDEN({start} = .); QUAD({tag}); QUAD(SIZEOF({sites})); \
             QUAD(__hirsel_linked_points_end - {start}); \
             *(SORT_BY_NAME({point}*)) HIDDEN(__hirsel_linked_points_end = .); *({file})",
            start = source::LINKED_TABLE_START,
            tag = source::LINKED_TABLE as u64,
            point = source::LINKED_POINT_PREFIX,
            file = source::LINKED_FILE_SECTION,
        )
    } else {
        format!("*({sites})")
    };
    format!("SECTIONS {{\n{sites} : {{ {members} }}\n}} INSERT AFTER .eh_frame;\n")
}
