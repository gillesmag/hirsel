//! Staged Cranelift development builds: emit each reached object while
//! `CheckProduct` is held and intern the pre-emitted object descriptors into
//! `StagedObjects` so `CheckProduct` can drop before per-test linking runs in
//! parallel.
use super::*;

pub(super) fn materialize_preemitted(
    shared: &SharedRows,
    pre_rows: &[u32],
    has_cleanup: bool,
    store: &Store,
    library_store: Option<&Store>,
) -> (Vec<ObjectProduct>, Vec<Identity>) {
    let instance_count = pre_rows.len().saturating_sub(usize::from(has_cleanup));
    let mut objects = Vec::with_capacity(pre_rows.len());
    let mut instances = Vec::with_capacity(instance_count);
    for (idx, &row) in pre_rows.iter().enumerate() {
        let entry = &shared.preemitted[row as usize];
        let target_store = if entry.library {
            library_store.unwrap_or(store)
        } else {
            store
        };
        let product = if entry.compiled {
            ObjectProduct::stored_compiled(
                entry.instance.clone(),
                entry.key,
                target_store,
                entry.bare,
                entry.debug,
            )
        } else {
            ObjectProduct::stored(
                entry.instance.clone(),
                entry.key,
                target_store,
                entry.bare,
                entry.debug,
            )
        }
        .with_definitions(entry.definitions.clone());
        objects.push(product);
        if idx < instance_count {
            instances.push(entry.instance.clone());
        }
    }
    (objects, instances)
}

impl CheckProduct {
    /// Stage a Cranelift development object build by emitting any missing
    /// instance records now and interning its object descriptors, source rows
    /// and revisions into `shared` so the caller can drop `CheckProduct` and
    /// link all staged tests in parallel.
    pub fn stage_cranelift_objects(
        &self,
        entry: &DefPath,
        mut reached: Reachable<'_>,
        options: &NativeOptions,
        shared: &StagedObjects,
    ) -> Result<StagedObjectBuild, NativeStop> {
        if options.output_kind != OutputKind::Executable {
            return Err(NativeStop::Entry(
                "staged object builds require an executable output".into(),
            ));
        }
        self.walk_program_exports(entry, &reached, options, |_, _, _| Ok(()))?;
        let options = options.with_bound_exec()?.into_owned();
        let (link_archives, foreign_modules, address, recorded_items, item_paths) = {
            let inputs = reached
                .native
                .as_ref()
                .expect("an object build's reachable set");
            let (link_archives, foreign_modules) =
                self.preflight_foreign_link(&reached, entry, &options, inputs)?;
            let instances = reached.require_native(self, entry, &options)?;
            let address = reached.address(entry)?;
            let reach = reached.reach.as_ref();
            let prior = reach.and_then(|r| r.prior.as_ref());
            let mut recorded_items = Vec::new();
            let mut seen_items = FxHashSet::default();
            let mut item_paths = Vec::new();
            let hit = reach.is_some_and(|r| r.hit);
            let mut expansions = reached.materialized.expansions(instances);
            for (k, instance) in instances.iter().enumerate() {
                let expanded = expansions.next().flatten().or(hit.then_some(k as u32));
                match expanded {
                    Some(i) => recorded_items.extend(&prior.unwrap().entry(i as usize).items),
                    None => {
                        for path in reached.materialized.items(instance)? {
                            if seen_items.insert(path) {
                                item_paths.push(path.clone());
                            }
                        }
                    }
                }
            }
            (
                link_archives,
                foreign_modules,
                address,
                recorded_items,
                item_paths,
            )
        };
        let (mut objects, _) = self.emit_reached(entry, &reached, &options)?;
        let (entry_abi, cleanup) = {
            let inputs = reached
                .native
                .as_ref()
                .expect("an object build's reachable set");
            self.bind_entry_native(entry, &options, inputs, &BTreeSet::new())?
        };
        let cleanup_symbol = cleanup.as_ref().map(|o| o.instance.symbol());
        objects.extend(cleanup);
        let place = {
            let instances = reached.require_native(self, entry, &options)?;
            self.place(instances, &reached, &options)?
        };
        let revisions = reached.revisions()?;
        let reach_tripwires = self.reach(&options)?.cloned();
        let prior = reached.reach.as_ref().and_then(|r| r.prior.as_ref());
        let item_refs: Vec<&DefPath> = item_paths.iter().collect();
        let source_rows = self.link_rows(prior, &recorded_items, &item_refs, false)?;
        let sources_digest = crate::reach::sources_digest(self, &source_rows)?;
        let sources = self.source_map(&source_rows)?;
        drop(source_rows);
        drop(item_refs);
        drop(item_paths);
        drop(recorded_items);
        let inputs = reached
            .native
            .take()
            .expect("an object build's reachable set");
        let counters = reached.finish();
        if !crate::working_sets::in_link_batch() && objects.iter().any(|o| o.compiled) {
            let _ = crate::store::commit_all();
        }
        let library_store = inputs.library.as_ref();
        let mut pool = shared
            .0
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let pool = &mut *pool;
        let pre_rows: Vec<u32> = objects
            .into_iter()
            .map(|object| {
                let library = library_store.is_some_and(|lib| {
                    object
                        .store
                        .as_ref()
                        .is_some_and(|store| store.same_entries(lib))
                });
                let bare = object.bare();
                let debug = object.debug_record.as_ref().map(|(_, d)| *d);
                let dedup_key = (
                    object.instance.clone(),
                    object.key,
                    bare.address,
                    bare.check,
                );
                let next = u32::try_from(pool.preemitted.len())
                    .expect("fewer than 2^32 pre-emitted objects");
                *pool.preemitted_rows.entry(dedup_key).or_insert_with(|| {
                    pool.preemitted.push(PreemittedRow {
                        instance: object.instance,
                        key: object.key,
                        library,
                        bare,
                        debug,
                        definitions: object.definitions,
                        compiled: object.compiled,
                    });
                    next
                })
            })
            .collect();
        let (sources, revisions) = intern_sources_and_revisions(pool, sources, revisions);
        Ok(StagedObjectBuild {
            shared: shared.clone(),
            rows: Vec::new(),
            preemitted: Some((pre_rows, cleanup_symbol)),
            revisions,
            sources,
            entry: entry.clone(),
            options,
            inputs,
            link_archives,
            foreign_modules,
            address,
            place,
            reach: reach_tripwires,
            sources_digest,
            entry_abi,
            entry_cleanup: None,
            counters,
        })
    }
}
