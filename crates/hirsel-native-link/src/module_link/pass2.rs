//! Pass 2 of `module_link`: import stub emission, disjoint band slice carving, and
//! parallel relocation via `hirsel_guard::in_order`.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct KeptSectionSpec {
    pub(super) part: Part,
    pub(super) band: Band,
    /// Offset inside `text` (for `Band::Text`) or `data` (excluding `slots`, for `Band::Data`).
    /// Cells lie in key order, so a member's sections need not be adjacent.
    pub(super) buf_start: usize,
    pub(super) len: usize,
}

struct MemberWork<'a> {
    object: usize,
    sections: Vec<(Part, Band, &'a mut [u8])>,
}

struct ChunkOutput {
    text_fixups: Vec<Fixup>,
    data_fixups: Vec<Fixup>,
    words: Vec<hirsel_mod::slab::Word>,
    text_align: u64,
    applied: Vec<(Part, Applied)>,
    text_align_4k_parts: Vec<Part>,
}

pub(super) struct RelocatedPass {
    pub(super) text_align: u64,
    pub(super) applied: FxHashMap<Part, Applied>,
    pub(super) text_align_4k_parts: FxHashSet<Part>,
}

pub(super) fn fill_trap(arch: Arch, slice: &mut [u8]) {
    match arch {
        Arch::X86_64 => slice.fill(0xcc),
        Arch::Aarch64 => {
            // `brk #0`. Code sections are instruction-aligned, so a gap is whole words.
            let brk = 0xd420_0000u32.to_le_bytes();
            for chunk in slice.chunks_exact_mut(4) {
                chunk.copy_from_slice(&brk);
            }
        }
    }
}

/// Write the stub of each row a direct branch calls at the text offset its slot
/// fixes: `16 * slot`. The text around them already traps.
pub(super) fn emit_stubs(
    arch: Arch,
    at: &Placement,
    rows: &[u32],
    text: &mut [u8],
    text_fixups: &mut Vec<Fixup>,
) -> Result<(), String> {
    for &row in rows {
        let start = at.row_stub(row) as usize;
        let slot_off = 8 * i64::from(at.row_slot(row));
        match arch {
            Arch::X86_64 => {
                // `jmp qword ptr [rip + slot]`
                text[start..start + 6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
                text_fixups.push(Fixup {
                    site: offset32(start as u64 + 2, "text")?,
                    kind: Kind::Rel32Data,
                    bias: 4,
                    addend: slot_off,
                });
            }
            Arch::Aarch64 => {
                // `adrp x16, slot; ldr x16, [x16, lo12(slot)]; br x16`
                let mut at_byte = start;
                for word in [0x9000_0010u32, 0xf940_0210, 0xd61f_0200] {
                    text[at_byte..at_byte + 4].copy_from_slice(&word.to_le_bytes());
                    at_byte += 4;
                }
                text_fixups.push(Fixup {
                    site: offset32(start as u64, "text")?,
                    kind: Kind::PageData,
                    bias: 0,
                    addend: slot_off,
                });
                text_fixups.push(Fixup {
                    site: offset32(start as u64 + 4, "text")?,
                    kind: Kind::Low12LoadData,
                    bias: 0,
                    addend: slot_off,
                });
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn relocate_member<'a, B, F>(
    arch: Arch,
    resolved: &ResolvedLink<'a>,
    loaded: Option<&'a [Arc<LinkMember>]>,
    load_member: Option<&F>,
    retain_layout: bool,
    slots: u64,
    text_len: u64,
    data_len: u64,
    work: MemberWork<'_>,
    text_fixups: &mut Vec<Fixup>,
    data_fixups: &mut Vec<Fixup>,
    words: &mut Vec<hirsel_mod::slab::Word>,
    text_align: &mut u64,
    mut record_applied: impl FnMut(Part, Applied),
    mut record_align_4k: impl FnMut(Part),
) -> Result<(), String>
where
    B: AsRef<[u8]>,
    F: Fn(usize) -> Result<B, String> + Sync,
{
    let file = resolved.headers.get(work.object);
    let loaded_member = loaded.map(|objects| &objects[work.object]);
    let streamed_raw = match (loaded_member, load_member) {
        (Some(_), _) => None,
        (None, Some(loader)) => Some(loader(work.object)?),
        (None, None) => unreachable!("either loaded members or stream loader is provided"),
    };
    let raw_bytes: &[u8] = match (loaded_member, streamed_raw.as_ref()) {
        (Some(member), _) => member.raw(),
        (None, Some(raw)) => raw.as_ref(),
        _ => unreachable!(),
    };
    for (part, band, sec_buf) in work.sections {
        let section = file.section_at(part.1);
        let src = section.bytes_in(raw_bytes)?;
        if !(band == Band::Data && src.is_empty()) {
            sec_buf.copy_from_slice(src);
        }
        if section.relocations.is_empty() {
            continue;
        }
        let fixup_start = (text_fixups.len(), data_fixups.len());
        let mut scratch_rip_fields = None;
        let mut sec_align = 0u64;
        for relocation in &*section.relocations {
            let reference = relocation::resolve_relocation_with(
                resolved.headers,
                |obj, sym, addend| resolved.resolve(obj, sym, addend),
                arch,
                part,
                section,
                relocation,
            )?;
            let rip_source = match (retain_layout, loaded_member) {
                (true, Some(member)) => relocation::RipSource::Retained { member, section },
                _ => relocation::RipSource::Cold {
                    section,
                    raw: src,
                    cache: &mut scratch_rip_fields,
                },
            };
            resolved.at.apply(
                arch,
                slots,
                &reference,
                &mut relocation::SectionOut {
                    bytes: sec_buf,
                    text_len,
                    data_len,
                    text_fixups,
                    data_fixups,
                    words,
                    text_align: &mut sec_align,
                    rip_source,
                },
            )?;
        }
        *text_align = (*text_align).max(sec_align);
        if retain_layout {
            if sec_align >= 4096 {
                record_align_4k(part);
            }
            record_applied(
                part,
                Applied {
                    text_fixups: fixup_start.0..text_fixups.len(),
                    data_fixups: fixup_start.1..data_fixups.len(),
                },
            );
        }
    }
    drop(streamed_raw);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn relocate_pass<'a, B, F>(
    arch: Arch,
    resolved: &ResolvedLink<'a>,
    loaded: Option<&'a [Arc<LinkMember>]>,
    load_member: Option<&F>,
    retain_layout: bool,
    slots: u64,
    kept_sections: &[KeptSectionSpec],
    text: &mut [u8],
    data: &mut [u8],
    text_fixups: &mut Vec<Fixup>,
    data_fixups: &mut Vec<Fixup>,
    words: &mut Vec<hirsel_mod::slab::Word>,
) -> Result<RelocatedPass, String>
where
    B: AsRef<[u8]>,
    F: Fn(usize) -> Result<B, String> + Sync,
{
    let text_len = text.len() as u64;
    let data_len = data.len() as u64;

    // Carve `text` and `data` into disjoint mutable section slices in offset order,
    // then group them by member (zero unsafe).
    let mut order: Vec<&KeptSectionSpec> = kept_sections.iter().collect();
    order.sort_unstable_by_key(|spec| (spec.band, spec.buf_start));
    let mut slices: Vec<(Part, Band, &mut [u8])> = Vec::with_capacity(order.len());
    {
        let (mut text_rem, mut text_pos) = (&mut text[..], 0usize);
        let (mut data_rem, mut data_pos) = (&mut data[..], 0usize);
        for spec in order {
            let (rem, pos) = match spec.band {
                Band::Text => (&mut text_rem, &mut text_pos),
                Band::Data => (&mut data_rem, &mut data_pos),
            };
            let (_, after_gap) = std::mem::take(rem).split_at_mut(spec.buf_start - *pos);
            let (sec_bytes, rest) = after_gap.split_at_mut(spec.len);
            *rem = rest;
            *pos = spec.buf_start + spec.len;
            slices.push((spec.part, spec.band, sec_bytes));
        }
    }
    slices.sort_unstable_by_key(|&(part, _, _)| part);
    let mut member_work: Vec<MemberWork<'_>> = Vec::new();
    for (part, band, slice) in slices {
        if member_work.last().is_none_or(|work| work.object != part.0) {
            member_work.push(MemberWork {
                object: part.0,
                sections: Vec::new(),
            });
        }
        member_work
            .last_mut()
            .unwrap()
            .sections
            .push((part, band, slice));
    }

    let mut text_align = 0u64;
    let mut applied = FxHashMap::default();
    let mut text_align_4k_parts = FxHashSet::default();

    // Single-worker path streams straight into the pre-sized output fixup vectors
    // without allocating duplicate per-chunk fixup buffers.
    if member_work.len() <= 1 || hirsel_guard::jobs() <= 1 {
        for work in member_work {
            relocate_member(
                arch,
                resolved,
                loaded,
                load_member,
                retain_layout,
                slots,
                text_len,
                data_len,
                work,
                text_fixups,
                data_fixups,
                words,
                &mut text_align,
                |part, entry| {
                    applied.insert(part, entry);
                },
                |part| {
                    text_align_4k_parts.insert(part);
                },
            )?;
        }
        return Ok(RelocatedPass {
            text_align,
            applied,
            text_align_4k_parts,
        });
    }

    let chunk_size = chunk_size_for(member_work.len(), 8);
    let mut chunks = Vec::with_capacity(member_work.len().div_ceil(chunk_size));
    let mut iter = member_work.into_iter();
    loop {
        let chunk: Vec<_> = iter.by_ref().take(chunk_size).collect();
        if chunk.is_empty() {
            break;
        }
        chunks.push(chunk);
    }

    let chunk_outputs = parallel_in_order(chunks, |chunk| {
        let mut out = ChunkOutput {
            text_fixups: Vec::new(),
            data_fixups: Vec::new(),
            words: Vec::new(),
            text_align: 0,
            applied: Vec::new(),
            text_align_4k_parts: Vec::new(),
        };
        for work in chunk {
            relocate_member(
                arch,
                resolved,
                loaded,
                load_member,
                retain_layout,
                slots,
                text_len,
                data_len,
                work,
                &mut out.text_fixups,
                &mut out.data_fixups,
                &mut out.words,
                &mut out.text_align,
                |part, entry| out.applied.push((part, entry)),
                |part| out.text_align_4k_parts.push(part),
            )?;
        }
        Ok(out)
    })?;

    for chunk in chunk_outputs {
        text_align = text_align.max(chunk.text_align);
        let text_fixup_base = text_fixups.len();
        let data_fixup_base = data_fixups.len();
        text_fixups.extend(chunk.text_fixups);
        data_fixups.extend(chunk.data_fixups);
        words.extend(chunk.words);
        if retain_layout {
            text_align_4k_parts.extend(chunk.text_align_4k_parts);
            for (part, entry) in chunk.applied {
                applied.insert(
                    part,
                    Applied {
                        text_fixups: (text_fixup_base + entry.text_fixups.start)
                            ..(text_fixup_base + entry.text_fixups.end),
                        data_fixups: (data_fixup_base + entry.data_fixups.start)
                            ..(data_fixup_base + entry.data_fixups.end),
                    },
                );
            }
        }
    }

    Ok(RelocatedPass {
        text_align,
        applied,
        text_align_4k_parts,
    })
}
