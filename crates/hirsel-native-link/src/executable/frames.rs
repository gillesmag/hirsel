//! Preserve the host FDEs and bind each live Cranelift FDE to its placed text.
use super::*;
use object::RelocationTarget;
use rustc_hash::FxHashMap;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::ops::Range;

pub(super) struct Frames {
    pub data: Range<usize>,
    pub header: Range<usize>,
}
fn signed(bytes: &[u8]) -> io::Result<i32> {
    Ok(i32::from_le_bytes(
        bytes
            .get(..4)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::other("short frame word"))?,
    ))
}
fn delta(target: usize, base: usize) -> io::Result<[u8; 4]> {
    Ok(i32::try_from(target as i64 - base as i64)
        .map_err(Error::other)?
        .to_le_bytes())
}

pub(super) fn write(
    file: &Elf<'_>,
    out: &mut Vec<u8>,
    members: &[Arc<LinkMember>],
    placed: &[FxHashMap<usize, (bool, u64)>],
    text: usize,
) -> io::Result<Frames> {
    let hdr = file
        .section_by_name(".eh_frame_hdr")
        .ok_or_else(|| Error::other("missing host unwind header"))?;
    let old = hdr.data().map_err(Error::other)?;
    if old.get(..4) != Some(&[1, 0x1b, 3, 0x3b]) || old.len() < 12 {
        return Err(Error::other("unsupported host unwind header"));
    }
    let base = hdr.address() as usize;
    let host_frames = (base + 4)
        .checked_add_signed(signed(&old[4..])? as isize)
        .ok_or_else(|| Error::other("bad frame address"))?;
    let count = u32::from_le_bytes(old[8..12].try_into().unwrap()) as usize;
    if count != (old.len() - 12) / 8 {
        return Err(Error::other("bad host unwind count"));
    }
    let mut entries = BTreeMap::new();
    for row in old[12..].chunks_exact(8) {
        let addr = |b| {
            base.checked_add_signed(signed(b)? as isize)
                .ok_or_else(|| Error::other("invalid unwind index"))
        };
        entries.insert(addr(row)?, addr(&row[4..])?);
    }
    pad(out, 8);
    let begin = out.len();
    for (member, placements) in members.iter().zip(placed) {
        let object = object::File::parse(member.raw()).map_err(Error::other)?;
        let Some(section) = object.section_by_name(".eh_frame") else {
            continue;
        };
        let raw = section.data().map_err(Error::other)?;
        let mut functions = HashMap::new();
        for (off, r) in section.relocations() {
            let RelocationTarget::Symbol(id) = r.target() else {
                return Err(Error::other("unsupported FDE target"));
            };
            if r.size() != 32 || r.kind() != object::RelocationKind::Relative {
                return Err(Error::other("unsupported FDE relocation"));
            }
            let symbol = object.symbol_by_index(id).map_err(Error::other)?;
            let pc = match symbol.section_index().and_then(|id| placements.get(&id.0)) {
                Some((true, offset)) => Some(
                    (text as u64 + offset + symbol.address())
                        .checked_add_signed(r.addend())
                        .ok_or_else(|| Error::other("invalid FDE addend"))?
                        as usize,
                ),
                Some((false, _)) => return Err(Error::other("FDE target is data")),
                None => None,
            };
            functions.insert(off as usize, pc);
        }
        let mut cies = HashMap::new();
        let mut pos = 0;
        while pos < raw.len() {
            let length = signed(&raw[pos..])?;
            if length == 0 {
                break;
            }
            let end = pos
                .checked_add(4 + usize::try_from(length).map_err(Error::other)?)
                .ok_or_else(|| Error::other("invalid frame length"))?;
            let record = raw
                .get(pos..end)
                .ok_or_else(|| Error::other("truncated frame"))?;
            let parent = signed(record.get(4..).ok_or_else(|| Error::other("short frame"))?)?;
            let dest = out.len();
            if parent == 0 {
                cies.insert(pos, dest);
                out.extend_from_slice(record);
            } else if let Some(pc) = functions
                .remove(&(pos + 8))
                .ok_or_else(|| Error::other("FDE lacks a relative code address"))?
            {
                if record.len() < 12 {
                    return Err(Error::other("short FDE"));
                }
                let cie = (pos + 4)
                    .checked_sub(usize::try_from(parent).map_err(Error::other)?)
                    .and_then(|p| cies.get(&p))
                    .ok_or_else(|| Error::other("unknown CIE"))?;
                out.extend_from_slice(record);
                out[dest + 4..dest + 8].copy_from_slice(
                    &u32::try_from(dest + 4 - cie)
                        .map_err(Error::other)?
                        .to_le_bytes(),
                );
                out[dest + 8..dest + 12].copy_from_slice(&delta(pc, dest + 8)?);
                entries.insert(pc, dest);
            }
            pos = end;
        }
        if !functions.is_empty() {
            return Err(Error::other("unhandled CIE or FDE relocation"));
        }
    }
    out.extend_from_slice(&[0; 4]);
    let data = begin..out.len();
    pad(out, 4);
    let start = out.len();
    out.extend_from_slice(&[1, 0x1b, 3, 0x3b]);
    out.extend_from_slice(&delta(host_frames, start + 4)?);
    out.extend_from_slice(
        &u32::try_from(entries.len())
            .map_err(Error::other)?
            .to_le_bytes(),
    );
    for (pc, frame) in entries {
        out.extend_from_slice(&delta(pc, start)?);
        out.extend_from_slice(&delta(frame, start)?);
    }
    Ok(Frames {
        data,
        header: start..out.len(),
    })
}
