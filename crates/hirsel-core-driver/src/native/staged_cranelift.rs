//! Staged Cranelift development builds: emit each reached object while
//! `CheckProduct` is held and intern the pre-emitted object descriptors into
//! `StagedObjects` so `CheckProduct` can drop before per-test linking runs in
//! parallel.
use super::*;

pub(super) struct StagedReach {
    pub(super) selection: ContentHash,
    pub(super) head: crate::reach::Head,
    pub(super) staged: crate::reach::Staged,
}

impl StagedReach {
    pub(super) fn publish(mut self, store: &Store, executable: ContentHash) -> io::Result<u64> {
        self.head.executable = executable;
        Ok(crate::reach::publish(
            store,
            self.selection,
            None,
            &self.head,
            crate::reach::Content::Staged(self.staged),
        )? as u64)
    }
}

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

pub trait StagedCraneliftProduct {
    /// Stage a Cranelift development object build by emitting any missing
    /// instance records now and interning its object descriptors, source rows
    /// and revisions into `shared` so the caller can drop `CheckProduct` and
    /// link all staged tests in parallel.
    fn stage_cranelift_objects(
        &self,
        entry: &DefPath,
        reached: ReachedObjects<'_>,
        options: &NativeOptions,
        shared: &StagedObjects,
    ) -> Result<StagedObjectBuild, NativeStop>;
}

pub(crate) trait StagedCraneliftSteps {
    /// One staging of `reached`, or the instances whose stored objects failed
    /// their check.
    fn stage_cranelift_once(
        &self,
        entry: &DefPath,
        reached: ReachedObjects<'_>,
        options: NativeOptions,
        shared: &StagedObjects,
        damaged: &BTreeSet<Identity>,
    ) -> Result<Result<StagedObjectBuild, Vec<Identity>>, NativeStop>;
}

impl StagedCraneliftProduct for CheckProduct {
    fn stage_cranelift_objects(
        &self,
        entry: &DefPath,
        reached: ReachedObjects<'_>,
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
        // A stored object this staging did not compile is read only by the
        // link, after `CheckProduct` has dropped and nothing can rebuild it.
        // So each is checked here, and the instances whose bytes fail are
        // rebuilt as `build_objects` rebuilds them, before the shared pool
        // takes any row.
        let mut refused = BTreeSet::new();
        let mut rebuild = BTreeSet::new();
        let mut staged =
            self.stage_cranelift_once(entry, reached, options.clone(), shared, &rebuild)?;
        loop {
            match staged {
                Ok(mut build) => {
                    build.counters.objects_refused += refused.len() as u64;
                    return Ok(build);
                }
                Err(instances) => {
                    let instances: BTreeSet<_> = instances.into_iter().collect();
                    for instance in &instances {
                        if !refused.insert(instance.clone()) {
                            return Err(NativeStop::Link(format!(
                                "rebuilt object of {} failed its check",
                                instance.definition
                            )));
                        }
                    }
                    rebuild = instances;
                    let again = self.reachable_rebuilding(entry, &options, &rebuild, false)?;
                    staged =
                        self.stage_cranelift_once(entry, again, options.clone(), shared, &rebuild)?;
                }
            }
        }
    }
}

impl StagedCraneliftSteps for CheckProduct {
    fn stage_cranelift_once(
        &self,
        entry: &DefPath,
        mut reached: ReachedObjects<'_>,
        options: NativeOptions,
        shared: &StagedObjects,
        damaged: &BTreeSet<Identity>,
    ) -> Result<Result<StagedObjectBuild, Vec<Identity>>, NativeStop> {
        let (link_archives, foreign_modules, address, files, recorded_items, item_paths) = {
            let inputs = &reached.native;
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
            let files = reach
                .map(|_| crate::reach::files_digest(self))
                .transpose()?;
            (
                link_archives,
                foreign_modules,
                address,
                files,
                recorded_items,
                item_paths,
            )
        };
        let (mut objects, table) = self.emit_reached(entry, &reached, &options)?;
        let store = Store::cas(&options.cas)?;
        let (link, cleanup) = {
            let inputs = &reached.native;
            let reach = reached.reach.as_ref();
            let prior = reach.and_then(|r| r.prior.as_ref());
            match (reach, prior) {
                (Some(reach), Some(prior))
                    if reach.entry_live
                        && prior
                            .link()
                            .cleanup
                            .as_ref()
                            .is_none_or(|c| !damaged.contains(&c.identity)) =>
                {
                    let cleanup = prior.link().cleanup.as_ref().map(|c| {
                        ObjectProduct::stored(c.identity.clone(), c.key, &store, c.object, c.debug)
                            .with_definitions(c.definitions.clone())
                    });
                    (prior.link().clone(), cleanup)
                }
                _ => {
                    let (abi, cleanup) =
                        self.bind_entry_native(entry, &options, inputs, damaged)?;
                    let link = crate::reach::EntryLink {
                        abi,
                        cleanup: cleanup.as_ref().map(|o| crate::reach::Cleanup {
                            identity: o.instance.clone(),
                            key: o.key,
                            object: o.bare(),
                            debug: o.debug_record.as_ref().map(|(_, d)| *d),
                            definitions: o.definitions.clone(),
                        }),
                    };
                    (link, cleanup)
                }
            }
        };
        let cleanup_symbol = cleanup.as_ref().map(|o| o.instance.symbol());
        objects.extend(cleanup);
        let refused = crate::native::link_input::refused_objects(&objects)?;
        if !refused.is_empty() {
            return Ok(Err(refused));
        }
        let place = {
            let instances = reached.require_native(self, entry, &options)?;
            self.place(instances, &reached, &options)?
        };
        let opaque_spawns = if options.recording || options.replay.is_some() {
            reached.unit_opacity(self, entry)?.opaque_spawns
        } else {
            Vec::new()
        };
        let revisions = reached.revisions()?;
        let reach_tripwires = self.reach(&options)?.cloned();
        let foreign = std::mem::take(&mut reached.materialized.foreign);
        let counters = reached.finish();
        if objects.iter().any(|o| o.compiled) {
            let _ = crate::store::commit_all();
        }
        let draft = reached.reach.as_mut().and_then(|reach| reach.draft.take());
        let prior = reached.reach.as_ref().and_then(|r| r.prior.as_ref());
        let same_files = prior.is_some_and(|p| Some(p.head.files) == files);
        let item_refs: Vec<&DefPath> = item_paths.iter().collect();
        let source_rows = self.link_rows(prior, &recorded_items, &item_refs, same_files)?;
        let sources_digest = crate::reach::sources_digest(self, &source_rows)?;
        let staged_reach = {
            let inputs = &reached.native;
            match (reached.reach.as_ref(), &draft, &table) {
                (Some(reach), Some(draft), Some(table)) => {
                    let records = inputs
                        .records
                        .as_ref()
                        .expect("a reach record has its records");
                    let head = crate::reach::Head {
                        sources: sources_digest,
                        files: files.expect("a record is drafted with its reach"),
                        verified: self.root,
                        executable: ContentHash::default(),
                        environment: records.digest,
                        toolchain: inputs.toolchain.image,
                        recipe: inputs.recipe.identity,
                        tools: inputs.toolchain.environment,
                        policy: key(
                            "hirsel.core-entry-policy.v1",
                            &crate::native_entry::policy(&options),
                        )?,
                        address,
                        instance_limit: options.instance_limit as u64,
                    };
                    crate::reach::stage_record(
                        &store,
                        prior,
                        &head,
                        &reach.constants,
                        draft,
                        &table.entries,
                        &table.closures,
                        &link,
                        &source_rows,
                        &foreign,
                    )?
                    .map(|staged| StagedReach {
                        selection: reach.selection,
                        head,
                        staged,
                    })
                }
                _ => None,
            }
        };
        let sources = self.source_map(&source_rows)?;
        drop(draft);
        drop(table);
        drop(foreign);
        drop(source_rows);
        drop(item_refs);
        drop(item_paths);
        drop(recorded_items);
        let ReachedObjects {
            reached,
            native: inputs,
        } = reached;
        drop(reached);
        crate::link_batch::settle_for_link();
        let library_store = inputs.library.as_ref();
        let mut pool = shared
            .0
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        let pool = &mut *pool;
        if !pool
            .stores
            .iter()
            .any(|existing| existing.same_entries(&store))
        {
            pool.stores.push(store);
        }
        if let Some(lib) = library_store
            && !pool
                .stores
                .iter()
                .any(|existing| existing.same_entries(lib))
        {
            pool.stores.push(lib.clone());
        }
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
                    library,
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
        Ok(Ok(StagedObjectBuild {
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
            opaque_spawns,
            address,
            place,
            reach: reach_tripwires,
            sources_digest,
            entry_abi: link.abi,
            entry_cleanup: None,
            staged_reach,
            counters,
        }))
    }
}

pub(in crate::native) fn emit_v4_cleanup(
    entry: &DefPath,
    module: &Module,
    store: &Store,
    env: &[u8],
    options: &NativeOptions,
) -> Result<ObjectProduct, NativeStop> {
    let object_key = environment_key(
        "hirsel.core-entry-cleanup.v4",
        env,
        &crate::body::ir_hash(module, &mut Vec::new())?,
    )?;
    let identity = cleanup_identity(module);
    if let Some((bare, debug, definitions)) = crate::native_object::read_stored(store, object_key)?
    {
        Ok(
            ObjectProduct::stored(identity, object_key, store, bare, debug)
                .with_definitions(definitions),
        )
    } else {
        let mut glue = glue::Stored::new(
            store,
            ContentHash::of_bytes(env),
            options::optimized(options, &identity),
        );
        let object = emit_unit(
            module,
            || module.link_symbols(),
            options,
            object_key,
            &identity,
            &mut glue,
        )
        .map_err(|message| NativeStop::Emit {
            definition: entry.clone(),
            message,
        })?;
        let (bare, debug) = crate::native_object::publish_parts(
            store,
            object_key,
            &object,
            glue.definitions.clone(),
        )?;
        drop(object);
        Ok(
            ObjectProduct::stored_compiled(identity, object_key, store, bare, debug)
                .with_definitions(glue.definitions),
        )
    }
}
