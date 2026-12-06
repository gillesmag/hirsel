//! The ELF cut's unwind records. `.eh_frame` is read once per object into
//! each text section's FDEs, with their CIEs and relocation ranges, so a part
//! takes its own records without walking the section or its relocations.
use super::{InputSymbol, OutSection, Part, Section};
use std::collections::HashMap;
use std::ops::Range;

/// One FDE of `.eh_frame`: its bytes, its CIE's and the positions of its
/// relocations in the section's.
pub(super) struct Fde {
    record: Range<usize>,
    cie: Range<usize>,
    /// The end of the CIE's fixed fields (`cie_header`).
    cie_floor: usize,
    relocations: Range<usize>,
}

fn word(data: &[u8], offset: usize) -> Result<u32, String> {
    offset
        .checked_add(4)
        .and_then(|end| data.get(offset..end))
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "truncated unwind record".into())
}

/// The FDEs of `.eh_frame` (`s`) by the text section each covers, in section
/// order.
pub(super) fn fdes(
    s: &Section<'_>,
    symbols: &[InputSymbol<'_>],
) -> Result<HashMap<usize, Vec<Fde>>, String> {
    let mut fdes: HashMap<usize, Vec<Fde>> = HashMap::new();
    let mut cies: HashMap<usize, (Range<usize>, usize)> = HashMap::new();
    let mut offset = 0;
    while offset < s.data.len() {
        let length = word(s.data, offset)? as usize;
        if length == 0 {
            break;
        }
        if length == 0xffff_ffff {
            return Err("64-bit unwind records are not cut".into());
        }
        let record = offset..offset + 4 + length;
        let id = word(s.data, offset + 4)?;
        offset = record.end;
        if s.data.get(record.clone()).is_none() {
            return Err("truncated unwind record".into());
        }
        if id == 0 {
            continue;
        }
        let relocations = s.relocations_in(record.start as u64, record.end as u64);
        let code = (record.start + 8) as u64;
        let Some(&(_, symbol, _, _)) = s.relocations[relocations.clone()]
            .iter()
            .find(|r| r.0 == code)
        else {
            return Err("unwind record without a code address".into());
        };
        let text = symbols
            .get(symbol)
            .ok_or("unwind record names no symbol")?
            .section;
        let cie = (record.start + 4)
            .checked_sub(id as usize)
            .ok_or("unwind record with a bad CIE pointer")?;
        let (cie, cie_floor) = match cies.get(&cie) {
            Some(known) => known.clone(),
            None => {
                let end = cie + word(s.data, cie)? as usize + 4;
                if !s.relocations_in(cie as u64, end as u64).is_empty() {
                    return Err("unwind CIE with relocations is not cut".into());
                }
                let bytes = s.data.get(cie..end).ok_or("truncated unwind CIE")?;
                let known = (cie..end, cie_header(bytes)?);
                cies.insert(cie, known.clone());
                known
            }
        };
        if let Some(text) = text {
            fdes.entry(text).or_default().push(Fde {
                record,
                cie,
                cie_floor,
                relocations,
            });
        }
    }
    Ok(fdes)
}

impl Part<'_, '_> {
    /// The part's unwind records: each FDE of its text with its CIE.
    pub(super) fn unwind(&mut self) -> Result<(), String> {
        let Some(source) = self.input.unwind else {
            return Ok(());
        };
        let Some(fdes) = self.input.fdes.get(&self.text) else {
            return Ok(());
        };
        let s = &self.input.sections[source];
        let mut data = Vec::new();
        let mut relocations = Vec::new();
        let mut cies: HashMap<usize, usize> = HashMap::new();
        for f in fdes {
            let cie_out = *cies
                .entry(f.cie.start)
                .or_insert_with(|| repad(&mut data, &s.data[f.cie.clone()], f.cie_floor));
            let bytes = &s.data[f.record.clone()];
            // Header, address and range (pcrel sdata4, as `cie_header`
            // requires), then the augmentation data its length counts.
            let (augmentation, n) = uleb(bytes, 16)?;
            let fde = repad(&mut data, bytes, 16 + n + augmentation as usize);
            let pointer = (fde + 4 - cie_out) as u32;
            data[fde + 4..fde + 8].copy_from_slice(&pointer.to_le_bytes());
            let record = f.record.start as u64;
            for &(at, symbol, kind, addend) in &s.relocations[f.relocations.clone()] {
                let target = self.target(symbol)?;
                relocations.push((at - record + fde as u64, target, kind, addend));
            }
        }
        if !data.is_empty() {
            self.sections.push(OutSection {
                name: s.name.to_vec(),
                sh_type: s.sh_type,
                flags: s.flags,
                align: s.align,
                entsize: s.entsize,
                size: data.len() as u64,
                data,
                relocations,
                symbol: None,
            });
        }
        Ok(())
    }
}

/// Append an unwind record without the padding its place in the program's
/// section gave it, padded again to 8 bytes in the part's own: trailing
/// zero bytes past `floor` (the end of the record's fixed fields) are
/// `DW_CFA_nop`, which is also what padding is, so dropping and re-adding
/// them keeps the record's meaning and makes its bytes its own. Returns
/// where the record starts.
pub(super) fn repad(data: &mut Vec<u8>, record: &[u8], floor: usize) -> usize {
    let mut end = record.len();
    while end > floor && record[end - 1] == 0 {
        end -= 1;
    }
    let start = data.len();
    data.extend_from_slice(&record[..end]);
    data.resize(data.len().next_multiple_of(8), 0);
    let length = (data.len() - start - 4) as u32;
    data[start..start + 4].copy_from_slice(&length.to_le_bytes());
    start
}
/// The end of a CIE's fixed fields: version, augmentation "zR" (the only
/// form a cut part's functions have: no personality, no LSDA), code and data
/// alignment, return register, augmentation length and the FDE address
/// encoding, which must be pcrel sdata4.
fn cie_header(cie: &[u8]) -> Result<usize, String> {
    if cie.get(8) != Some(&1) || cie.get(9..12) != Some(&b"zR\0"[..]) {
        return Err("unwind CIE is not version 1 with augmentation zR".into());
    }
    let (_, n) = uleb(cie, 12)?;
    let mut at = 12 + n;
    let (_, n) = uleb(cie, at)?; // data alignment (sleb; same length)
    at += n + 1; // return address register
    let (length, n) = uleb(cie, at)?;
    at += n;
    if length != 1 || cie.get(at) != Some(&0x1b) {
        return Err("unwind CIE address encoding is not pcrel sdata4".into());
    }
    Ok(at + 1)
}
pub(super) fn uleb(bytes: &[u8], at: usize) -> Result<(u64, usize), String> {
    let mut value = 0u64;
    for (i, &b) in bytes.get(at..).unwrap_or(&[]).iter().enumerate().take(10) {
        value |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            return Ok((value, i + 1));
        }
    }
    Err("truncated unwind LEB128".into())
}
