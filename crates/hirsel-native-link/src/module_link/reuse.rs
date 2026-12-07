//! Pass-2 relocation reuse across full links when `Layout::edit` declines
//! (e.g. size-class change, added/removed member, or changed deduplicated constant).
//!
//! Pass 1 still computes the exact canonical [`Placement`] from scratch so output
//! bytes are identical to a cold link by construction. Before Pass 2 runs, this
//! module identifies every kept section whose owning `LinkMember` (`Arc::ptr_eq`),
//! placement, local sibling sections, referenced global symbol resolutions, and
//! pointer slots are unchanged from the prior link, reuses its relocated bytes and
//! fixups directly, and runs Pass 2 only on the remaining dirty sections.

use super::*;
use std::ops::Range;

/// Resolved address of a global definition or pointer target in a completed link.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ResolvedAddr {
    Band(Band, u64),
    Absolute(u64),
}

/// Global definition metadata retained in [`layout::Names`] for both `Layout::edit`
/// and Pass-2 reuse diffing.
#[derive(Clone, Copy)]
pub(super) struct DefinedGlobal {
    pub(super) object: usize,
    pub(super) symbol: usize,
    pub(super) resolved: Option<ResolvedAddr>,
}

/// Compact per-link metadata retained on `layout::Linked` for Pass-2 reuse.
#[derive(Default)]
pub(super) struct ReuseMeta {
    /// Kept section specs `(part, band, buf_start, len)` from the prior link.
    pub(super) kept: Vec<KeptSectionSpec>,
    /// Map from global/undefined symbol `name_hash` to sorted deduped member indices
    /// whose kept sections contain a relocation referencing that symbol.
    pub(super) global_readers: FxHashMap<u64, Vec<u32>>,
    /// Map from non-import pointer target resolved address to its data cell offset.
    pub(super) pointer_slots: FxHashMap<ResolvedAddr, u64>,
    /// Data band offsets (excluding `slots`) of every 8-byte `DataCell::Pointer`.
    pub(super) pointer_ranges: Vec<usize>,
    /// Sorted deduped member indices that have a `!takes_address` non-import
    /// `Use::Pointer` or `Use::PointerLow` relocation.
    pub(super) pointer_members: Vec<u32>,
    /// Ordered runtime rows that had 16-byte indirect-jump stubs in `text`.
    pub(super) row_stubs: Vec<u32>,
    /// Whether any kept section's AArch64 local-text relocation required 4 KiB align.
    pub(super) text_align_4k_parts: FxHashSet<Part>,
}

/// Result of preparing Pass-2 reuse against a prior retained link.
pub(super) struct PreparedReuse {
    pub(super) text: Vec<u8>,
    pub(super) data: Vec<u8>,
    pub(super) text_fixups: Vec<Fixup>,
    pub(super) data_fixups: Vec<Fixup>,
    pub(super) applied: FxHashMap<Part, Applied>,
    pub(super) dirty_sections: Option<Vec<KeptSectionSpec>>,
    pub(super) reused_count: usize,
    pub(super) text_align_4k_parts: FxHashSet<Part>,
    /// When the text and data band lengths are unchanged and `prior.write_id != 0`,
    /// the exact dirty ranges/partitions relative to `prior.write_id` (before
    /// `finish_bindings` and `imports` comparison).
    pub(super) dirty: Option<ReuseDirty>,
}

pub(super) struct ReuseDirty {
    pub(super) base_id: u64,
    pub(super) text: Vec<Range<usize>>,
    pub(super) data: Vec<Range<usize>>,
    pub(super) text_fixups_parts: Vec<usize>,
    pub(super) data_fixups_parts: Vec<usize>,
    pub(super) spans_parts: Vec<usize>,
    pub(super) prior_imports: Vec<u32>,
}

pub(super) fn resolve_global_addr(
    headers: &HeaderStore<'_>,
    at: &Placement,
    object: usize,
    symbol: SymbolIndex,
) -> Option<ResolvedAddr> {
    let file = headers.get(object);
    let sym = file.symbol(symbol).ok()?;
    match sym.home() {
        SymbolSection::Absolute => Some(ResolvedAddr::Absolute(sym.address)),
        SymbolSection::Section(section) => {
            let pos = file.section_pos_opt(section.0)?;
            let band = at.band_of((object, pos))?;
            let start = at.start_of((object, pos))?;
            Some(ResolvedAddr::Band(band, start + sym.address))
        }
        _ => None,
    }
}

pub(super) fn resolve_pointer_slots(at: &Placement) -> FxHashMap<ResolvedAddr, u64> {
    let mut out = FxHashMap::with_capacity_and_hasher(at.pointers.len(), Default::default());
    for (&target, &slot) in &at.pointers {
        let addr = match target {
            Target::Absolute(v) => ResolvedAddr::Absolute(v),
            Target::Place(..) => match at.place(target) {
                Ok((band, off)) => ResolvedAddr::Band(band, off),
                Err(_) => continue,
            },
            Target::Import(_) => continue,
        };
        out.insert(addr, slot);
    }
    out
}

/// Record global/undefined symbol readers and pointer-slot readers for Pass 1 kept
/// sections when `retain_layout` is true.
pub(super) fn build_reuse_meta(
    arch: Arch,
    headers: &HeaderStore<'_>,
    at: &Placement,
    kept: &[KeptSectionSpec],
    pointer_ranges: Vec<usize>,
    row_stubs: Vec<u32>,
    text_align_4k_parts: FxHashSet<Part>,
) -> ReuseMeta {
    let mut global_readers: FxHashMap<u64, Vec<u32>> = FxHashMap::default();
    let mut pointer_members: Vec<u32> = Vec::new();
    let mut seen_member_globals: Vec<u64> = Vec::new();
    let mut current_obj = usize::MAX;
    let mut member_has_ptr = false;

    let flush = |obj: usize,
                 seen: &mut Vec<u64>,
                 has_ptr: &mut bool,
                 readers: &mut FxHashMap<u64, Vec<u32>>,
                 ptr_members: &mut Vec<u32>| {
        if obj == usize::MAX {
            return;
        }
        seen.sort_unstable();
        seen.dedup();
        for hash in seen.drain(..) {
            readers.entry(hash).or_default().push(obj as u32);
        }
        if *has_ptr {
            ptr_members.push(obj as u32);
            *has_ptr = false;
        }
    };

    // Kept sections are emitted per band, so sort references by object to deduplicate
    // per-member global hashes cheaply.
    let mut by_obj: Vec<Part> = kept.iter().map(|spec| spec.part).collect();
    by_obj.sort_unstable();
    for (obj, pos) in by_obj {
        if obj != current_obj {
            flush(
                current_obj,
                &mut seen_member_globals,
                &mut member_has_ptr,
                &mut global_readers,
                &mut pointer_members,
            );
            current_obj = obj;
        }
        let file = headers.get(obj);
        let section = file.section_at(pos);
        for reloc in &*section.relocations {
            if let RelocationTarget::Symbol(sym_idx) = reloc.target()
                && let Ok(sym) = file.symbol(sym_idx)
                && (sym.global() || sym.undefined())
            {
                seen_member_globals.push(sym.name_hash);
            }
            if let Some(sub_idx) = reloc.subtractor()
                && let Ok(sym) = file.symbol(sub_idx)
                && (sym.global() || sym.undefined())
            {
                seen_member_globals.push(sym.name_hash);
            }
            if !member_has_ptr
                && let Ok((use_kind, _)) = reloc.decode(arch, section)
                && matches!(use_kind, Use::Pointer | Use::PointerLow)
                && !match arch {
                    Arch::X86_64 => reloc.rip_load(),
                    Arch::Aarch64 => false,
                }
            {
                member_has_ptr = true;
            }
        }
    }
    flush(
        current_obj,
        &mut seen_member_globals,
        &mut member_has_ptr,
        &mut global_readers,
        &mut pointer_members,
    );

    ReuseMeta {
        kept: kept.to_vec(),
        global_readers,
        pointer_slots: resolve_pointer_slots(at),
        pointer_ranges,
        pointer_members,
        row_stubs,
        text_align_4k_parts,
    }
}

fn push_blocks(out: &mut Vec<usize>, start: usize, end: usize) {
    if start >= end {
        return;
    }
    let first = start / hirsel_mod::BLOCK;
    let last = (end - 1) / hirsel_mod::BLOCK;
    for b in first..=last {
        out.push(b);
    }
}

/// Diff Pass 1's new `kept_sections`, `globals`, and `at` against `prior`, reuse
/// unchanged relocated section bytes and fixups, and return the dirty sections that
/// still need Pass 2 relocation. Returns `None` if `prior` is incompatible.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_reuse(
    arch: Arch,
    header: Header,
    imports: Imports,
    loaded: &[Arc<LinkMember>],
    headers: &HeaderStore<'_>,
    globals: &PrehashedMap<'_, (usize, SymbolIndex, bool)>,
    at: &Placement,
    kept_sections: &[KeptSectionSpec],
    ordered_row_stubs: &[u32],
    new_text_len: usize,
    new_data_len: usize,
    stub_fixups_cap: usize,
    pointer_cells_cap: usize,
    text_fixups_cap: usize,
    data_fixups_cap: usize,
    mut prior: Layout,
) -> Option<PreparedReuse> {
    if imports != Imports::Rows {
        return None;
    }
    let write_id = prior.write_id;
    let prev_edit_dirty = prior.prev_dirty.take();
    let prior_members = std::mem::take(&mut prior.members);
    let linked = prior.linked.take()?;
    if linked.image.header.target != header.target || linked.image.header.density != header.density
    {
        return None;
    }

    // 1. Match new members to prior members by `Arc::as_ptr` identity.
    let mut prior_by_ptr: FxHashMap<usize, usize> =
        FxHashMap::with_capacity_and_hasher(prior_members.len(), Default::default());
    for (old_obj, member) in prior_members.iter().enumerate() {
        prior_by_ptr.insert(Arc::as_ptr(member) as usize, old_obj);
    }
    let mut new_to_old: Vec<Option<usize>> = Vec::with_capacity(loaded.len());
    for member in loaded {
        new_to_old.push(prior_by_ptr.get(&(Arc::as_ptr(member) as usize)).copied());
    }

    // 2. Mark any prior member whose local sections (kept OR deduped) changed band or start.
    let mut old_member_dirty = vec![false; prior_members.len()];
    for (new_obj, old_opt) in new_to_old.iter().enumerate() {
        let Some(old_obj) = *old_opt else {
            continue;
        };
        let sec_count = headers.get(new_obj).sections().len();
        for pos in 0..sec_count {
            let new_part = (new_obj, pos);
            let old_part = (old_obj, pos);
            if at.band_of(new_part) != linked.at.band_of(old_part)
                || at.start_of(new_part) != linked.at.start_of(old_part)
            {
                old_member_dirty[old_obj] = true;
                break;
            }
        }
    }

    // 3. Mark any prior member that reads a global symbol whose resolved address changed,
    //    was added, or was removed.
    let mark_hash_readers = |hash: u64, dirty: &mut [bool]| {
        if let Some(readers) = linked.reuse.global_readers.get(&hash) {
            for &old_obj in readers {
                dirty[old_obj as usize] = true;
            }
        }
    };
    for (name, &(obj, sym, _)) in globals {
        let new_addr = resolve_global_addr(headers, at, obj, sym);
        let unchanged = linked
            .names
            .defined
            .get(name.bytes)
            .is_some_and(|def| def.resolved == new_addr);
        if !unchanged {
            mark_hash_readers(name.hash, &mut old_member_dirty);
        }
    }
    for old_name in linked.names.defined.keys() {
        let key = PrehashedName::from_bytes(old_name);
        if !globals.contains_key(&key) {
            mark_hash_readers(key.hash, &mut old_member_dirty);
        }
    }

    // 4. Mark pointer-slot readers dirty if any non-import pointer slot moved.
    if !linked.reuse.pointer_members.is_empty() {
        let new_ptr_slots = resolve_pointer_slots(at);
        let pointers_moved = linked
            .reuse
            .pointer_slots
            .iter()
            .any(|(addr, &old_slot)| new_ptr_slots.get(addr) != Some(&old_slot));
        if pointers_moved {
            for &old_obj in &linked.reuse.pointer_members {
                old_member_dirty[old_obj as usize] = true;
            }
        }
    }

    // 5. Index prior kept sections so we only reuse sections that were actually
    //    materialized (not deduped aliases) at the exact same `(band, buf_start, len)`.
    let mut prior_kept_map: FxHashMap<Part, (Band, usize, usize)> =
        FxHashMap::with_capacity_and_hasher(linked.reuse.kept.len(), Default::default());
    for spec in &linked.reuse.kept {
        prior_kept_map.insert(spec.part, (spec.band, spec.buf_start, spec.len));
    }

    let mut reused: Vec<(Part, Part, Band, usize, usize)> = Vec::new();
    let mut reused_old_parts: FxHashSet<Part> = FxHashSet::default();
    let mut dirty_sections: Vec<KeptSectionSpec> = Vec::new();
    for spec in kept_sections {
        let Some(old_obj) = new_to_old[spec.part.0] else {
            dirty_sections.push(*spec);
            continue;
        };
        let old_part = (old_obj, spec.part.1);
        if !old_member_dirty[old_obj]
            && prior_kept_map.get(&old_part) == Some(&(spec.band, spec.buf_start, spec.len))
        {
            reused.push((old_part, spec.part, spec.band, spec.buf_start, spec.len));
            reused_old_parts.insert(old_part);
        } else {
            dirty_sections.push(*spec);
        }
    }

    // 6. Reuse or allocate `text` and `data` buffers.
    let prior_text = linked.image.text.into_vec();
    let prior_data = linked.image.data;
    let same_len = prior_text.len() == new_text_len && prior_data.len() == new_data_len;
    let mut dirty = (same_len && write_id != 0).then(|| ReuseDirty {
        base_id: write_id,
        text: Vec::new(),
        data: Vec::new(),
        text_fixups_parts: Vec::new(),
        data_fixups_parts: Vec::new(),
        spans_parts: Vec::new(),
        prior_imports: linked.image.imports,
    });
    if let (Some(d), Some(prev)) = (&mut dirty, prev_edit_dirty) {
        d.text.extend(prev.text);
        d.data.extend(prev.data);
        d.text_fixups_parts.extend(prev.text_fixups_parts);
        d.data_fixups_parts.extend(prev.data_fixups_parts);
    }

    let (text, data) = if same_len {
        let mut text = prior_text;
        let mut data = prior_data;
        // Wipe removed/moved prior stubs in text back to trap bytes.
        for &row in &linked.reuse.row_stubs {
            let start = 16 * row as usize;
            pass2::fill_trap(arch, &mut text[start..start + 16]);
            if let Some(d) = &mut dirty {
                if ordered_row_stubs.binary_search(&row).is_err() {
                    d.text.push(start..start + 16);
                    push_blocks(&mut d.text_fixups_parts, start, start + 16);
                }
            }
        }
        if let Some(d) = &mut dirty {
            for &row in ordered_row_stubs {
                if linked.reuse.row_stubs.binary_search(&row).is_err() {
                    let start = 16 * row as usize;
                    d.text.push(start..start + 16);
                    push_blocks(&mut d.text_fixups_parts, start, start + 16);
                }
            }
        }
        // Wipe prior pointer cells in data back to zero.
        for &ptr_off in &linked.reuse.pointer_ranges {
            data[ptr_off..ptr_off + 8].fill(0);
            if let Some(d) = &mut dirty {
                d.data.push(ptr_off..ptr_off + 8);
                push_blocks(
                    &mut d.data_fixups_parts,
                    ptr_off + hirsel_mod::SLOTS,
                    ptr_off + hirsel_mod::SLOTS + 8,
                );
            }
        }
        // Wipe every non-reused prior kept section so removed or moved slots are clean.
        for old_spec in &linked.reuse.kept {
            if reused_old_parts.contains(&old_spec.part) {
                continue;
            }
            let end = old_spec.buf_start + old_spec.len;
            match old_spec.band {
                Band::Text => {
                    pass2::fill_trap(arch, &mut text[old_spec.buf_start..end]);
                    if let Some(d) = &mut dirty {
                        d.text.push(old_spec.buf_start..end);
                        push_blocks(&mut d.text_fixups_parts, old_spec.buf_start, end);
                        push_blocks(&mut d.spans_parts, old_spec.buf_start, end);
                    }
                }
                Band::Data => {
                    data[old_spec.buf_start..end].fill(0);
                    if let Some(d) = &mut dirty {
                        d.data.push(old_spec.buf_start..end);
                        push_blocks(
                            &mut d.data_fixups_parts,
                            old_spec.buf_start + hirsel_mod::SLOTS,
                            end + hirsel_mod::SLOTS,
                        );
                    }
                }
            }
        }
        if let Some(d) = &mut dirty {
            for spec in &dirty_sections {
                let end = spec.buf_start + spec.len;
                match spec.band {
                    Band::Text => {
                        d.text.push(spec.buf_start..end);
                        push_blocks(&mut d.text_fixups_parts, spec.buf_start, end);
                        push_blocks(&mut d.spans_parts, spec.buf_start, end);
                    }
                    Band::Data => {
                        d.data.push(spec.buf_start..end);
                        push_blocks(
                            &mut d.data_fixups_parts,
                            spec.buf_start + hirsel_mod::SLOTS,
                            end + hirsel_mod::SLOTS,
                        );
                    }
                }
            }
        }
        (text, data)
    } else {
        let mut text = vec![0u8; new_text_len];
        pass2::fill_trap(arch, &mut text);
        let mut data = vec![0u8; new_data_len];
        for &(_, _, band, buf_start, len) in &reused {
            let range = buf_start..buf_start + len;
            match band {
                Band::Text => text[range.clone()].copy_from_slice(&prior_text[range]),
                Band::Data => data[range.clone()].copy_from_slice(&prior_data[range]),
            }
        }
        (text, data)
    };

    // 7. Copy applied fixups for every reused section.
    let mut text_fixups = Vec::with_capacity(stub_fixups_cap + text_fixups_cap);
    let mut data_fixups = Vec::with_capacity(pointer_cells_cap + data_fixups_cap);
    let mut applied = FxHashMap::with_capacity_and_hasher(kept_sections.len(), Default::default());
    let mut text_align_4k_parts = FxHashSet::default();
    for &(old_part, new_part, _, _, _) in &reused {
        if linked.reuse.text_align_4k_parts.contains(&old_part) {
            text_align_4k_parts.insert(new_part);
        }
        if let Some(prior_applied) = linked.applied.get(&old_part) {
            let tf_start = text_fixups.len();
            text_fixups
                .extend_from_slice(&linked.image.text_fixups[prior_applied.text_fixups.clone()]);
            let df_start = data_fixups.len();
            data_fixups
                .extend_from_slice(&linked.image.data_fixups[prior_applied.data_fixups.clone()]);
            applied.insert(
                new_part,
                Applied {
                    text_fixups: tf_start..text_fixups.len(),
                    data_fixups: df_start..data_fixups.len(),
                },
            );
        }
    }

    Some(PreparedReuse {
        text,
        data,
        text_fixups,
        data_fixups,
        applied,
        dirty_sections: Some(dirty_sections),
        reused_count: reused.len(),
        text_align_4k_parts,
        dirty,
    })
}

/// Initialize Pass-2 buffers, reusing unchanged relocated sections from `prior` when
/// available and compatible, or allocating fresh bands otherwise.
#[allow(clippy::too_many_arguments)]
pub(super) fn init_pass2(
    arch: Arch,
    header: Header,
    imports: Imports,
    loaded: Option<&[Arc<LinkMember>]>,
    headers: &HeaderStore<'_>,
    globals: &PrehashedMap<'_, (usize, SymbolIndex, bool)>,
    at: &Placement,
    kept_sections: &[KeptSectionSpec],
    ordered_row_stubs: &[u32],
    new_text_len: usize,
    new_data_len: usize,
    stub_fixups_cap: usize,
    pointer_cells_cap: usize,
    text_fixups_cap: usize,
    data_fixups_cap: usize,
    prior: Option<Layout>,
) -> PreparedReuse {
    if let (Some(prior_layout), Some(objects)) = (prior, loaded)
        && let Some(prep) = prepare_reuse(
            arch,
            header,
            imports,
            objects,
            headers,
            globals,
            at,
            kept_sections,
            ordered_row_stubs,
            new_text_len,
            new_data_len,
            stub_fixups_cap,
            pointer_cells_cap,
            text_fixups_cap,
            data_fixups_cap,
            prior_layout,
        )
    {
        return prep;
    }
    let mut text = vec![0u8; new_text_len];
    pass2::fill_trap(arch, &mut text);
    PreparedReuse {
        text,
        data: vec![0u8; new_data_len],
        text_fixups: Vec::with_capacity(stub_fixups_cap + text_fixups_cap),
        data_fixups: Vec::with_capacity(pointer_cells_cap + data_fixups_cap),
        applied: FxHashMap::default(),
        dirty_sections: None,
        reused_count: 0,
        text_align_4k_parts: FxHashSet::default(),
        dirty: None,
    }
}

/// Build the retained [`layout::Names`] with resolved global addresses for Pass-2 reuse.
pub(super) fn build_names(
    headers: &HeaderStore<'_>,
    at: &Placement,
    globals: &PrehashedMap<'_, (usize, SymbolIndex, bool)>,
    shared: FxHashSet<&[u8]>,
) -> layout::Names {
    layout::Names {
        defined: globals
            .iter()
            .map(|(name, &(object, symbol, _))| {
                (
                    name.bytes.into(),
                    DefinedGlobal {
                        object,
                        symbol: symbol.0,
                        resolved: resolve_global_addr(headers, at, object, symbol),
                    },
                )
            })
            .collect(),
        shared: shared.into_iter().map(Into::into).collect(),
    }
}

/// Complete a [`ReuseDirty`] record after new pointer cells and `finish_bindings`
/// have been appended, producing the [`hirsel_mod::Dirty`] passed to the writer.
pub(super) fn finish_reuse_dirty(
    mut dirty: ReuseDirty,
    new_pointer_ranges: &[usize],
    pre_bind_data: usize,
    pre_bind_df: usize,
    image: &Image<Text>,
) -> hirsel_mod::Dirty {
    for &ptr_off in new_pointer_ranges {
        dirty.data.push(ptr_off..ptr_off + 8);
        push_blocks(
            &mut dirty.data_fixups_parts,
            ptr_off + hirsel_mod::SLOTS,
            ptr_off + hirsel_mod::SLOTS + 8,
        );
    }
    if image.data.len() > pre_bind_data {
        dirty.data.push(pre_bind_data..image.data.len());
    }
    for fixup in &image.data_fixups[pre_bind_df..] {
        dirty
            .data_fixups_parts
            .push(fixup.site as usize / hirsel_mod::BLOCK);
    }
    dirty.text_fixups_parts.sort_unstable();
    dirty.text_fixups_parts.dedup();
    dirty.data_fixups_parts.sort_unstable();
    dirty.data_fixups_parts.dedup();
    dirty.spans_parts.sort_unstable();
    dirty.spans_parts.dedup();
    hirsel_mod::Dirty {
        base_id: dirty.base_id,
        text: dirty.text,
        data: dirty.data,
        text_fixups_parts: dirty.text_fixups_parts,
        data_fixups_parts: dirty.data_fixups_parts,
        spans_parts: dirty.spans_parts,
        imports: dirty.prior_imports != image.imports,
        entries: true,
        cfi: false,
        sites: true,
    }
}
