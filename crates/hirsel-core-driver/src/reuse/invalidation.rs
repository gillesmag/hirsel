use super::*;

#[derive(Default)]
pub(super) struct Changed {
    pub(super) previous: Vec<ContentHash>,
    pub(super) signatures: BTreeSet<usize>,
    pub(super) bodies: Vec<(usize, u32)>,
}

/// The name index, image, implicit hook identities and lookup scopes are equal
/// in this context. Propagate changed signature rows along the same header
/// edges used to hash SCCs, including cycles.
impl Keys {
    /// The definitions whose signatures a body reads directly: its own header,
    /// every resolved name and every non-negative lookup result, each once.
    pub(super) fn signature_start_into(
        &self,
        index: &NameIndex,
        module: ModuleId,
        own: DefinitionId,
        resolution: &Resolution,
        pending: &mut Vec<usize>,
    ) {
        pending.clear();
        let mut reads = self.signature_reads.borrow_mut();
        let epoch = reads.begin(index.definitions.len());
        let mut insert = |id: DefinitionId| {
            let row = id.0 as usize;
            let stamp = &mut reads.stamps[row];
            if *stamp != epoch {
                *stamp = epoch;
                pending.push(row);
            }
        };
        insert(own);
        let mut target = |t: Target| match t {
            Target::Definition(id) => insert(id),
            Target::ContextualConstructor {
                name,
                module: qualifier,
            } => {
                for &id in self.constructors(index, module, name, qualifier).iter() {
                    insert(id);
                }
            }
            _ => {}
        };
        for name in &resolution.names {
            target(name.target);
        }
        // Negative, ambiguous and shadowed lookup dependencies remain unchanged.
        for read in &resolution.reads {
            match &read.result {
                LookupResult::Found(t) | LookupResult::Shadowed(t) => target(*t),
                LookupResult::Private(p) | LookupResult::Opaque(p) => {
                    target(Target::Definition(*p))
                }
                LookupResult::Ambiguous | LookupResult::Missing => {}
            }
        }
    }
    pub(super) fn signature_start(
        &self,
        index: &NameIndex,
        module: ModuleId,
        own: DefinitionId,
        resolution: &Resolution,
    ) -> Vec<usize> {
        let mut pending = Vec::new();
        self.signature_start_into(index, module, own, resolution, &mut pending);
        pending.sort_unstable();
        pending
    }
    pub(crate) fn changed_bodies(
        &self,
        previous: &[ContentHash],
        ordinals: &[BTreeMap<u32, usize>],
        same_shape: bool,
        p: &Program,
        resolutions: &[Vec<Arc<Resolution>>],
    ) -> Option<BTreeSet<usize>> {
        let changed = self.changed.as_ref()?;
        if changed.previous != previous {
            return None;
        }
        let mut selected = changed
            .bodies
            .iter()
            .filter_map(|&(file, item)| ordinals[file].get(&item).copied())
            .collect::<BTreeSet<_>>();
        if same_shape || changed.signatures.is_empty() {
            return Some(selected);
        }
        let mut affected = changed.signatures.clone();
        let mut readers = vec![Vec::new(); p.index.definitions.len()];
        for (offset, header) in self.headers.rows.own_iter().enumerate() {
            if let Some(header) = header {
                let id = self.headers.rows.base_len() + offset;
                for read in &header.reads {
                    readers[read.0 as usize].push(id);
                }
            }
        }
        let mut pending = affected.iter().copied().collect::<Vec<_>>();
        while let Some(id) = pending.pop() {
            for &reader in &readers[id] {
                if affected.insert(reader) {
                    pending.push(reader);
                }
            }
        }

        let shared = self.prelude.iter().any(|id| affected.contains(id))
            || codec_reads(p.index)
                .flatten()
                .any(|id| affected.contains(&(id.0 as usize)));
        let mut roots = affected;
        for &(form, row) in &self.forms {
            if self.siblings[row]
                .inputs(p.index)
                .flatten()
                .any(|id| roots.contains(&(id.0 as usize)))
            {
                roots.insert(form.0 as usize);
            }
        }
        for f in p.checked_bodies().filter(|&f| p.fns[f].body.is_some()) {
            let at = p.fns[f].at;
            let module = &p.modules[at.module as usize];
            let item = module.syntax.item(at.item as usize);
            let own = p
                .index
                .item_definition(module.id, module.source, at.item, item)?;
            if shared
                || self
                    .signature_start(
                        p.index,
                        module.id,
                        own,
                        &resolutions[at.module as usize][at.item as usize],
                    )
                    .iter()
                    .any(|id| roots.contains(id))
            {
                selected.insert(f);
            }
        }
        Some(selected)
    }
}
