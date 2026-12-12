use super::*;
use std::io::{self, Write};
use std::ops::Range;

/// The relocated text owned by a full link. An edit shares that text and
/// supplies the changed sections to the canonical writer in offset order.
#[derive(Clone, Debug)]
pub struct Text(TextStorage);

#[derive(Clone, Debug)]
enum TextStorage {
    Owned(Vec<u8>),
    Shared {
        base: Arc<text::TextBuffer>,
        patches: Vec<(usize, Vec<u8>)>,
    },
}

impl Text {
    pub(super) fn owned(bytes: Vec<u8>) -> Self {
        Self(TextStorage::Owned(bytes))
    }

    pub(super) fn shared(bytes: text::TextBuffer) -> Self {
        Self(TextStorage::Shared {
            base: Arc::new(bytes),
            patches: Vec::new(),
        })
    }

    pub(super) fn into_owned(self) -> Vec<u8> {
        let TextStorage::Owned(bytes) = self.0 else {
            unreachable!("an unretained link owns its text")
        };
        bytes
    }
}

impl hirsel_mod::TextBand for Text {
    fn byte_len(&self) -> usize {
        match &self.0 {
            TextStorage::Owned(bytes) => bytes.len(),
            TextStorage::Shared { base, .. } => base.len,
        }
    }

    fn write_to(&self, out: &mut impl Write) -> io::Result<()> {
        match &self.0 {
            TextStorage::Owned(bytes) => out.write_all(bytes),
            TextStorage::Shared { base, patches } => {
                let mut scratch = vec![0; base.len.min(hirsel_mod::BLOCK)];
                for start in (0..base.len).step_by(hirsel_mod::BLOCK) {
                    let len = scratch.len().min(base.len - start);
                    let block = &mut scratch[..len];
                    base.copy_range(start, block);
                    patch_range(patches, start, block);
                    out.write_all(block)?;
                }
                Ok(())
            }
        }
    }

    fn copy_range(&self, start: usize, dst: &mut [u8]) {
        match &self.0 {
            TextStorage::Owned(bytes) => dst.copy_from_slice(&bytes[start..start + dst.len()]),
            TextStorage::Shared { base, patches } => {
                base.copy_range(start, dst);
                patch_range(patches, start, dst);
            }
        }
    }
}

fn patch_range(patches: &[(usize, Vec<u8>)], start: usize, dst: &mut [u8]) {
    let end = start + dst.len();
    let first = patches.partition_point(|(offset, bytes)| offset + bytes.len() <= start);
    for (offset, bytes) in &patches[first..] {
        if *offset >= end {
            break;
        }
        let lo = (*offset).max(start);
        let hi = (offset + bytes.len()).min(end);
        dst[lo - start..hi - start].copy_from_slice(&bytes[lo - offset..hi - offset]);
    }
}

/// Dirty ranges recorded by the last [`Layout::edit`] relative to the retained base
/// full link.
#[derive(Clone, Default)]
pub(super) struct EditDirty {
    pub(super) text: Vec<Range<usize>>,
    pub(super) data: Vec<Range<usize>>,
    pub(super) text_fixups_parts: Vec<usize>,
    pub(super) data_fixups_parts: Vec<usize>,
}

/// The last full link. Member order indexes the retained placement, including
/// the shared addresses of deduplicated constants.
#[derive(Default)]
pub struct Layout {
    pub(super) members: Vec<Arc<LinkMember>>,
    pub(super) linked: Option<Linked>,
    /// Why the link that made this layout could not edit the one before it.
    pub(super) refused: Option<&'static str>,
    /// The [`hirsel_mod::WriteState::id`] of the last written module matching this layout.
    pub(super) write_id: u64,
    /// Dirty bands of the last [`Layout::edit`] relative to `self.linked`.
    pub(super) prev_dirty: Option<EditDirty>,
    /// Dirty description for the most recent link, consumed by the incremental writer.
    pub(super) last_dirty: Option<hirsel_mod::Dirty>,
    /// Kept sections whose Pass-2 bytes and fixups were reused from the prior link.
    pub(super) reused_sections: usize,
    /// Kept sections relocated by Pass 2 in the last full link.
    pub(super) relocated_sections: usize,
}

impl Layout {
    pub(super) fn from_members(members: &[Arc<LinkMember>]) -> Self {
        Self {
            members: members.to_vec(),
            ..Self::default()
        }
    }

    /// Why the last link through this layout was a full link. `None` after
    /// an edit of the retained image.
    pub fn refusal(&self) -> Option<&'static str> {
        self.refused
    }

    /// Number of kept sections reused from the prior link during the last full link.
    pub fn reused_sections(&self) -> usize {
        self.reused_sections
    }

    /// Number of kept sections relocated by Pass 2 during the last full link.
    pub fn relocated_sections(&self) -> usize {
        self.relocated_sections
    }

    /// The sections and ranges that may differ from the last written module, when
    /// the last link reused the retained image.
    pub fn dirty(&self) -> Option<&hirsel_mod::Dirty> {
        self.last_dirty.as_ref()
    }

    /// Borrow the linked image held by this layout after [`super::link_members_in_place`].
    pub fn image(&self) -> Option<&Image<Text>> {
        self.linked.as_ref().map(|linked| &linked.image)
    }

    pub(super) fn finish_edit(
        &mut self,
        edit_dirty: EditDirty,
        sites: Vec<u8>,
        binding: Option<Binding>,
        activation_root: bool,
    ) -> Result<(), String> {
        let linked = self.linked.as_mut().expect("edited retained link");
        let (pre_bind_data, pre_bind_df) =
            (linked.image.data.len(), linked.image.data_fixups.len());
        linked.snapshot_for_bindings();
        linked.image.sites = sites;
        finish_bindings(&mut linked.image, activation_root, binding)?;
        let image_ptr: *const Image<Text> = &linked.image;
        // SAFETY: `record_edit_dirty` only reads `image` and mutates disjoint fields of `self`.
        self.record_edit_dirty(
            edit_dirty,
            pre_bind_data,
            pre_bind_df,
            unsafe { &*image_ptr },
            activation_root,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finalize_full_link(
        mut self,
        roots: &[Root<'_>],
        image: Image<Text>,
        at: Placement,
        applied: FxHashMap<Part, Applied>,
        names: Names,
        reuse_meta: reuse::ReuseMeta,
        refused: Option<&'static str>,
        reused_count: usize,
        relocated_count: usize,
        sites: Vec<u8>,
        activation: bool,
        binding: Option<Binding>,
        reuse_dirty: Option<reuse::ReuseDirty>,
    ) -> Result<Self, String> {
        self.refused = refused;
        self.reused_sections = reused_count;
        self.relocated_sections = relocated_count;
        self.remember_owned(roots, image, at, applied, names, reuse_meta);
        let linked = self.linked.as_mut().expect("retained link");
        let (pre_bind_data, pre_bind_df) =
            (linked.image.data.len(), linked.image.data_fixups.len());
        linked.snapshot_for_bindings();
        linked.image.sites = sites;
        finish_bindings(&mut linked.image, activation, binding)?;
        if let Some(dirty) = reuse_dirty {
            let ptr_ranges = &linked.reuse.pointer_ranges;
            self.last_dirty = Some(reuse::finish_reuse_dirty(
                dirty,
                ptr_ranges,
                pre_bind_data,
                pre_bind_df,
                &linked.image,
            ));
        }
        Ok(self)
    }

    pub(super) fn empty_image(header: Header) -> Image<Text> {
        Image {
            header,
            text: Text::owned(Vec::new()),
            data: Vec::new(),
            imports: Vec::new(),
            text_fixups: Vec::new(),
            data_fixups: Vec::new(),
            entries: Vec::new(),
            spans: Vec::new(),
            cfi: Vec::new(),
            sites: Vec::new(),
            names: Vec::new(),
        }
    }

    /// Record the [`hirsel_mod::WriteState::id`] produced by writing the last linked
    /// image so the next edit can hash only its changed blocks.
    pub fn record_written(&mut self, write_id: u64) {
        self.write_id = write_id;
    }

    pub(super) fn record_edit_dirty(
        &mut self,
        mut edit_dirty: EditDirty,
        pre_bind_data: usize,
        pre_bind_df: usize,
        image: &Image<Text>,
        activation_root: bool,
    ) {
        if image.data.len() > pre_bind_data {
            edit_dirty.data.push(pre_bind_data..image.data.len());
        }
        for fixup in &image.data_fixups[pre_bind_df..] {
            edit_dirty
                .data_fixups_parts
                .push(fixup.site as usize / hirsel_mod::BLOCK);
        }
        self.refused = None;
        self.reused_sections = 0;
        self.relocated_sections = 0;
        let mut text = edit_dirty.text.clone();
        let mut data = edit_dirty.data.clone();
        let mut tf_parts = edit_dirty.text_fixups_parts.clone();
        let mut df_parts = edit_dirty.data_fixups_parts.clone();
        if let Some(prev) = &self.prev_dirty {
            text.extend(prev.text.iter().cloned());
            data.extend(prev.data.iter().cloned());
            tf_parts.extend_from_slice(&prev.text_fixups_parts);
            df_parts.extend_from_slice(&prev.data_fixups_parts);
        }
        tf_parts.sort_unstable();
        tf_parts.dedup();
        df_parts.sort_unstable();
        df_parts.dedup();
        self.last_dirty = (self.write_id != 0).then_some(hirsel_mod::Dirty {
            base_id: self.write_id,
            text,
            data,
            text_fixups_parts: tf_parts,
            data_fixups_parts: df_parts,
            spans_parts: Vec::new(),
            imports: false,
            entries: activation_root,
            cfi: false,
            sites: true,
        });
        self.prev_dirty = Some(edit_dirty);
    }
}

/// The global names of a link. A member may rename a symbol only when no
/// other member's resolution can read the old or the new name.
#[derive(Default)]
pub(super) struct Names {
    /// Global definitions in name-hash order; their bytes live in the members.
    pub(super) defined: Vec<reuse::DefinedGlobal>,
    /// Debug aliases a member leaves undefined or more than one member defines.
    pub(super) shared_aliases: FxHashSet<Box<[u8]>>,
}

/// Reversible delta applied on top of `Linked::image` during an in-place edit or
/// binding suffix so `Linked::image` never needs to be cloned across warm edits.
#[derive(Default)]
pub(super) struct EditUndo {
    header: Option<Header>,
    base_data_len: Option<usize>,
    base_df_len: Option<usize>,
    base_entries: Option<Vec<Entry>>,
    saved_data: Vec<(Range<usize>, Vec<u8>)>,
    saved_tf: Vec<(Range<usize>, Vec<Fixup>)>,
    saved_df: Vec<(Range<usize>, Vec<Fixup>)>,
}

pub(super) struct Linked {
    roots: Vec<RootSpec>,
    pub(super) image: Image<Text>,
    pub(super) at: Placement,
    pub(super) applied: FxHashMap<Part, Applied>,
    pub(super) names: Names,
    pub(super) reuse: reuse::ReuseMeta,
    pub(super) undo: EditUndo,
}

impl Linked {
    /// Restore `self.image` to its exact pre-edit, pre-`finish_bindings` base state.
    pub(super) fn restore_base(&mut self) {
        if let Some(header) = self.undo.header.take() {
            self.image.header = header;
        }
        if let TextStorage::Shared { patches, .. } = &mut self.image.text.0 {
            patches.clear();
        }
        self.image.sites.clear();
        if let Some(len) = self.undo.base_data_len.take() {
            self.image.data.truncate(len);
        }
        if let Some(len) = self.undo.base_df_len.take() {
            self.image.data_fixups.truncate(len);
        }
        if let Some(entries) = self.undo.base_entries.take() {
            self.image.entries = entries;
        }
        for (range, old) in self.undo.saved_data.drain(..).rev() {
            self.image.data[range].copy_from_slice(&old);
        }
        for (range, old) in self.undo.saved_tf.drain(..).rev() {
            self.image.text_fixups[range].copy_from_slice(&old);
        }
        for (range, old) in self.undo.saved_df.drain(..).rev() {
            self.image.data_fixups[range].copy_from_slice(&old);
        }
    }

    /// Snapshot the pre-`finish_bindings` lengths and entries before mutating
    /// `self.image` with `sites` and `finish_bindings`.
    pub(super) fn snapshot_for_bindings(&mut self) {
        if self.undo.base_data_len.is_none() {
            self.undo.base_data_len = Some(self.image.data.len());
        }
        if self.undo.base_df_len.is_none() {
            self.undo.base_df_len = Some(self.image.data_fixups.len());
        }
        if self.undo.base_entries.is_none() {
            self.undo.base_entries = Some(self.image.entries.clone());
        }
    }
}

#[derive(PartialEq)]
struct RootSpec {
    role: hirsel_mod::EntryRole,
    identity: Option<ContentHash>,
    symbol: String,
    descriptor: Option<String>,
    signature: ContentHash,
    waits: bool,
}

impl From<&Root<'_>> for RootSpec {
    fn from(root: &Root<'_>) -> Self {
        Self {
            role: root.role,
            identity: root.identity,
            symbol: root.symbol.to_owned(),
            descriptor: root.descriptor.map(str::to_owned),
            signature: root.signature,
            waits: root.waits,
        }
    }
}

impl Layout {
    pub(super) fn remember_owned(
        &mut self,
        roots: &[Root<'_>],
        image: Image<Text>,
        at: Placement,
        applied: FxHashMap<Part, Applied>,
        names: Names,
        reuse: reuse::ReuseMeta,
    ) {
        self.linked = Some(Linked {
            roots: roots.iter().map(RootSpec::from).collect(),
            image,
            at,
            applied,
            names,
            reuse,
            undo: EditUndo::default(),
        });
    }

    #[cfg(test)]
    pub(super) fn edit(
        &mut self,
        header: Header,
        members: &[Arc<LinkMember>],
        roots: &[Root<'_>],
    ) -> Result<EditDirty, &'static str> {
        self.edit_in_place(header, members, roots)
    }

    /// An equal-sized edit with the same symbols and relocations leaves every
    /// address, displacement and descriptor in place. Compare the complete
    /// symbol and relocation inputs of each replacement before copying its
    /// bytes. The writer streams changed text sections over the retained text.
    /// A replacement takes its relocations again at the retained placement,
    /// and its fixups replace the ones it had. Roots and binding tables come
    /// from the new verified publication.
    ///
    /// Mutates `self.linked.image` in place (recording a tiny undo delta) to avoid
    /// cloning all spans, names, fixups and data on every warm edit.
    pub(super) fn edit_in_place(
        &mut self,
        header: Header,
        members: &[Arc<LinkMember>],
        roots: &[Root<'_>],
    ) -> Result<EditDirty, &'static str> {
        let linked = self.linked.as_mut().ok_or("no retained link")?;
        linked.restore_base();
        if linked.image.header.target != header.target
            || roots.len() != linked.roots.len()
            || roots
                .iter()
                .zip(&linked.roots)
                .any(|(root, prior)| RootSpec::from(root) != *prior)
        {
            return Err("the target or the roots changed");
        }
        if members.len() != self.members.len() {
            return Err("the member count changed");
        }
        let suffix = hirsel_core_ir::PACK_CALLABLE_SUFFIX.as_bytes();
        let rooted = |name: &[u8]| {
            roots.iter().any(|root| {
                root.symbol.as_bytes() == name
                    || match root.descriptor {
                        Some(descriptor) => descriptor.as_bytes() == name,
                        None => name
                            .strip_suffix(b"$static")
                            .is_some_and(|symbol| symbol == root.symbol.as_bytes()),
                    }
            })
        };
        let headers = HeaderStore::Loaded(&self.members);
        let read = |name: &[u8]| {
            linked.names.shared_aliases.contains(name) || name.ends_with(suffix) || rooted(name)
        };
        let mut renamed = FxHashSet::default();
        let mut patches = Vec::new();
        let slots = 8 * u64::from(linked.at.row_count);
        for (object, (prior, next)) in self.members.iter().zip(members).enumerate() {
            if Arc::ptr_eq(prior, next) {
                continue;
            }
            if prior.format() != next.format()
                || prior.arch() != next.arch()
                || prior.symbols().len() != next.symbols().len()
                || prior.sections().len() != next.sections().len()
            {
                return Err("a member's format, symbol count or section count changed");
            }
            for (old, new) in prior.symbols().iter().zip(next.symbols()) {
                let index = old.index as usize;
                let at = new.index as usize;
                if index != at
                    || old.global() != new.global()
                    || old.weak() != new.weak()
                    || old.undefined() != new.undefined()
                    || old.home() != new.home()
                    || old.address != new.address
                {
                    return Err("a member's symbol changed");
                }
                let old_name = prior.symbol_name(old);
                let new_name = next.symbol_name(new);
                if old_name == new_name {
                    continue;
                }
                // A sized function's name is its span's name in the image.
                if old.undefined()
                    || prior.sections().iter().any(|section| {
                        section
                            .functions
                            .iter()
                            .any(|f| f.size != 0 && f.name.0 == index)
                    })
                {
                    return Err("a member renamed a reference or a function");
                }
                let alias = |name: &[u8]| name.starts_with(member::DEBUG_ALIAS);
                if old.global() && !(alias(old_name) && alias(new_name)) {
                    return Err("a member renamed a global name that keys its cells");
                }
                if old.global()
                    && (linked
                        .names
                        .get(&headers, prior.header.symbol_hashed_name(old))
                        .is_none_or(|def| def.location() != (object, SymbolIndex(index)))
                        || linked
                            .names
                            .get(&headers, next.header.symbol_hashed_name(new))
                            .is_some()
                        || read(old_name)
                        || read(new_name)
                        || !renamed.insert(new_name))
                {
                    return Err("a member renamed a global another resolution reads");
                }
            }
            for (pos, old) in prior.sections().iter().enumerate() {
                let index = old.index as usize;
                let section = next
                    .section(index)
                    .map_err(|_| "a member's section moved")?;
                if section.name != old.name
                    || section.kind != old.kind
                    || section.address != old.address
                    || section.size != old.size
                    || section.align != old.align
                    || section.functions != old.functions
                    || section.relocations != old.relocations
                {
                    return Err("a member's section shape or relocations changed");
                }
                let part = (object, pos);
                let Some(band) = linked.at.band_of(part) else {
                    continue;
                };
                // Placement includes the import slots. The data buffer starts after them.
                let address = linked.at.start_of(part).expect("placed section");
                let start = match band {
                    Band::Text => address,
                    Band::Data => address - slots,
                } as usize;
                let range = start..start + old.band_len(band) as usize;
                let raw = next
                    .section_bytes(section)
                    .map_err(|_| "a member's section has no bytes")?;
                let original = prior
                    .section_bytes(old)
                    .map_err(|_| "a retained section has no bytes")?;
                if raw.len() == range.len() && raw == original {
                    continue;
                }
                if section.dedup_digest.is_some() {
                    return Err("a constant changed, and its bytes key its cell");
                }
                // A changed zero-filled section takes the full linker.
                if raw.len() != range.len() {
                    return Err("a zero-filled section changed");
                }
                let relocated = if section.relocations.is_empty() {
                    None
                } else {
                    match next.format() {
                        ObjectFormat::Elf => {
                            let applied = linked
                                .applied
                                .get(&(object, pos))
                                .ok_or("a changed section has no retained fixups")?;
                            Some((
                                object,
                                pos,
                                section,
                                applied.text_fixups.clone(),
                                applied.data_fixups.clone(),
                            ))
                        }
                        // A Mach-O relocation reads its addend from the bytes it
                        // relocates, so the retained references name the old ones.
                        ObjectFormat::MachO => {
                            return Err("a Mach-O relocated section changed");
                        }
                    }
                };
                patches.push((band, range, raw, relocated));
            }
        }
        let text_len = hirsel_mod::TextBand::byte_len(&linked.image.text) as u64;
        let data_len = linked.image.data.len() as u64;
        let mut text_align = u64::from(linked.image.header.text_align);
        let global = |name: PrehashedName<'_>| {
            linked
                .names
                .get(&headers, name)
                .map(reuse::DefinedGlobal::location)
        };
        let mut staged_text: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut staged_data: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
        let mut staged_tf: Vec<(Range<usize>, Vec<Fixup>)> = Vec::new();
        let mut staged_df: Vec<(Range<usize>, Vec<Fixup>)> = Vec::new();
        let mut edit_dirty = EditDirty::default();
        for (band, range, raw, relocated) in patches {
            let mut buf = raw.to_vec();
            if let Some((object, pos, section, applied_tf, applied_df)) = relocated {
                let (mut text_fixups, mut data_fixups, mut words) =
                    (Vec::new(), Vec::new(), Vec::new());
                let prior = headers.get(object).section_at(pos);
                for relocation in &*prior.relocations {
                    let reference = relocation::resolve_relocation_with(
                        &headers,
                        |obj, sym, addend| {
                            resolve_symbol(
                                &headers,
                                global,
                                Imports::Rows,
                                |_| unreachable!("a pack link has no host imports"),
                                obj,
                                sym,
                                addend,
                            )
                        },
                        header.target.arch(),
                        (object, pos),
                        prior,
                        relocation,
                    )
                    .map_err(|_| "a retained relocation no longer resolves")?;
                    let mut out = relocation::SectionOut {
                        bytes: &mut buf,
                        text_len,
                        data_len,
                        text_fixups: &mut text_fixups,
                        data_fixups: &mut data_fixups,
                        words: &mut words,
                        text_align: &mut text_align,
                        rip_source: relocation::RipSource::Retained {
                            member: &members[object],
                            section,
                        },
                    };
                    linked
                        .at
                        .apply(header.target.arch(), slots, &reference, &mut out)
                        .map_err(|_| "a retained reference no longer applies")?;
                }
                if text_fixups.len() != applied_tf.len() || data_fixups.len() != applied_df.len() {
                    return Err("a changed section's fixup count changed");
                }
                for fixup in &text_fixups {
                    edit_dirty
                        .text_fixups_parts
                        .push(fixup.site as usize / hirsel_mod::BLOCK);
                }
                for fixup in &data_fixups {
                    edit_dirty
                        .data_fixups_parts
                        .push(fixup.site as usize / hirsel_mod::BLOCK);
                }
                if !applied_tf.is_empty() {
                    staged_tf.push((applied_tf, text_fixups));
                }
                if !applied_df.is_empty() {
                    staged_df.push((applied_df, data_fixups));
                }
            }
            match band {
                Band::Text => {
                    edit_dirty.text.push(range.clone());
                    staged_text.push((range.start, buf));
                }
                Band::Data => {
                    edit_dirty.data.push(range.clone());
                    staged_data.push((range, buf));
                }
            }
        }
        if text_align != u64::from(linked.image.header.text_align) {
            return Err("the text alignment changed");
        }
        // All fallible checks passed — commit the staged patches onto `linked.image`
        // and record their exact undo slices.
        linked.undo.header = Some(linked.image.header);
        linked.image.header = Header {
            text_align: linked.image.header.text_align,
            data_align: linked.image.header.data_align,
            ..header
        };
        let TextStorage::Shared {
            patches: text_patches,
            ..
        } = &mut linked.image.text.0
        else {
            unreachable!("the retained image shares its text")
        };
        staged_text.sort_unstable_by_key(|(start, _)| *start);
        *text_patches = staged_text;
        for (range, new_bytes) in staged_data {
            let old = linked.image.data[range.clone()].to_vec();
            linked.undo.saved_data.push((range.clone(), old));
            linked.image.data[range].copy_from_slice(&new_bytes);
        }
        for (range, new_tf) in staged_tf {
            let old = linked.image.text_fixups[range.clone()].to_vec();
            linked.undo.saved_tf.push((range.clone(), old));
            linked.image.text_fixups[range].copy_from_slice(&new_tf);
        }
        for (range, new_df) in staged_df {
            let old = linked.image.data_fixups[range.clone()].to_vec();
            linked.undo.saved_df.push((range.clone(), old));
            linked.image.data_fixups[range].copy_from_slice(&new_df);
        }
        Ok(edit_dirty)
    }
}
