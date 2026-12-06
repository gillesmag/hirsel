//! A release's units: the ones the last request prepared over the same inputs
//! are kept, and only the rest are prepared.

use super::*;

impl CheckProduct {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn release_instance_units(
        &self,
        roots: &[Identity],
        instances: &[Identity],
        materialized: &crate::instances::InstanceSet,
        store: &CodeStore,
        root_annex: Option<RootAnnex<'_>>,
        index: Option<&Memos>,
        preparation: UnitPreparation,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released, NativeStop> {
        use super::recipe_groups::{Made, ReleaseTable, UnitRow};
        let _phase = crate::meter::trace::span("release units");
        let entry = &roots[0];
        let local = index.filter(|_| store.is_cache() && crate::working_sets::retaining());
        let table = local
            .map(|index| {
                crate::working_sets::RELEASE_TABLES
                    .get_or(Some(index.key), || Ok::<_, io::Error>(Arc::default()))
            })
            .transpose()?;
        let mut table = table.as_ref().map(|table| table.lock().unwrap());
        // Rows hold only over the package image they were prepared over; a
        // build that fails part way leaves none.
        let image = self.image.as_ref().map(|image| image.identity);
        let reusable =
            table.is_some() && preparation != UnitPreparation::Eager && coverage.is_none();
        let mut previous = match table.as_deref_mut() {
            Some(table) if reusable && table.image == image => std::mem::take(&mut table.rows),
            Some(table) if reusable => {
                table.image = image;
                table.rows.clear();
                std::collections::HashMap::new()
            }
            _ => std::collections::HashMap::new(),
        };
        let factory_of = |identity: &Identity| {
            self.serving_selection
                .as_ref()
                .filter(|place| identity.definition == place.factory.definition)
                .map(|place| &self.export_declarations[&place.factory.definition])
        };
        let memo_hit = |index: &Memos, key: &ContentHash| -> io::Result<Option<Arc<Memo>>> {
            if let Some(address) = index.read.units.get(key)
                && let Some(bytes) = index.records.get_shared(*address)?
                && let Some(memo) = crate::decode::<Memo>(bytes.as_ref())
                && store.contains(ObjectKind::Body, memo.code().body)?
                && store.contains(ObjectKind::Annex, memo.code().annex)?
            {
                return Ok(Some(Arc::new(memo)));
            }
            Ok(None)
        };
        let request: BTreeMap<&str, ContentHash> = self
            .files
            .iter()
            .map(|file| (file.logical.as_str(), file.source))
            .collect();
        let phase = crate::meter::trace::span("release unit rows");
        // The units whose inputs are the previous build's, with their memo
        // when the unit index holds it. Only the rest are prepared.
        let mut kept = Vec::with_capacity(instances.len());
        for identity in instances {
            let keep_unit = preparation != UnitPreparation::Place || identity == entry;
            let row = match (reusable, index) {
                (true, Some(index)) if identity != entry && factory_of(identity).is_none() => {
                    previous
                        .remove(identity)
                        .filter(|row| row.holds(materialized.get(identity), &request))
                        .filter(|row| {
                            !keep_unit || row.made.as_ref().is_none_or(|made| made.annex.is_some())
                        })
                        .map(|row| Ok::<_, io::Error>((memo_hit(index, &row.memo)?, row)))
                        .transpose()?
                        .filter(|(memo, row)| memo.is_some() || row.made.is_some())
                }
                _ => None,
            };
            kept.push(row);
        }
        drop(previous);
        crate::meter::trace::count(
            "release units kept",
            kept.iter().filter(|row| row.is_some()).count() as u64,
        );
        drop(phase);
        let phase = crate::meter::trace::span("release unit sources");
        let anchored = instances
            .iter()
            .zip(&kept)
            .map(|(identity, kept)| match kept {
                Some(_) => Ok(Vec::new()),
                None => materialized.get(identity).anchored_items(),
            })
            .collect::<io::Result<Vec<_>>>()?;
        let items = anchored.iter().flatten().cloned().collect::<Vec<_>>();
        let map = self.native_sources(&items)?;
        drop(items);
        let sources = map.positions();
        let mut rows: BTreeMap<Arc<str>, ContentHash> = source_rows(&map)?
            .into_iter()
            .map(|row| (row.path, row.digest))
            .collect();
        for (path, digest, _) in kept.iter().flatten().flat_map(|(_, row)| &row.files) {
            if *rows.entry(Arc::clone(path)).or_insert(*digest) != *digest {
                return Err(NativeStop::Entry(
                    "conflicting contents for a source file".into(),
                ));
            }
        }
        let files = index.map(|_| file_digests(&map)).transpose()?;
        let paths: Vec<Arc<str>> = map
            .files
            .iter()
            .map(|file| Arc::from(file.path.as_str()))
            .collect();
        // The files a prepared unit's anchored items are in.
        let unit_files = |anchored: &[DefPath]| {
            let mut at = anchored
                .iter()
                .filter_map(|item| map.items.get(item).map(|binding| binding.file))
                .collect::<Vec<_>>();
            at.sort_unstable();
            at.dedup();
            at.into_iter()
                .map(|file| {
                    let path = &paths[file as usize];
                    (
                        Arc::clone(path),
                        map.files[file as usize].digest,
                        request.contains_key(&**path),
                    )
                })
                .collect::<Vec<_>>()
        };
        let unit_row = |instance: &crate::instances::InstanceBody,
                        anchored: &[DefPath],
                        memo: ContentHash,
                        made: Option<Made>| UnitRow {
            record: instance
                .product
                .as_ref()
                .map_or_else(ContentHash::default, |product| product.record),
            body: instance.body,
            function: instance.function,
            values: instance.values.clone(),
            value_hashes: instance.signatures.values.clone(),
            files: unit_files(anchored),
            memo,
            made,
        };
        drop(phase);
        let phase = crate::meter::trace::span("release unit preparation");
        let write_loose = store.is_cache();
        let mut units = BTreeMap::new();
        let mut codes = BTreeMap::new();
        let mut memos = BTreeMap::new();
        let mut raw_bodies = BTreeMap::new();
        let mut next = std::collections::HashMap::new();
        for ((identity, anchored), kept) in instances.iter().zip(&anchored).zip(kept) {
            let instance = materialized.get(identity);
            let keep_unit = preparation != UnitPreparation::Place || identity == entry;
            match kept {
                Some((Some(memo), row)) => {
                    memos.insert(identity.clone(), (row.memo, memo));
                    next.insert(identity.clone(), row);
                    continue;
                }
                Some((None, row)) => {
                    let made = row
                        .made
                        .as_ref()
                        .expect("a kept row without a memo was made");
                    raw_bodies.insert(
                        made.code.body.hash,
                        (Arc::clone(&instance.code), made.bytes.to_vec()),
                    );
                    codes.insert(identity.clone(), made.code);
                    if keep_unit {
                        units.insert(
                            identity.clone(),
                            Unit {
                                code: made.code,
                                module: UnitModule::Encoded(
                                    Arc::clone(&instance.code),
                                    instance.values.clone(),
                                ),
                                values: instance.values.clone(),
                                annex: Arc::clone(made.annex.as_ref().unwrap()),
                                builtins: instance_builtins(instance),
                                memo: Some(row.memo),
                                coverage: None,
                            },
                        );
                    }
                    next.insert(identity.clone(), row);
                    continue;
                }
                None => (),
            }
            let factory = factory_of(identity);
            let memo = match (index, &files) {
                (Some(index), Some(files)) if identity != entry && factory.is_none() => {
                    let key = memo_key(identity, instance, anchored, &map, files)?;
                    if let Some(memo) = memo_hit(index, &key)? {
                        memos.insert(identity.clone(), (key, memo));
                        if reusable {
                            next.insert(identity.clone(), unit_row(instance, anchored, key, None));
                        }
                        continue;
                    }
                    Some(key)
                }
                _ => None,
            };
            // The materialised body is the unit's, before binding: it still
            // has its anchors.
            let coverage = match coverage {
                Some(scope) => {
                    let module = instance.transient_ir()?;
                    Some(
                        hirsel_core_ir::coverage::unit_decisions(&module, scope)
                            .map_err(NativeStop::Coverage)?,
                    )
                }
                None => None,
            };
            // The materialised module is `retain`'s canonical decoding of
            // `instance.code`, so its annex is read off without encoding again.
            let (mut annex, module) = if !keep_unit {
                (instance.annex(&sources)?, None)
            } else if preparation != UnitPreparation::Eager && identity != entry {
                (
                    instance.annex(&sources)?,
                    Some(UnitModule::Encoded(
                        Arc::clone(&instance.code),
                        instance.values.clone(),
                    )),
                )
            } else {
                let (annex, module) = instance.prepare_assembly(&sources)?;
                (annex, Some(UnitModule::Decoded(Box::new(module))))
            };
            if let Some(declaration) = factory {
                annex.3 = Some(declaration.clone());
            }
            if identity == entry {
                match &root_annex {
                    Some(RootAnnex::Serve(parameters, error)) => {
                        annex.1 = Some(parameters.to_vec());
                        annex.2.clone_from(error);
                    }
                    Some(RootAnnex::Export(declaration)) => annex.3 = Some((*declaration).clone()),
                    None => (),
                }
            }
            let annex_bytes = annex.encode();
            let code = if write_loose {
                BodyRef::loose(
                    store.put_shared(ObjectKind::Body, instance.body, &instance.code)?,
                    store.put(ObjectKind::Annex, &annex_bytes)?,
                )
            } else {
                BodyRef::loose(
                    ObjectRef {
                        hash: instance.body,
                        len: instance.code.len() as u64,
                    },
                    ObjectRef {
                        hash: ObjectKind::Annex.hash(&annex_bytes),
                        len: annex_bytes.len() as u64,
                    },
                )
            };
            let annex = Arc::new(annex);
            // A Place keeps only its entry's unit, but every unit's annex
            // stays in the table so the next edit's publication reuses it.
            if let Some(key) = memo.filter(|_| reusable) {
                let made = Made {
                    code,
                    annex: keep_unit.then(|| Arc::clone(&annex)),
                    bytes: Arc::from(&annex_bytes[..]),
                };
                next.insert(
                    identity.clone(),
                    unit_row(instance, anchored, key, Some(made)),
                );
            }
            raw_bodies.insert(code.body.hash, (Arc::clone(&instance.code), annex_bytes));
            codes.insert(identity.clone(), code);
            if let Some(module) = module {
                units.insert(
                    identity.clone(),
                    Unit {
                        code,
                        module,
                        values: instance.values.clone(),
                        annex,
                        builtins: instance_builtins(instance),
                        memo,
                        coverage,
                    },
                );
            }
        }
        drop(phase);
        let invalid = || NativeStop::Entry("incomplete or inconsistent recipe closure".into());
        let _phase = crate::meter::trace::span("release unit groups");
        let mut groups = Vec::new();
        let mut inline_groups = Vec::new();
        let addresses = if let Some(table) = table.as_deref_mut() {
            if reusable {
                crate::meter::trace::count("release table rows", next.len() as u64);
                crate::meter::trace::count(
                    "release table annex bytes",
                    next.values()
                        .filter_map(|row| row.made.as_ref())
                        .map(|made| made.bytes.len() as u64)
                        .sum(),
                );
                table.rows = next;
            }
            if !table
                .groups
                .as_mut()
                .is_some_and(|groups| groups.update(instances, materialized))
            {
                table.groups = Some(
                    super::recipe_groups::Groups::new(entry, instances, materialized)
                        .ok_or_else(invalid)?,
                );
            }
            // A frame's class is a function of its bytes, which its hash names.
            let ReleaseTable {
                classes,
                groups: plan,
                ..
            } = table;
            let plan = &plan.as_ref().unwrap().plan;
            let mut seen = std::collections::HashMap::new();
            for (hash, bytes) in plan.frames() {
                let class = match classes.remove(&hash) {
                    Some(class) => class,
                    None => classify(hash, bytes)?,
                };
                match &class {
                    Some(inline) => inline_groups.push(inline.clone()),
                    None => groups.push(store.put_addressed(ObjectKind::Group, hash, bytes)?),
                }
                seen.insert(hash, class);
            }
            *classes = seen;
            plan.addresses()
        } else {
            let mut pending = Vec::new();
            let addresses = materialized
                .groups(
                    instances,
                    None,
                    roots.iter().cloned(),
                    &materialized.foreign_addresses,
                    |hash, bytes| pending.push((hash, bytes)),
                )
                .ok_or_else(invalid)?;
            for (hash, bytes) in &pending {
                match classify(*hash, bytes)? {
                    Some(inline) => inline_groups.push(inline),
                    None => groups.push(store.put_addressed(ObjectKind::Group, *hash, bytes)?),
                }
            }
            Arc::new(addresses)
        };
        groups.sort_unstable_by_key(|group| group.hash);
        inline_groups.sort_unstable_by_key(|group| group.hash);
        units.retain(|identity, _| addresses.contains_key(identity));
        codes.retain(|identity, _| addresses.contains_key(identity));
        memos.retain(|identity, _| addresses.contains_key(identity));
        Ok(Released {
            units,
            codes,
            memos,
            groups,
            inline_groups,
            raw_bodies,
            addresses,
            files: rows
                .into_iter()
                .map(|(path, digest)| wire::SourceRow { path, digest })
                .collect(),
        })
    }
}

/// A group frame's inline row, or none when it is a group object.
fn classify(hash: ContentHash, bytes: &[u8]) -> io::Result<Option<wire::InlineGroup>> {
    let decoded = Group::decode(bytes, &Debit::unlimited())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(wire::InlineGroup::from_group(hash, &decoded))
}
