//! Preserve the native debugger's section names and symbol addresses. The
//! host's sections keep their indices, including all dynamic symbol indices.
use super::*;
use object::elf::FileHeader64;
use object::read::elf::SectionHeader as _;
use rustc_hash::FxHashMap;
use std::ops::Range;

fn name(table: &mut Vec<u8>, name: &[u8]) -> io::Result<u32> {
    let offset = u32::try_from(table.len()).map_err(Error::other)?;
    table.extend_from_slice(name);
    table.push(0);
    Ok(offset)
}
fn locate(section: &mut Section, range: Range<usize>, allocated: bool) {
    section.sh_offset.set(Le, range.start as u64);
    section.sh_size.set(Le, range.len() as u64);
    if allocated {
        section.sh_addr.set(Le, range.start as u64);
    }
}
fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Range<usize> {
    let at = out.len();
    out.extend_from_slice(bytes);
    at..out.len()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish(
    file: &Elf<'_>,
    host: &[u8],
    out: &mut Vec<u8>,
    header: &mut FileHeader64<Le>,
    members: &[Arc<LinkMember>],
    placed: &[FxHashMap<usize, (bool, u64)>],
    text: Range<usize>,
    room: &object::read::elf::ElfSection64<'_, '_, Le>,
    rela: Range<usize>,
    unwind: frames::Frames,
) -> io::Result<()> {
    let mut sections: Vec<_> = file.elf_section_table().iter().copied().collect();
    let names_id = usize::from(
        header
            .e_shstrndx
            .get(Le)
            .index()
            .ok_or_else(|| Error::other("missing section name table"))?,
    );
    let mut names = sections[names_id]
        .data(Le, host)
        .map_err(Error::other)?
        .to_vec();
    let symbol_table = file.elf_symbol_table();
    let sym_id = symbol_table.section().0;
    let str_id = symbol_table.string_section().0;
    let mut names_sym = sections[str_id]
        .data(Le, host)
        .map_err(Error::other)?
        .to_vec();
    let mut symbols = symbol_table.symbols().to_vec();
    for (name, range) in [(".rela.dyn", rela), (".eh_frame_hdr", unwind.header)] {
        let id = file
            .section_by_name(name)
            .ok_or_else(|| Error::other("missing host section"))?
            .index()
            .0;
        locate(&mut sections[id], range, true);
    }
    let mut names_of_data = Vec::new();
    let entry = Elf::parse(members[0].raw()).map_err(Error::other)?;
    for section in entry.sections() {
        let label = section.name().map_err(Error::other)?;
        if named_data(label) {
            let Some(&(false, offset)) = placed[0].get(&section.index().0) else {
                return Err(Error::other(format!("unplaced {label}")));
            };
            names_of_data.push((
                offset as usize,
                section.size() as usize,
                label,
                section.align(),
            ));
        }
    }
    names_of_data.sort_unstable();
    let data = room.address() as usize;
    let (data_file, capacity) = room
        .file_range()
        .ok_or_else(|| Error::other("missing atom host data"))?;
    let data_file = data_file as usize;
    let prefix = names_of_data.first().map_or(capacity as usize, |v| v.0);
    sections[room.index().0].sh_size.set(Le, prefix as u64);
    let mut add = |label: &[u8],
                   kind,
                   flags,
                   range: Range<usize>,
                   alignment,
                   address: Option<u64>|
     -> io::Result<elf::SymbolSection> {
        let id = elf::SymbolSection::new(u32::try_from(sections.len()).map_err(Error::other)?);
        if id == elf::SHN_XINDEX {
            return Err(Error::other("too many host sections"));
        }
        let mut section = sections[0];
        section.sh_name.set(Le, name(&mut names, label)?);
        section.sh_type.set(Le, kind);
        section.sh_flags.set(Le, flags);
        section.sh_addralign.set(Le, alignment);
        locate(&mut section, range, false);
        section.sh_addr.set(Le, address.unwrap_or(0));
        sections.push(section);
        Ok(id)
    };
    add(
        b".eh_frame.hirsel",
        elf::SHT_PROGBITS,
        elf::SHF_ALLOC,
        unwind.data.clone(),
        8,
        Some(unwind.data.start as u64),
    )?;
    let rx = add(
        b".text.hirsel",
        elf::SHT_PROGBITS,
        elf::SHF_ALLOC | elf::SHF_EXECINSTR,
        text.clone(),
        16,
        Some(text.start as u64),
    )?;
    // Split the host reservation into disjoint file sections so offline
    // consumers can address launch policy and source positions by name.
    let mut bands = vec![(0, elf::SymbolSection::new(room.index().0 as u32))];
    for (i, &(start, size, label, align)) in names_of_data.iter().enumerate() {
        let end = start + size;
        let next = names_of_data.get(i + 1).map_or(capacity as usize, |v| v.0);
        if end > next {
            return Err(Error::other("overlapping atom metadata"));
        }
        let id = add(
            label.as_bytes(),
            elf::SHT_PROGBITS,
            elf::SHF_ALLOC,
            data_file + start..data_file + end,
            align,
            Some((data + start) as u64),
        )?;
        bands.push((start, id));
        if next > end {
            let id = add(
                b".data.hirsel",
                elf::SHT_PROGBITS,
                elf::SHF_WRITE | elf::SHF_ALLOC,
                data_file + end..data_file + next,
                1,
                Some((data + end) as u64),
            )?;
            bands.push((end, id));
        }
    }
    for (index, (member, place)) in members.iter().zip(placed).enumerate() {
        let obj = Elf::parse(member.raw()).map_err(Error::other)?;
        if index == 0 {
            for section in obj.sections() {
                let label = section.name().map_err(Error::other)?;
                if label.starts_with(".note.hirsel.") {
                    pad(out, 4);
                    let range = append(out, section.data().map_err(Error::other)?);
                    add(
                        label.as_bytes(),
                        elf::SHT_NOTE,
                        elf::SectionFlags(0),
                        range,
                        4,
                        None,
                    )?;
                }
            }
        }
        for symbol in obj.symbols() {
            let mut s = obj.elf_symbol_table().symbols()[symbol.index().0];
            let label = symbol.name_bytes().map_err(Error::other)?;
            if label.is_empty() || label == b"main" || s.st_type() == elf::STT_SECTION {
                continue;
            }
            if symbol.section() != object::SymbolSection::Absolute {
                let Some(&(code, offset)) = symbol.section_index().and_then(|id| place.get(&id.0))
                else {
                    continue;
                };
                s.st_value.set(
                    Le,
                    (if code { text.start } else { data }) as u64 + offset + symbol.address(),
                );
                let section = if code {
                    rx
                } else {
                    bands[bands.partition_point(|(start, _)| *start <= offset as usize) - 1].1
                };
                s.st_shndx.set(Le, section);
            }
            s.st_name.set(Le, name(&mut names_sym, label)?);
            symbols.push(s);
        }
    }
    // A linked executable's static symbol table has no relocations referring
    // to it. Keep locals first as required by sh_info.
    symbols.sort_by_key(|s| s.st_bind() != elf::STB_LOCAL);
    sections[sym_id].sh_info.set(
        Le,
        symbols.partition_point(|s| s.st_bind() == elf::STB_LOCAL) as u32,
    );
    locate(&mut sections[str_id], append(out, &names_sym), false);
    locate(&mut sections[names_id], append(out, &names), false);
    pad(out, 8);
    locate(
        &mut sections[sym_id],
        append(out, bytes_of_slice(&symbols)),
        false,
    );
    header.e_shnum.set(Le, sections.len() as u16);
    header.e_shoff.set(Le, out.len() as u64);
    out.extend_from_slice(bytes_of_slice(&sections));
    Ok(())
}
