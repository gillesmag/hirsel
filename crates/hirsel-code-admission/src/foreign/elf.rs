//! FFI-3 admission of an ELF archive member.
use super::SymbolKind;
use super::{Import, Member, Symbol};
use hirsel_core_ir::decode::{Debit, DecodeResult};
use hirsel_core_layout::Target;
use object::read::elf::{ElfFile64, FileHeader, SectionHeader, Sym};
use object::{LittleEndian, elf};

const LLVM_ADDRSIG: elf::SectionType = elf::SectionType(0x6fff_4c03);

/// The member `bytes` holds, or `None` when it is not a relocatable object for
/// `target`. What the member keeps is charged to `budget`.
pub(super) fn parse_member(
    bytes: &[u8],
    name: &str,
    target: Target,
    budget: &Debit<'_>,
) -> DecodeResult<Option<Member>> {
    macro_rules! or_none {
        ($e:expr) => {
            match $e {
                Ok(value) => value,
                Err(_) => return Ok(None),
            }
        };
    }
    let (machine, unwind, irelative) = match target {
        Target::X86_64Linux => (
            elf::EM_X86_64,
            elf::SHT_X86_64_UNWIND,
            elf::R_X86_64_IRELATIVE,
        ),
        Target::Aarch64Linux => (
            elf::EM_AARCH64,
            elf::SHT_AARCH64_ATTRIBUTES,
            elf::R_AARCH64_IRELATIVE,
        ),
        Target::Aarch64Darwin | Target::Aarch64Ios | Target::Aarch64IosSim => return Ok(None),
    };
    let endian = LittleEndian;
    let file = or_none!(ElfFile64::<LittleEndian>::parse(bytes));
    let header = file.elf_header();
    if header.e_type(endian) != elf::ET_REL
        || header.e_machine(endian) != machine
        || !matches!(
            header.e_ident().os_abi,
            elf::ELFOSABI_NONE | elf::ELFOSABI_GNU
        )
    {
        return Ok(None);
    }
    budget.charge_bytes(name.len())?;
    let mut member = Member {
        name: name.into(),
        symbols: vec![],
        imports: vec![],
        abi: vec![],
        bad_feature: None,
    };
    let sections = file.elf_section_table();
    let mut stack = false;
    let mut first_bad_symbol = None;
    for (index, section) in sections.enumerate().skip(1) {
        let kind = section.sh_type(endian);
        let name = or_none!(sections.section_name(endian, section));
        let content = or_none!(section.data(endian, bytes));
        if (!matches!(
            kind,
            elf::SHT_NULL
                | elf::SHT_PROGBITS
                | elf::SHT_NOBITS
                | elf::SHT_SYMTAB
                | elf::SHT_STRTAB
                | elf::SHT_RELA
                | elf::SHT_REL
                | elf::SHT_NOTE
                | elf::SHT_GROUP
        ) && kind != LLVM_ADDRSIG
            && kind != unwind)
            || forbidden_section(name)
            || (kind == elf::SHT_NOTE
                && !matches!(name, b".note.GNU-stack" | b".note.gnu.property"))
        {
            member.bad_feature.get_or_insert_with(|| {
                let section_type = if kind == LLVM_ADDRSIG {
                    "SHT_LLVM_ADDRSIG".to_owned()
                } else {
                    elf::machine_names(machine)
                        .sht
                        .name(kind)
                        .map_or_else(|| format!("{:#x}", kind.0), str::to_owned)
                };
                format!(
                    "section {} of type {section_type}",
                    String::from_utf8_lossy(name)
                )
            });
        }
        if name == b".note.GNU-stack" {
            stack = true;
            if section.sh_flags(endian).contains(elf::SHF_EXECINSTR) {
                member
                    .bad_feature
                    .get_or_insert_with(|| "an executable stack".into());
            }
        }
        if name == b".hirsel_abi" {
            // A non-PROGBITS section with this name cannot supply ABI text.
            let text = (kind == elf::SHT_PROGBITS).then(|| content.to_vec());
            budget.charge_bytes(text.as_ref().map_or(0, Vec::len))?;
            budget.reserve(&mut member.abi, 1)?;
            member.abi.push(text);
        }
        if matches!(kind, elf::SHT_SYMTAB | elf::SHT_DYNSYM) {
            let table = or_none!(sections.symbol_table_by_index(endian, bytes, index));
            for (index, symbol) in table.enumerate().skip(1) {
                let name = or_none!(table.symbol_name(endian, symbol)).to_vec();
                let bind = symbol.st_bind();
                if first_bad_symbol.is_none() {
                    if symbol.st_type() == elf::STT_GNU_IFUNC {
                        first_bad_symbol = Some(format!(
                            "indirect function {}",
                            String::from_utf8_lossy(&name)
                        ));
                    } else if bind == elf::STB_GNU_UNIQUE {
                        first_bad_symbol = Some(format!(
                            "symbol {} with binding STB_GNU_UNIQUE",
                            String::from_utf8_lossy(&name)
                        ));
                    }
                }
                if !matches!(bind, elf::STB_GLOBAL | elf::STB_WEAK) {
                    continue;
                }
                if symbol.st_shndx(endian) == elf::SHN_UNDEF {
                    if !name.is_empty() {
                        let kind = match symbol.st_type() {
                            elf::STT_FUNC => Some(SymbolKind::Function),
                            elf::STT_OBJECT => Some(SymbolKind::Object),
                            _ => None,
                        };
                        budget.charge_bytes(name.len())?;
                        budget.reserve(&mut member.imports, 1)?;
                        member.imports.push(Import { name, kind });
                    }
                    continue;
                }
                let strong_function = bind == elf::STB_GLOBAL
                    && symbol.st_type() == elf::STT_FUNC
                    && symbol.st_visibility() == elf::STV_DEFAULT
                    && or_none!(table.symbol_section(endian, symbol, index))
                        .is_some_and(|index| sections.section(index).is_ok());
                budget.charge_bytes(name.len())?;
                budget.reserve(&mut member.symbols, 1)?;
                member.symbols.push(Symbol {
                    name,
                    strong_function,
                    macho_common: false,
                });
            }
        }
    }
    if !stack {
        member
            .bad_feature
            .get_or_insert_with(|| "no .note.GNU-stack".into());
    }
    member.bad_feature = member.bad_feature.or(first_bad_symbol);
    budget.charge_bytes(member.bad_feature.as_ref().map_or(0, String::len))?;
    if member.bad_feature.is_none() {
        for section in sections.iter().skip(1) {
            let rel = or_none!(section.rel(endian, bytes));
            let rela = or_none!(section.rela(endian, bytes));
            if rel.is_some_and(|(rows, _)| rows.iter().any(|r| r.r_type(endian) == irelative))
                || rela.is_some_and(|(rows, _)| {
                    rows.iter().any(|r| r.r_type(endian, false) == irelative)
                })
            {
                member.bad_feature = Some("an IRELATIVE relocation".into());
                break;
            }
        }
    }
    Ok(Some(member))
}

fn forbidden_section(name: &[u8]) -> bool {
    let c_identifier = name.split_first().is_some_and(|(&first, tail)| {
        (first == b'_' || first.is_ascii_alphabetic())
            && tail.iter().all(|b| *b == b'_' || b.is_ascii_alphanumeric())
    });
    c_identifier
        || [
            b".init".as_slice(),
            b".fini",
            b".ctors",
            b".dtors",
            b".init_array",
            b".fini_array",
            b".preinit_array",
        ]
        .iter()
        .any(|prefix| {
            name.strip_prefix(*prefix)
                .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(b"."))
        })
}
