//! Extend the host's dynamic relocation table. A host slot is bound by the
//! original link, including the version index of a dynamic or Foreign symbol.
use super::*;
use object::elf::{Dyn64, Rela64};
use std::collections::HashMap;
use std::ops::Range;

pub(super) fn write(
    file: &Elf<'_>,
    out: &mut Vec<u8>,
    image: &hirsel_mod::slab::Image,
    data: &[u8],
    d: usize,
) -> io::Result<Range<usize>> {
    let unsupported = || Error::other("unsupported atom host relocation encoding");
    let table = file.section_by_name(".rela.dyn").ok_or_else(unsupported)?;
    let raw = table.data().map_err(Error::other)?;
    let rows = object::pod::slice_from_bytes::<Rela64<Le>>(raw, raw.len() / 24)
        .map_err(|_| unsupported())?
        .0;
    let (relative, absolute) = match image.target.arch() {
        Arch::X86_64 => (elf::R_X86_64_RELATIVE, elf::R_X86_64_64),
        Arch::Aarch64 => (elf::R_AARCH64_RELATIVE, elf::R_AARCH64_ABS64),
    };
    let names = file.section_by_name(NAMES).ok_or_else(unsupported)?;
    let names = names.data().map_err(Error::other)?;
    let imports: Vec<_> = names.split(|&byte| byte == 0).collect();
    let bindings = file.symbol_by_name(IMPORTS).ok_or_else(unsupported)?;
    let imported: HashMap<_, _> = rows
        .iter()
        .filter_map(|r| {
            let off = r.r_offset.get(Le).checked_sub(bindings.address())?;
            (off < bindings.size() && off % 8 == 0).then_some((off / 8, *r))
        })
        .collect();
    let mut extra = Vec::new();
    let mut pointer = |site: u32, index: u32, addend: i64| -> io::Result<()> {
        let name = &image.imports[index as usize];
        let index = imports
            .binary_search(&name.as_bytes())
            .map_err(|_| Error::other(format!("atom import {name} is absent from host")))?;
        let mut row = *imported.get(&(index as u64)).ok_or_else(unsupported)?;
        let kind = row.r_type(Le, false);
        if kind != relative && kind != absolute {
            return Err(unsupported());
        }
        row.r_offset.set(Le, (d as u64) + u64::from(site));
        row.r_addend.set(
            Le,
            row.r_addend
                .get(Le)
                .checked_add(addend)
                .ok_or_else(unsupported)?,
        );
        extra.push(row);
        Ok(())
    };
    for i in 0..image.imports.len() {
        pointer((8 * i) as u32, i as u32, 0)?;
    }
    for w in &image.words {
        pointer(w.site, w.import, w.addend)?;
    }
    for f in &image.data_fixups {
        if matches!(
            f.kind,
            hirsel_mod::Kind::Abs64Data | hirsel_mod::Kind::Abs64Text
        ) {
            let at = f.site as usize;
            extra.push(Rela64 {
                r_offset: object::U64::new(Le, (d + at) as u64),
                r_info: object::U64::new(Le, u64::from(relative.0)),
                r_addend: object::I64::new(
                    Le,
                    i64::from_le_bytes(data[at..at + 8].try_into().unwrap()),
                ),
            });
        }
    }
    pad(out, 8);
    let start = out.len();
    // The host's RELACOUNT prefix keeps its order. Insert the app's rows
    // before host IFUNC resolvers, which run after ordinary relocations.
    let first = rows
        .iter()
        .position(|r| r.r_type(Le, false) != relative)
        .unwrap_or(rows.len());
    out.extend_from_slice(bytes_of_slice(&rows[..first]));
    out.extend_from_slice(bytes_of_slice(&extra));
    out.extend_from_slice(bytes_of_slice(&rows[first..]));
    let end = out.len();
    let dynamic = file
        .section_by_name(".dynamic")
        .and_then(|s| s.file_range())
        .ok_or_else(unsupported)?;
    let bytes = &mut out[dynamic.0 as usize..(dynamic.0 + dynamic.1) as usize];
    let entries = object::pod::slice_from_bytes_mut::<Dyn64<Le>>(bytes, dynamic.1 as usize / 16)
        .map_err(|_| unsupported())?
        .0;
    let mut updated = (false, false);
    for entry in entries {
        match entry.d_tag.get(Le) {
            elf::DT_RELA if entry.d_val.get(Le) == table.address() => {
                entry.d_val.set(Le, start as u64);
                updated.0 = true;
            }
            elf::DT_RELASZ if entry.d_val.get(Le) == raw.len() as u64 => {
                entry.d_val.set(Le, (end - start) as u64);
                updated.1 = true;
            }
            elf::DT_RELR => return Err(unsupported()),
            _ => {}
        }
    }
    if updated != (true, true) {
        return Err(unsupported());
    }
    Ok(start..end)
}
