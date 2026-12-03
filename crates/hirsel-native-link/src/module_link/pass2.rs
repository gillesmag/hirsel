//! Pass 2 of `module_link`: trap gap fill, import stub emission, disjoint band slice
//! carving, and parallel relocation via `hirsel_guard::in_order`.
use super::*;

pub(super) struct KeptSectionSpec {
    pub(super) part: Part,
    pub(super) band: Band,
    /// Offset inside `text` (for `Band::Text`) or `data` (excluding `slots`, for `Band::Data`).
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
    uses: Vec<Reference>,
    applied: Vec<(Part, Applied)>,
}

pub(super) struct RelocatedPass {
    pub(super) text_align: u64,
    pub(super) uses: Vec<Reference>,
    pub(super) applied: FxHashMap<Part, Applied>,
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

pub(super) fn emit_stubs(
    arch: Arch,
    at: &Placement,
    stub_offsets: &[(u32, usize)],
    stub_size: usize,
    text_sections_end: usize,
    text: &mut [u8],
    text_fixups: &mut Vec<Fixup>,
) -> Result<(), String> {
    let mut stub_cursor = text_sections_end;
    for &(row, start) in stub_offsets {
        fill_trap(arch, &mut text[stub_cursor..start]);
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
        stub_cursor = start + stub_size;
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
    uses: &mut Vec<Reference>,
    mut record_applied: impl FnMut(Part, Applied),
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
        if !retain_layout && !(band == Band::Data && src.is_empty()) {
            sec_buf.copy_from_slice(src);
        }
        if section.relocations.is_empty() {
            continue;
        }
        let first_use = uses.len();
        let fixup_start = (text_fixups.len(), data_fixups.len());
        let mut scratch_rip_fields = None;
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
                    text_align,
                    rip_source,
                },
            )?;
            if retain_layout {
                uses.push(reference);
            }
        }
        if retain_layout {
            record_applied(
                part,
                Applied {
                    references: first_use..uses.len(),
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
    pointer_bytes: usize,
    text_sections_end: usize,
    total_references: usize,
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

    // Carve `text` and `data` into disjoint mutable section slices grouped by member,
    // filling inter-section text trap gaps as we go (zero unsafe).
    let mut member_work: Vec<MemberWork<'_>> = Vec::new();
    {
        let mut text_rem = &mut text[..text_sections_end];
        let mut text_pos = 0usize;
        let mut data_rem = &mut data[pointer_bytes..];
        let mut data_pos = pointer_bytes;

        for spec in kept_sections {
            let slice = match spec.band {
                Band::Text => {
                    let gap = spec.buf_start - text_pos;
                    let (gap_bytes, after_gap) = text_rem.split_at_mut(gap);
                    if !retain_layout {
                        fill_trap(arch, gap_bytes);
                    }
                    let (sec_bytes, rest) = after_gap.split_at_mut(spec.len);
                    text_rem = rest;
                    text_pos = spec.buf_start + spec.len;
                    sec_bytes
                }
                Band::Data => {
                    let gap = spec.buf_start - data_pos;
                    let (_, after_gap) = data_rem.split_at_mut(gap);
                    let (sec_bytes, rest) = after_gap.split_at_mut(spec.len);
                    data_rem = rest;
                    data_pos = spec.buf_start + spec.len;
                    sec_bytes
                }
            };
            if member_work
                .last()
                .is_none_or(|work| work.object != spec.part.0)
            {
                member_work.push(MemberWork {
                    object: spec.part.0,
                    sections: Vec::new(),
                });
            }
            member_work
                .last_mut()
                .unwrap()
                .sections
                .push((spec.part, spec.band, slice));
        }
    }

    let mut text_align = 0u64;
    let mut uses = if retain_layout {
        Vec::with_capacity(total_references)
    } else {
        Vec::new()
    };
    let mut applied = FxHashMap::default();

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
                &mut uses,
                |part, entry| {
                    applied.insert(part, entry);
                },
            )?;
        }
        return Ok(RelocatedPass {
            text_align,
            uses,
            applied,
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
            uses: Vec::new(),
            applied: Vec::new(),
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
                &mut out.uses,
                |part, entry| out.applied.push((part, entry)),
            )?;
        }
        Ok(out)
    })?;

    for chunk in chunk_outputs {
        text_align = text_align.max(chunk.text_align);
        let use_base = uses.len();
        let text_fixup_base = text_fixups.len();
        let data_fixup_base = data_fixups.len();
        text_fixups.extend(chunk.text_fixups);
        data_fixups.extend(chunk.data_fixups);
        words.extend(chunk.words);
        if retain_layout {
            uses.extend(chunk.uses);
            for (part, entry) in chunk.applied {
                applied.insert(
                    part,
                    Applied {
                        references: (use_base + entry.references.start)
                            ..(use_base + entry.references.end),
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
        uses,
        applied,
    })
}
