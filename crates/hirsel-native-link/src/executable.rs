//! A standalone ELF container over the development atom layout. The host supplies
//! the runtime, C startup, and admitted foreign symbols. App segments carry their
//! own link addresses, unwind index, and relocations for the PIE loader.
use crate::module_link::{ExecutableAtoms, LinkMember};
use hirsel_core_layout::{Arch, Target};
use object::elf::{self, ProgramHeader64, SectionHeader64};
use object::pod::{bytes_of, bytes_of_slice};
use object::read::elf::ElfFile64;
use object::{LittleEndian as Le, Object as _, ObjectSection as _, ObjectSymbol as _};
use std::io::{self, Error};
use std::sync::Arc;
mod frames;
mod relocations;
mod sections;

const NAMES: &str = ".hirsel_host_names";
const IMPORTS: &str = "__hirsel_atom_host_imports";
const DATA: &str = ".hirsel_atom_data";
pub(crate) fn named_data(label: &str) -> bool {
    label == ".hirsel_launch" || label == hirsel_core_layout::source_positions::ELF_SECTION
}

/// This PROGBITS reservation starts at the end of the host RELRO. Each
/// application's immutable prefix can therefore extend that same protection.
pub const HOST_LAYOUT: &str = "SECTIONS { .hirsel_atom_data ALIGN(ADDR(.relro_padding) + SIZEOF(.relro_padding), CONSTANT(MAXPAGESIZE)) : { *(.hirsel_atom_data) } } INSERT AFTER .relro_padding;";

pub fn data_capacity(atoms: &ExecutableAtoms) -> usize {
    (atoms.image.imports.len() * 8 + atoms.image.data.len())
        .max(65536)
        .next_power_of_two()
}
const ENTRY: &str = ".hirsel_host_entry";
type Elf<'a> = ElfFile64<'a, Le>;
type Program = ProgramHeader64<Le>;
type Section = SectionHeader64<Le>;

pub fn host_object(
    target: Target,
    demands: &[&str],
    imports: &[String],
    capacity: usize,
    align: u64,
) -> io::Result<Vec<u8>> {
    use object::write::{Object, Relocation, Symbol, SymbolSection};
    use object::{
        Architecture, BinaryFormat, Endianness, RelocationFlags, SectionKind, SymbolFlags,
        SymbolKind, SymbolScope,
    };
    let (arch, pointer) = match target.arch() {
        Arch::X86_64 => (Architecture::X86_64, elf::R_X86_64_64),
        Arch::Aarch64 => (Architecture::Aarch64, elf::R_AARCH64_ABS64),
    };
    let mut obj = Object::new(BinaryFormat::Elf, arch, Endianness::Little);
    let code = obj.add_section(Vec::new(), ENTRY.into(), SectionKind::Text);
    obj.append_section_data(code, &[0; 16], 16);
    obj.add_symbol(Symbol {
        name: b"main".to_vec(),
        value: 0,
        size: 16,
        kind: SymbolKind::Text,
        scope: SymbolScope::Linkage,
        weak: false,
        section: SymbolSection::Section(code),
        flags: SymbolFlags::None,
    });
    let room = obj.add_section(Vec::new(), DATA.into(), SectionKind::Data);
    obj.section_mut(room).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_PROGBITS,
        sh_flags: elf::SHF_WRITE | elf::SHF_ALLOC | elf::SHF_GNU_RETAIN,
    };
    obj.append_section_data(room, &vec![0; capacity], align);
    let names = obj.add_section(Vec::new(), NAMES.into(), SectionKind::Other);
    obj.section_mut(names).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_PROGBITS,
        sh_flags: elf::SHF_GNU_RETAIN,
    };
    obj.append_section_data(names, imports.join("\0").as_bytes(), 1);
    let table = obj.add_section(
        Vec::new(),
        b".data.rel.ro.hirsel_host_imports".into(),
        SectionKind::Data,
    );
    obj.section_mut(table).flags = object::SectionFlags::Elf {
        sh_type: elf::SHT_PROGBITS,
        sh_flags: elf::SHF_WRITE | elf::SHF_ALLOC | elf::SHF_GNU_RETAIN,
    };
    obj.append_section_data(table, &vec![0; 8 * imports.len().max(1)], 8);
    obj.add_symbol(Symbol {
        name: IMPORTS.as_bytes().into(),
        value: 0,
        size: 8 * imports.len() as u64,
        kind: SymbolKind::Data,
        scope: SymbolScope::Compilation,
        weak: false,
        section: SymbolSection::Section(table),
        flags: SymbolFlags::None,
    });
    for &name in demands {
        let symbol = obj.add_symbol(Symbol {
            name: name.as_bytes().into(),
            value: 0,
            size: 0,
            kind: SymbolKind::Unknown,
            scope: SymbolScope::Unknown,
            weak: false,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        });
        let Ok(i) = imports.binary_search_by(|import| import.as_str().cmp(name)) else {
            continue;
        };
        obj.add_relocation(
            table,
            Relocation {
                offset: 8 * i as u64,
                symbol,
                addend: 0,
                flags: RelocationFlags::Elf { r_type: pointer },
            },
        )
        .map_err(Error::other)?;
    }
    obj.write().map_err(Error::other)
}

fn segment(
    kind: elf::ProgramType,
    flags: elf::ProgramFlags,
    start: usize,
    len: usize,
    align: usize,
) -> Program {
    Program {
        p_type: object::U32::new(Le, kind),
        p_flags: object::U32::new(Le, flags),
        p_offset: object::U64::new(Le, start as u64),
        p_vaddr: object::U64::new(Le, start as u64),
        p_paddr: object::U64::new(Le, start as u64),
        p_filesz: object::U64::new(Le, len as u64),
        p_memsz: object::U64::new(Le, len as u64),
        p_align: object::U64::new(Le, align as u64),
    }
}
fn pad(out: &mut Vec<u8>, alignment: usize) {
    out.resize(out.len().next_multiple_of(alignment), 0);
}

pub fn fill(
    host: &[u8],
    mut atoms: ExecutableAtoms,
    members: &[Arc<LinkMember>],
) -> io::Result<Vec<u8>> {
    let file = Elf::parse(host).map_err(Error::other)?;
    if file.elf_header().e_type.get(Le) != elf::ET_DYN
        || file.build_id().map_err(Error::other)?.is_some()
    {
        return Err(Error::other(
            "atom host requires a PIE with content-addressed debug identity",
        ));
    }
    let mut ph = file.elf_program_headers().to_vec();
    let loads = ph.iter().filter(|p| p.p_type.get(Le) == elf::PT_LOAD);
    let image = &mut atoms.image;
    let page = loads
        .clone()
        .map(|p| p.p_align.get(Le) as usize)
        .max()
        .unwrap_or(4096)
        .max(4096);
    let start = loads
        .map(|p| (p.p_vaddr.get(Le) + p.p_memsz.get(Le)) as usize)
        .max()
        .unwrap_or(0)
        .max(host.len())
        .next_multiple_of(page);
    let mut out = host.to_vec();
    out.resize(start + (ph.len() + 2) * size_of::<Program>(), 0);
    pad(&mut out, page.max(image.text_align as usize));
    let t = out.len();
    let room = file
        .section_by_name(DATA)
        .ok_or_else(|| Error::other("missing atom host data"))?;
    let d = room.address() as usize;
    let (data_file, capacity) = room
        .file_range()
        .ok_or_else(|| Error::other("empty atom host data"))?;
    let data_file = data_file as usize;
    let mut data = vec![0; image.imports.len() * 8];
    data.append(&mut image.data);
    hirsel_mod::fixup::apply(
        image.target.arch(),
        (&mut image.text, t as u64),
        (&mut data, d as u64),
        image.text_fixups.iter().copied(),
        image.data_fixups.iter().copied(),
    )
    .map_err(|at| Error::other(format!("executable atom fixup {at} out of range")))?;
    let entry = file
        .section_by_name(ENTRY)
        .ok_or_else(|| Error::other("missing atom host entry"))?;
    let at = entry
        .file_range()
        .ok_or_else(|| Error::other("missing host entry bytes"))?
        .0 as usize;
    let delta = (t + image.entry as usize) as i64 - entry.address() as i64;
    match image.target.arch() {
        Arch::X86_64 => {
            out[at] = 0xe9;
            out[at + 1..at + 5].copy_from_slice(
                &i32::try_from(delta - 5)
                    .map_err(Error::other)?
                    .to_le_bytes(),
            );
        }
        Arch::Aarch64 => {
            if delta % 4 != 0 || !(-(1 << 27)..(1 << 27)).contains(&delta) {
                return Err(Error::other("atom entry outside branch range"));
            }
            out[at..at + 4].copy_from_slice(
                &(0x14000000u32 | ((delta / 4) as u32 & 0x03ffffff)).to_le_bytes(),
            );
        }
    }
    out.extend_from_slice(&image.text);
    if data.len() as u64 > capacity || d % image.data_align as usize != 0 {
        return Err(Error::other("atom host data reservation does not fit"));
    }
    out[data_file..data_file + data.len()].copy_from_slice(&data);
    pad(&mut out, page);
    let ro = out.len();
    let rela = relocations::write(&file, &mut out, image, &data, d)?;
    let unwind = frames::write(&file, &mut out, members, &atoms.sections, t)?;
    let meta_end = out.len();
    let table_len = (ph.len() + 2) * size_of::<Program>();
    let mut has_phdr = false;
    let mut has_relro = false;
    for p in &mut ph {
        match p.p_type.get(Le) {
            elf::PT_PHDR => {
                *p = segment(elf::PT_PHDR, elf::PF_R, start, table_len, 8);
                has_phdr = true;
            }
            elf::PT_GNU_RELRO => {
                let size = p.p_memsz.get(Le);
                if p.p_vaddr.get(Le) + size != d as u64 || atoms.protected % page as u64 != 0 {
                    return Err(Error::other("atom reserve does not follow host RELRO"));
                }
                p.p_memsz.set(Le, size + atoms.protected);
                has_relro = true;
            }
            elf::PT_GNU_EH_FRAME => {
                *p = segment(
                    elf::PT_GNU_EH_FRAME,
                    elf::PF_R,
                    unwind.header.start,
                    unwind.header.len(),
                    4,
                );
            }
            _ => {}
        }
    }
    if !(has_phdr && has_relro) {
        return Err(Error::other("atom host lacks PHDR or RELRO"));
    }
    ph.push(segment(
        elf::PT_LOAD,
        elf::PF_R | elf::PF_X,
        start,
        t + image.text.len() - start,
        page,
    ));
    ph.push(segment(elf::PT_LOAD, elf::PF_R, ro, meta_end - ro, page));
    out[start..start + table_len].copy_from_slice(bytes_of_slice(&ph));
    let mut header = *file.elf_header();
    header.e_phnum.set(Le, ph.len() as u16);
    header.e_phoff.set(Le, start as u64);
    sections::finish(
        &file,
        host,
        &mut out,
        &mut header,
        members,
        &atoms.sections,
        t..t + image.text.len(),
        &room,
        rela,
        unwind,
    )?;
    out[..size_of_val(&header)].copy_from_slice(bytes_of(&header));
    Ok(out)
}
