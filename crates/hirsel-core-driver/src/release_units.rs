//! A release's units: the ones the last request prepared over the same inputs
//! are kept, and only the rest are prepared.

use super::*;

pub(crate) trait ReleaseUnitsProduct {
    fn release_instance_units<'a>(
        &self,
        roots: &[Identity],
        instances: &'a [Identity],
        materialized: &crate::instances::InstanceSet,
        store: &CodeStore,
        root_annex: Option<RootAnnex<'_>>,
        index: Option<&Memos>,
        preparation: UnitPreparation,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released<'a>, NativeStop>;
}

impl ReleaseUnitsProduct for CheckProduct {
    #[allow(clippy::too_many_arguments)]
    fn release_instance_units<'a>(
        &self,
        roots: &[Identity],
        instances: &'a [Identity],
        materialized: &crate::instances::InstanceSet,
        store: &CodeStore,
        root_annex: Option<RootAnnex<'_>>,
        index: Option<&Memos>,
        preparation: UnitPreparation,
        coverage: Option<&hirsel_core_ir::coverage::Scope>,
    ) -> Result<Released<'a>, NativeStop> {
        use super::recipe_groups::{Made, ReleaseTable, RootBody, UnitRow};
        use rustc_hash::FxHashMap;
        let _phase = crate::meter::trace::span("release units");
        let entry = &roots[0];
        // FFI-16: a reached contained module enters its import targets through
        // its table, not a slot, so they root groups of their own.
        let targets: BTreeSet<&Identity> = (materialized.contained_imports.values())
            .flat_map(|table| table.rows.iter().map(|row| &row.target.identity))
            .filter(|target| !roots.contains(target))
            .collect();
        let roots = &roots.iter().chain(targets).cloned().collect::<Vec<_>>()[..];
        let local = index.filter(|_| {
            crate::working_sets::retaining()
                && (store.is_cache() || preparation == UnitPreparation::EntryOnly)
        });
        let table = local
            .map(|index| {
                RELEASE_TABLES.get_or(Some(index.key), || Ok::<_, io::Error>(Arc::default()))
            })
            .transpose()?;
        let mut table = table.as_ref().map(|table| table.lock().unwrap());
        // Rows hold only over the package image they were prepared over; a
        // build that fails part way leaves none.
        let image = self.image.as_ref().map(|image| image.identity);
        let reusable =
            table.is_some() && preparation != UnitPreparation::Eager && coverage.is_none();
        let mut previous_roots = BTreeMap::new();
        let mut next_roots = BTreeMap::new();
        let retain_roots = reusable && preparation == UnitPreparation::EntryOnly;
        if let Some(table) = table.as_deref_mut() {
            if retain_roots && table.image == image {
                previous_roots = std::mem::take(&mut table.roots);
            } else {
                table.roots.clear();
            }
        }
        let (previous, previous_files) = match table.as_deref_mut() {
            Some(table) if reusable && table.image == image => (
                std::mem::take(&mut table.rows),
                std::mem::take(&mut table.files),
            ),
            Some(table) if reusable => {
                table.image = image;
                table.rows.clear();
                table.files.clear();
                (Vec::new(), Vec::new())
            }
            _ => (Vec::new(), Vec::new()),
        };
        let mut previous = previous.into_iter().peekable();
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
        let request: FxHashMap<&str, ContentHash> = self
            .files
            .iter()
            .map(|file| (file.logical.as_str(), file.source))
            .collect();
        let valid_files: Vec<bool> = previous_files
            .iter()
            .map(|(path, digest, requested)| match request.get(&**path) {
                Some(now) => now == digest,
                None => !requested,
            })
            .collect();
        let phase = crate::meter::trace::span("release unit rows");
        let mut kept = Vec::with_capacity(instances.len());
        let mut used_prev_files = vec![false; previous_files.len()];
        let mut rebind = FxHashMap::default();
        let mut moved = rustc_hash::FxHashSet::default();
        for (idx, identity) in instances.iter().enumerate() {
            let keep_unit = preparation != UnitPreparation::EntryOnly || identity == entry;
            let can_defer = !keep_unit
                && materialized.recipe_prior.is_some()
                && materialized.get_opt(identity).is_none();
            let row = match (reusable, index) {
                (true, Some(index)) if identity != entry && factory_of(identity).is_none() => {
                    let meta = materialized.meta_at(idx, identity);
                    while previous.next_if(|row| row.identity < *identity).is_some() {}
                    previous
                        .next_if(|row| row.identity == *identity)
                        .filter(|row| row.same_instance(meta))
                        .and_then(|row| {
                            if row.files.iter().all(|&file| valid_files[file as usize]) {
                                return Some(row);
                            }
                            if can_defer {
                                if row.made.as_ref().is_some_and(|made| made.rebind.is_some()) {
                                    rebind.insert(idx, row);
                                } else {
                                    moved.insert(idx);
                                }
                            }
                            None
                        })
                        .map(|row| {
                            let memo = if store.is_cache() {
                                memo_hit(index, &row.memo)?
                            } else {
                                None
                            };
                            Ok::<_, io::Error>((memo, row))
                        })
                        .transpose()?
                        // A build that keeps the unit itself needs its memo; a
                        // Place build defers skipped recipe-walk instances.
                        .filter(|(memo, row)| memo.is_some() || (can_defer && row.made.is_some()))
                }
                _ => None,
            };
            if let Some((_, row)) = &row {
                for &file in &row.files {
                    used_prev_files[file as usize] = true;
                }
            }
            kept.push(row);
        }
        drop(previous);
        crate::meter::trace::count("release units rebound", rebind.len() as u64);
        crate::meter::trace::count(
            "release units kept",
            kept.iter().filter(|row| row.is_some()).count() as u64,
        );
        drop(phase);
        let phase = crate::meter::trace::span("release unit sources");
        let mut deferred: FxHashMap<usize, crate::instances::InstanceBody> = FxHashMap::default();
        let mut anchored = Vec::with_capacity(instances.len());
        for (idx, (identity, kept)) in instances.iter().zip(&kept).enumerate() {
            if kept.is_some() {
                anchored.push(Vec::new());
                continue;
            }
            if let Some(row) = rebind.get(&idx) {
                let (_, sites) = row.made.as_ref().unwrap().rebind.as_ref().unwrap();
                anchored.push(sites.anchored_items());
                continue;
            }
            let root = retain_roots && (identity == entry || factory_of(identity).is_some());
            if root
                && materialized.recipe_row_at(idx, identity).is_some()
                && let Some(prior) = previous_roots.remove(identity)
                && prior.matches(materialized.meta_at(idx, identity))
            {
                crate::meter::trace::count("release roots rebound", 1);
                anchored.push(prior.sites.anchored_items());
                next_roots.insert(identity.clone(), prior);
                continue;
            }
            let body = match materialized.get_opt(identity) {
                Some(body) => body,
                None => {
                    let built = self
                        .materialize_recipe_instance(identity, materialized)
                        .map_err(NativeStop::Instances)?;
                    deferred.entry(idx).or_insert(built)
                }
            };
            if root
                && let Some(product) = &body.product
                && product.record != ContentHash::default()
            {
                next_roots.insert(
                    identity.clone(),
                    RootBody {
                        record: product.record,
                        function: body.function,
                        body: body.body,
                        code: body.code.clone(),
                        sites: Arc::clone(&body.pass.sites),
                    },
                );
            }
            anchored.push(body.anchored_items()?);
        }
        let items = anchored.iter().flatten().cloned().collect::<Vec<_>>();
        let map = self.native_sources(&items)?;
        drop(items);
        let sources = map.positions();
        let mut seen_rows: FxHashMap<Arc<str>, ContentHash> = FxHashMap::default();
        for row in source_rows(&map)? {
            seen_rows.insert(row.path, row.digest);
        }
        let mut next_files: Vec<(Arc<str>, ContentHash, bool)> = Vec::new();
        let mut next_file_index: FxHashMap<(Arc<str>, ContentHash, bool), u32> =
            FxHashMap::default();
        let mut intern_file = |entry: (Arc<str>, ContentHash, bool)| -> u32 {
            if let Some(&idx) = next_file_index.get(&entry) {
                return idx;
            }
            let idx = next_files.len() as u32;
            next_file_index.insert(entry.clone(), idx);
            next_files.push(entry);
            idx
        };
        let mut prev_to_next = vec![u32::MAX; previous_files.len()];
        for (old_idx, ((path, digest, requested), used)) in
            previous_files.into_iter().zip(used_prev_files).enumerate()
        {
            if !used {
                continue;
            }
            match seen_rows.get(&path) {
                Some(existing) if *existing != digest => {
                    return Err(NativeStop::Entry(
                        "conflicting contents for a source file".into(),
                    ));
                }
                Some(_) => (),
                None => {
                    seen_rows.insert(Arc::clone(&path), digest);
                }
            }
            prev_to_next[old_idx] = intern_file((path, digest, requested));
        }
        let rows: BTreeMap<Arc<str>, ContentHash> = seen_rows.into_iter().collect();
        let files = index.map(|_| file_digests(&map)).transpose()?;
        let map_to_next: Vec<u32> = map
            .files
            .iter()
            .map(|file| {
                let path: Arc<str> = Arc::from(file.path.as_str());
                let requested = request.contains_key(&*path);
                intern_file((path, file.digest, requested))
            })
            .collect();
        let unit_files = |anchored: &[DefPath]| -> Box<[u32]> {
            let mut at = anchored
                .iter()
                .filter_map(|item| {
                    map.items
                        .get(item)
                        .map(|binding| map_to_next[binding.file as usize])
                })
                .collect::<Vec<_>>();
            at.sort_unstable();
            at.dedup();
            at.into_boxed_slice()
        };
        let unit_row = |identity: &Identity,
                        instance: &crate::instances::InstanceBody,
                        anchored: &[DefPath],
                        memo: ContentHash,
                        made: Option<Made>| UnitRow {
            identity: identity.clone(),
            record: instance.product.as_ref().map(|product| product.record),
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
        let mut codes = Vec::with_capacity(instances.len());
        let mut memos = BTreeMap::new();
        let mut raw_bodies = BTreeMap::new();
        let mut deferred_bodies: FxHashMap<ContentHash, (u32, Arc<crate::instances::RecipeWalk>)> =
            FxHashMap::default();
        let mut next = Vec::with_capacity(instances.len());
        for (idx, ((identity, anchored), kept)) in
            instances.iter().zip(&anchored).zip(kept).enumerate()
        {
            match kept {
                Some((Some(memo), mut row)) => {
                    for file in &mut row.files {
                        *file = prev_to_next[*file as usize];
                    }
                    memos.insert(identity.clone(), (row.memo, memo));
                    next.push(row);
                    continue;
                }
                Some((None, mut row)) => {
                    for file in &mut row.files {
                        *file = prev_to_next[*file as usize];
                    }
                    let made = row
                        .made
                        .as_ref()
                        .expect("a kept row without a memo was made");
                    let prior = materialized
                        .recipe_prior
                        .as_ref()
                        .expect("deferred kept row has a recipe walk");
                    deferred_bodies.insert(
                        made.code.body.hash,
                        (
                            materialized
                                .recipe_row_at(idx, identity)
                                .expect("retained row"),
                            Arc::clone(prior),
                        ),
                    );
                    codes.push((identity, made.code));
                    next.push(row);
                    continue;
                }
                None => (),
            }
            if let Some(mut row) = rebind.remove(&idx) {
                let made = row.made.as_mut().unwrap();
                let (body, sites) = made.rebind.as_ref().unwrap();
                let bytes: Arc<[u8]> = sites.annex(&sources).encode().into();
                // Cache publications also provide the loose pair. A retained
                // body may have fallen out of the store since the last edit.
                made.code.annex = if write_loose {
                    store.put_shared(ObjectKind::Body, made.code.body.hash, &body.shared())?;
                    store.put(ObjectKind::Annex, &bytes)?
                } else {
                    ObjectRef {
                        hash: ObjectKind::Annex.hash(&bytes),
                        len: bytes.len() as u64,
                    }
                };
                row.files = unit_files(anchored);
                row.memo = memo_key(
                    identity,
                    materialized.meta(identity),
                    anchored,
                    &map,
                    files.as_ref().unwrap(),
                )?;
                raw_bodies.insert(made.code.body.hash, (body.clone(), bytes));
                codes.push((identity, made.code));
                next.push(row);
                continue;
            }
            let instance = || {
                materialized
                    .get_opt(identity)
                    .unwrap_or_else(|| &deferred[&idx])
            };
            let meta = materialized.meta_at(idx, identity);
            let keep_unit = preparation != UnitPreparation::EntryOnly || identity == entry;
            let factory = factory_of(identity);
            let memo = match (index, &files) {
                (Some(index), Some(files)) if identity != entry && factory.is_none() => {
                    let key =
                        memo_key(identity, materialized.meta(identity), anchored, &map, files)?;
                    if store.is_cache()
                        && let Some(memo) = memo_hit(index, &key)?
                    {
                        memos.insert(identity.clone(), (key, memo));
                        if reusable {
                            next.push(Box::new(unit_row(
                                identity,
                                instance(),
                                anchored,
                                key,
                                None,
                            )));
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
                    let module = instance().transient_ir()?;
                    Some(
                        hirsel_core_ir::coverage::unit_decisions(&module, scope)
                            .map_err(NativeStop::Coverage)?,
                    )
                }
                None => None,
            };
            // The materialised module is `retain`'s canonical decoding of
            // `instance.code`, so its annex is read off without encoding again.
            let (mut annex, body, module) = if preparation == UnitPreparation::EntryOnly
                || (preparation != UnitPreparation::Eager && identity != entry)
            {
                let (annex, body) = match next_roots.get(identity) {
                    Some(root) => (root.sites.annex(&sources), &root.code),
                    None => (instance().annex(&sources)?, &instance().code),
                };
                let module =
                    keep_unit.then(|| UnitModule::Encoded(body.clone(), meta.values.clone()));
                (annex, body, module)
            } else {
                let (annex, module) = instance().prepare_assembly(&sources)?;
                (
                    annex,
                    &instance().code,
                    Some(UnitModule::Decoded(Box::new(module))),
                )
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
            let annex_bytes: Arc<[u8]> = annex.encode().into();
            let code = if write_loose {
                BodyRef::loose(
                    store.put_shared(ObjectKind::Body, meta.body, &body.shared())?,
                    store.put(ObjectKind::Annex, &annex_bytes)?,
                )
            } else {
                BodyRef::loose(
                    ObjectRef {
                        hash: meta.body,
                        len: body.len() as u64,
                    },
                    ObjectRef {
                        hash: ObjectKind::Annex.hash(&annex_bytes),
                        len: annex_bytes.len() as u64,
                    },
                )
            };
            if let Some(key) = memo.filter(|_| reusable) {
                let rebind = moved
                    .contains(&idx)
                    .then(|| (body.clone(), Arc::clone(&instance().pass.sites)));
                next.push(Box::new(unit_row(
                    identity,
                    instance(),
                    anchored,
                    key,
                    Some(Made { code, rebind }),
                )));
            }
            raw_bodies.insert(code.body.hash, (body.clone(), annex_bytes));
            codes.push((identity, code));
            if let Some(module) = module {
                units.insert(
                    identity.clone(),
                    Unit {
                        code,
                        module,
                        values: meta.values.clone(),
                        annex: Arc::new(annex),
                        builtins: instance_builtins(meta.slots, meta.signatures.slots.len()),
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
                table.files = next_files;
                table.rows = next;
                table.roots = next_roots;
            }
            if !table
                .groups
                .as_mut()
                .is_some_and(|groups| groups.update(instances, materialized))
            {
                table.groups = Some(
                    super::recipe_groups::Groups::new(roots, instances, materialized)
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
            // GroupPlan keeps frame order across body edits. A changed
            // graph can reorder frames, so always compare the content hash.
            let mut count = 0;
            for (i, (hash, bytes)) in plan.frames().enumerate() {
                if i == classes.len() {
                    classes.push((hash, classify(hash, bytes)?));
                } else if classes[i].0 != hash {
                    classes[i] = (hash, classify(hash, bytes)?);
                }
                match &classes[i].1 {
                    Some(inline) => inline_groups.push(inline.clone()),
                    None => groups.push(store.put_addressed(ObjectKind::Group, hash, bytes)?),
                }
                count += 1;
            }
            classes.truncate(count);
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
        crate::meter::trace::count("release assembly units", units.len() as u64);
        let mut addressed = addresses.keys().peekable();
        codes.retain(|&(identity, _)| {
            while addressed.peek().is_some_and(|&id| id < identity) {
                addressed.next();
            }
            addressed.peek().is_some_and(|&id| id == identity)
        });
        memos.retain(|identity, _| addresses.contains_key(identity));
        Ok(Released {
            units,
            codes,
            memos,
            groups,
            inline_groups,
            raw_bodies,
            deferred_bodies,
            addresses,
            files: rows
                .into_iter()
                .map(|(path, digest)| wire::SourceRow { path, digest })
                .collect(),
        })
    }
}

fn classify(hash: ContentHash, bytes: &[u8]) -> io::Result<Option<wire::InlineGroup>> {
    let decoded = Group::decode(
        bytes,
        &hirsel_core_ir::decode::DecodeBudget::listed(bytes.len()).debit(),
    )
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(wire::InlineGroup::from_group(hash, &decoded))
}

#[cfg(test)]
#[test]
fn release_publication_leaves_each_assembly_body_compact() {
    use crate::code_admission::packed;
    use std::fmt::Write as _;

    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    std::fs::create_dir(&app).unwrap();
    let mut source = String::new();
    for leaf in 0..8 {
        writeln!(
            source,
            "fn leaf_{leaf}(input: u64) -> u64 {{\n    let mut n = input"
        )
        .unwrap();
        for offset in 1..96 {
            writeln!(source, "    n = n + {}u64", offset + leaf).unwrap();
        }
        source.push_str("    n\n}\n");
    }
    source.push_str("fn main() -> Result[(), ()] {\n");
    for leaf in 0..8 {
        let expected = 1 + (1..96).map(|offset| offset + leaf).sum::<usize>();
        writeln!(source, "    assert(leaf_{leaf}(1u64) == {expected}u64)").unwrap();
    }
    source.push_str("    Ok(())\n}\n");
    std::fs::write(app.join("main.hirsel"), source).unwrap();
    let libraries = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
    let request =
        crate::CheckRequest::program(&app, &libraries, &dir.path().join("store")).unwrap();
    let entry = request.entry.clone().unwrap();
    let compiler = hirsel_compiler_id::IDENTITY;
    let product = crate::Driver::new(compiler)
        .check(request, &mut crate::Meter::new(false))
        .unwrap();
    let options = crate::test_fixtures::native_options(compiler, Backend::Cranelift, dir.path());
    let reached = product.reachable_recipe(&entry, &options).unwrap();
    let store = CodeStore::cache(&options.cas).unwrap();
    let publication = product
        .publish_release(&entry, &reached, &options, &store, 0)
        .unwrap();

    for leaf in 0..8 {
        let definition = DefPath::from_full(&format!("local/app@1/main/leaf_{leaf}")).unwrap();
        let identity = Identity::plain(definition);
        let unit = &publication.units[&identity];
        let UnitModule::Encoded(code, _) = &unit.module else {
            panic!("{identity:?} was decoded during publication");
        };
        let body = &reached.materialized.get(&identity).code;
        assert!(code.shares_storage(body));
        let bytes = body.bytes();
        assert!(matches!(&bytes, std::borrow::Cow::Owned(_)));
        let stored = packed::read(&store, ObjectKind::Body, unit.code.body).unwrap();
        assert_eq!(ObjectKind::Body.hash(&stored), unit.code.body.hash);
        assert_eq!(stored, bytes.as_ref());
    }

    let counters = reached.counters;
    drop(reached);
    let build = publication.assemble_with(&options, counters, None).unwrap();
    assert!(
        std::process::Command::new(build.executable)
            .status()
            .unwrap()
            .success()
    );
}

/// The release units and address plan of an entry's last local build, by
/// its unit index key. Each holds one closure: a build replaces its rows.
pub(crate) static RELEASE_TABLES: crate::working_sets::WorkingMemo<
    ContentHash,
    std::sync::Arc<std::sync::Mutex<crate::native::recipe_groups::ReleaseTable>>,
> = crate::working_sets::WorkingMemo::for_dev_capped(crate::working_sets::RELEASE_TABLES_CAP)
    .shed(crate::working_sets::Shed::FRONTEND_AND_RECIPES);
