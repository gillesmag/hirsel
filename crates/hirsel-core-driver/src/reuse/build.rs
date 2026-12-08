use super::*;

/// Numeric ids in these rows belong to one resolution context. A file key
/// includes its bytes, parser mode and derived declarations. Implicit header
/// reads also cross files, so reinstall them after replacing a type's row.
#[derive(Default)]
pub(crate) struct FileRows {
    context: Option<ContentHash>,
    files: Vec<ContentHash>,
    headers: Option<Arc<Headers>>,
    anchors: hirsel_core_ids::published::Map<crate::ItemAt, DefPath>,
    implicit: BTreeSet<(DefinitionId, DefinitionId)>,
}

impl Keys {
    pub fn new(
        index: &NameIndex,
        modules: &[ModuleInput],
        resolutions: &[Vec<Arc<Resolution>>],
        shape: Shape,
        cache: Option<(&mut FileRows, ContentHash, &[ContentHash])>,
        image_headers: Option<&Headers>,
        image_anchors: Option<&hirsel_core_ids::published::Map<crate::ItemAt, DefPath>>,
    ) -> io::Result<Self> {
        let mut reuse = cache.map(|(state, context, files)| {
            let prior = std::mem::take(state);
            let matches = prior.headers.is_some()
                && index.diagnostics.is_empty()
                && prior.context == Some(context)
                && prior.files.len() == files.len();
            state.context = index.diagnostics.is_empty().then_some(context);
            state.files = files.to_vec();
            (state, matches.then_some(prior))
        });
        let mut prior = reuse.as_mut().and_then(|(_, previous)| previous.take());
        let mut headers = prior
            .as_mut()
            .and_then(|p| p.headers.take())
            .map(Arc::unwrap_or_clone)
            .unwrap_or_else(|| image_headers.cloned().unwrap_or_default());
        headers.rows.resize(index.definitions.len(), None);
        let mut keys = Self::with_modules(index, Headers::default(), shape.modules);
        let mut anchors = prior
            .as_mut()
            .map(|p| std::mem::take(&mut p.anchors))
            .unwrap_or_else(|| image_anchors.cloned().unwrap_or_default());
        let mut implicit = prior
            .as_mut()
            .map(|p| std::mem::take(&mut p.implicit))
            .unwrap_or_default();
        let mut changed = invalidation::Changed::default();
        let mut same_bodies = true;
        let mut hooks = vec![];
        let mut makers = vec![];
        let mut reads = Vec::new();
        let mut body_reads = Vec::new();
        let mut direct = Vec::new();
        let mut candidates = Vec::new();
        for (file, ((m, rows), digests)) in modules
            .iter()
            .zip(resolutions)
            .zip(shape.headers)
            .enumerate()
        {
            if let (Some(before), Some((state, _))) = (&prior, &reuse)
                && before.files[file] == state.files[file]
            {
                continue;
            }
            let file_module_path = index.module_path(m.id);
            for (
                ordinal,
                (
                    (item, resolution),
                    &ItemDigest {
                        end,
                        signature: digest,
                        source,
                        ..
                    },
                ),
            ) in m.syntax.items().zip(rows).zip(digests.iter()).enumerate()
            {
                let Some(definition) = index.item_definition(m.id, m.source, ordinal as u32, item)
                else {
                    let root = item.tree.node(item.root);
                    if root.token.is_none()
                        || item.range.has_errors
                        || !matches!(
                            root.kind,
                            NodeKind::Function
                                | NodeKind::Constant
                                | NodeKind::TypeDecl
                                | NodeKind::ResourceType
                                | NodeKind::ScopedType
                                | NodeKind::CloneHook
                        )
                        || index
                            .diagnostics
                            .iter()
                            .any(|r| crate::item_at(&r.primary) == Some((m.source, ordinal as u32)))
                    {
                        continue;
                    }
                    return Err(io::Error::other(format!(
                        "internal error: core reuse header has no indexed definition in {:?}, item {ordinal}",
                        index.module_path(m.id)
                    )));
                };
                let path = index.definition_path_in(definition, m.id, &file_module_path);
                reads.clear();
                body_reads.clear();
                direct.clear();
                candidates.clear();
                let mut contextual = false;
                for name in &resolution.names {
                    let header = (item.tree.node(name.node).origin.span.start as usize) < end;
                    let into = if header { &mut reads } else { &mut body_reads };
                    match name.target {
                        Target::Definition(id) => {
                            direct.push(id);
                            into.push(id);
                        }
                        Target::ContextualConstructor {
                            name,
                            module: qualifier,
                        } => {
                            contextual = true;
                            let possible = keys.constructors(
                                index,
                                m.id,
                                name,
                                qualifier,
                                index.is_test_source(m.source),
                            );
                            candidates.extend(possible.iter().copied());
                            into.extend(possible.iter().copied());
                        }
                        _ => {}
                    }
                }
                reads.sort_unstable();
                reads.dedup();
                body_reads.sort_unstable();
                body_reads.dedup();
                direct.sort_unstable();
                candidates.sort_unstable();
                candidates.dedup();
                candidates.retain(|id| direct.binary_search(id).is_err());
                if index.get(definition).kind == DefinitionKind::Clone {
                    hooks.push((definition, reads.clone()));
                }
                if let Some(owner) = path.0.name.strip_suffix("$codec")
                    && let Some(ty) = index
                        .symbols
                        .find(owner)
                        .and_then(|owner| index.definition(m.id, owner))
                    && index.get(ty).kind == DefinitionKind::Type
                {
                    makers.push((definition, ty));
                }
                anchors.insert((m.source, ordinal as u32), path.clone());
                headers.names.insert(path, definition);
                let has_body = end < item.source_text().len();
                if let Some(old) = headers.by_id(definition) {
                    same_bodies &= old.has_body == has_body;
                    if old.digest != digest
                        || (index.get(definition).kind == DefinitionKind::Function
                            && old.reads != reads)
                    {
                        changed.signatures.insert(definition.0 as usize);
                    }
                    if old.source != source {
                        changed.bodies.push((file, ordinal as u32));
                    }
                } else {
                    same_bodies = false;
                }
                headers.rows[definition.0 as usize] = Some(Header {
                    digest,
                    source,
                    has_body,
                    site: index.get(definition).site,
                    formals: item
                        .tree
                        .children(item.root)
                        .iter()
                        .find(|&&node| item.tree.node(node).kind == NodeKind::Generics)
                        .into_iter()
                        .flat_map(|&node| item.tree.children(node))
                        .map(|&node| item.tree.node(node).origin.span)
                        .collect(),
                    body_reads: body_reads.clone(),
                    contextual_candidates: contextual.then(|| candidates.clone()),
                    reads: reads.clone(),
                    anchor: (m.id, m.source, ordinal as u32),
                });
            }
        }
        // A clone hook is a fact about the type it clones, attached from its own
        // item (MEM-17): the type's row reads the hook, so the type's closure covers
        // the hook's presence, path and header, and a hook moved, added or removed
        // changes every closure that reaches the type.
        for (hook, reads) in hooks {
            for ty in reads {
                if index.get(ty).kind != DefinitionKind::Type {
                    continue;
                }
                implicit.insert((ty, hook));
            }
        }
        // A codec type's row reads its derived maker `D$codec` (SEM-10), which the
        // checker binds by name beside the type, not through a resolved name. So
        // the type's closure covers the maker's presence and header: a file whose
        // syntax refusal skips the derive gives its codec types other closures.
        implicit.extend(makers.into_iter().map(|(maker, ty)| (ty, maker)));
        for &(ty, dependency) in &implicit {
            if let Some(row) = headers.rows[ty.0 as usize].as_mut()
                && let Err(at) = row.reads.binary_search(&dependency)
            {
                row.reads.insert(at, dependency);
            }
        }
        if let Some((state, _)) = reuse {
            state.implicit = implicit;
        }
        // An image that holds core sealed the prelude's hash; a request can
        // change no type in it.
        match headers.prelude {
            Some(hash) => drop(keys.prelude_closure.set(hash)),
            None => keys.prelude = prelude(index),
        }
        if let Some(old) = prior.filter(|_| same_bodies) {
            changed.previous = old.files;
            keys.changed = Some(changed);
        }
        keys.headers = headers;
        keys.anchors = anchors;
        keys.environment = shape.environment;
        (keys.forms, keys.siblings) = forms(index);
        if let Some(last) = keys.forms.iter().map(|f| f.0.0 as usize).max() {
            keys.form_bits = vec![0; last / 64 + 1];
            for &(id, _) in &keys.forms {
                keys.form_bits[id.0 as usize >> 6] |= 1 << (id.0 & 63);
            }
        }
        Ok(keys)
    }
    pub(crate) fn finish_headers(&mut self, cache: Option<&mut FileRows>) -> Arc<Headers> {
        let headers = Arc::new(std::mem::take(&mut self.headers));
        if let Some(state) = cache {
            state.anchors = std::mem::take(&mut self.anchors);
            state.headers = Some(Arc::clone(&headers));
        }
        headers
    }
}
