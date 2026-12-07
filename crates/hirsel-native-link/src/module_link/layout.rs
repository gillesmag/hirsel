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
        base: Arc<Vec<u8>>,
        patches: Vec<(usize, Vec<u8>)>,
    },
}

impl Text {
    pub(super) fn owned(bytes: Vec<u8>) -> Self {
        Self(TextStorage::Owned(bytes))
    }

    pub(super) fn shared(bytes: Vec<u8>) -> Self {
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

    pub(super) fn into_vec(self) -> Vec<u8> {
        match self.0 {
            TextStorage::Owned(bytes) => bytes,
            TextStorage::Shared { base, patches } => {
                let mut bytes = Arc::try_unwrap(base).unwrap_or_else(|arc| (*arc).clone());
                for (start, patch) in patches {
                    bytes[start..start + patch.len()].copy_from_slice(&patch);
                }
                bytes
            }
        }
    }
}

impl hirsel_mod::TextBand for Text {
    fn byte_len(&self) -> usize {
        match &self.0 {
            TextStorage::Owned(bytes) => bytes.len(),
            TextStorage::Shared { base, .. } => base.len(),
        }
    }

    fn write_to(self, out: &mut impl Write) -> io::Result<()> {
        match self.0 {
            TextStorage::Owned(bytes) => out.write_all(&bytes),
            TextStorage::Shared { base, patches } => {
                let mut end = 0;
                for (start, bytes) in patches {
                    out.write_all(&base[end..start])?;
                    out.write_all(&bytes)?;
                    end = start + bytes.len();
                }
                out.write_all(&base[end..])
            }
        }
    }

    fn copy_range(&self, start: usize, dst: &mut [u8]) {
        let end = start + dst.len();
        match &self.0 {
            TextStorage::Owned(bytes) => dst.copy_from_slice(&bytes[start..end]),
            TextStorage::Shared { base, patches } => {
                dst.copy_from_slice(&base[start..end]);
                let first =
                    patches.partition_point(|(p_start, p_bytes)| p_start + p_bytes.len() <= start);
                for (p_start, p_bytes) in &patches[first..] {
                    if *p_start >= end {
                        break;
                    }
                    let p_end = p_start + p_bytes.len();
                    let lo = (*p_start).max(start);
                    let hi = p_end.min(end);
                    dst[lo - start..hi - start]
                        .copy_from_slice(&p_bytes[lo - p_start..hi - p_start]);
                }
            }
        }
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

/// Section ranges from the last full link. The retained members provide the
/// original section bytes and keep the range directory's keys valid.
#[derive(Default)]
pub struct Layout {
    pub(super) members: Vec<Arc<LinkMember>>,
    ranges: FxHashMap<(usize, usize), (Band, Range<usize>)>,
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
    pub(super) fn from_sections(
        members: &[Arc<LinkMember>],
        kept_sections: &[KeptSectionSpec],
        deduped_sections: Vec<(Part, Range<usize>)>,
    ) -> Self {
        let mut ranges =
            FxHashMap::with_capacity_and_hasher(kept_sections.len(), Default::default());
        for spec in kept_sections {
            let member = &members[spec.part.0];
            let section = member.header.section_at(spec.part.1);
            ranges.insert(
                (Arc::as_ptr(member) as usize, section.index as usize),
                (spec.band, spec.buf_start..spec.buf_start + spec.len),
            );
        }
        for (part, range) in deduped_sections {
            let member = &members[part.0];
            let section = member.header.section_at(part.1);
            ranges.insert(
                (Arc::as_ptr(member) as usize, section.index as usize),
                (Band::Data, range),
            );
        }
        Self {
            members: members.to_vec(),
            ranges,
            linked: None,
            refused: None,
            write_id: 0,
            prev_dirty: None,
            last_dirty: None,
            reused_sections: 0,
            relocated_sections: 0,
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
    /// The definition every global name resolved to.
    pub(super) defined: FxHashMap<Box<[u8]>, reuse::DefinedGlobal>,
    /// The names a member leaves undefined or more than one member defines.
    pub(super) shared: FxHashSet<Box<[u8]>>,
}

pub(super) struct Linked {
    roots: Vec<RootSpec>,
    pub(super) image: Image<Text>,
    pub(super) at: Placement,
    pub(super) applied: FxHashMap<Part, Applied>,
    pub(super) names: Names,
    pub(super) reuse: reuse::ReuseMeta,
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
    pub(super) fn remember(
        &mut self,
        roots: &[Root<'_>],
        image: &Image<Text>,
        at: Placement,
        applied: FxHashMap<Part, Applied>,
        names: Names,
        reuse: reuse::ReuseMeta,
    ) {
        self.linked = Some(Linked {
            roots: roots.iter().map(RootSpec::from).collect(),
            image: image.clone(),
            at,
            applied,
            names,
            reuse,
        });
    }

    /// An equal-sized edit with the same symbols and relocations leaves every
    /// address, displacement and descriptor in place. Compare the complete
    /// symbol and relocation inputs of each replacement before copying its
    /// bytes. The writer streams changed text sections over the retained text.
    /// A replacement takes its relocations again at the retained placement,
    /// and its fixups replace the ones it had. Roots and binding tables come
    /// from the new verified publication.
    ///
    /// A replacement may rename a debug alias it defines (an emitter names an
    /// object's aliases by the object's key), which no cell key reads. A local
    /// name reaches no resolution. An alias is taken only when it resolved to
    /// this member alone and no member, root or callable row reads the old or
    /// the new name, so the full link would resolve every reference as before.
    /// Any other global name keys the cells of its member, and a constant's
    /// bytes key its cell, so a change to either moves cells: the full link.
    pub(super) fn edit(
        &self,
        header: Header,
        members: &[Arc<LinkMember>],
        roots: &[Root<'_>],
    ) -> Result<(Image<Text>, EditDirty), &'static str> {
        let linked = self.linked.as_ref().ok_or("no retained link")?;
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
        let read = |name: &[u8]| {
            linked.names.shared.contains(name) || name.ends_with(suffix) || rooted(name)
        };
        let mut renamed = FxHashSet::default();
        let mut patches = Vec::new();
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
                        .defined
                        .get(old_name)
                        .is_none_or(|def| def.object != object || def.symbol != index)
                        || linked.names.defined.contains_key(new_name)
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
                let key = (Arc::as_ptr(prior) as usize, index);
                let Some((band, range)) = self.ranges.get(&key) else {
                    continue;
                };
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
                        ObjectFormat::Elf => Some((
                            object,
                            pos,
                            section,
                            linked
                                .applied
                                .get(&(object, pos))
                                .ok_or("a changed section has no retained fixups")?,
                        )),
                        // A Mach-O relocation reads its addend from the bytes it
                        // relocates, so the retained references name the old ones.
                        ObjectFormat::MachO => {
                            return Err("a Mach-O relocated section changed");
                        }
                    }
                };
                patches.push((*band, range.clone(), raw, relocated));
            }
        }
        let mut image = linked.image.clone();
        image.header = Header {
            text_align: image.header.text_align,
            data_align: image.header.data_align,
            ..header
        };
        let slots = 8 * u64::from(linked.at.row_count);
        let text_len = hirsel_mod::TextBand::byte_len(&image.text) as u64;
        let TextStorage::Shared {
            patches: text_patches,
            ..
        } = &mut image.text.0
        else {
            unreachable!("the retained image shares its text")
        };
        let data_len = image.data.len() as u64;
        let mut text_align = u64::from(image.header.text_align);
        // The compared relocations name the prior link's symbols, so resolve them
        // through its members and names as that link did.
        let headers = HeaderStore::Loaded(&self.members);
        let global = |name: PrehashedName<'_>| {
            linked
                .names
                .defined
                .get(name.bytes)
                .map(|def| (def.object, SymbolIndex(def.symbol)))
        };
        let mut edit_dirty = EditDirty::default();
        for (band, range, raw, relocated) in patches {
            let bytes: &mut [u8] = match band {
                Band::Text => {
                    edit_dirty.text.push(range.clone());
                    text_patches.push((range.start, raw.to_vec()));
                    &mut text_patches.last_mut().expect("added text patch").1
                }
                Band::Data => {
                    edit_dirty.data.push(range.clone());
                    let slot = &mut image.data[range];
                    slot.copy_from_slice(raw);
                    slot
                }
            };
            let Some((object, pos, section, applied)) = relocated else {
                continue;
            };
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
                    bytes,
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
            if text_fixups.len() != applied.text_fixups.len()
                || data_fixups.len() != applied.data_fixups.len()
            {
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
            image.text_fixups[applied.text_fixups.clone()].copy_from_slice(&text_fixups);
            image.data_fixups[applied.data_fixups.clone()].copy_from_slice(&data_fixups);
        }
        text_patches.sort_unstable_by_key(|(start, _)| *start);
        if text_align != u64::from(image.header.text_align) {
            return Err("the text alignment changed");
        }
        Ok((image, edit_dirty))
    }
}
