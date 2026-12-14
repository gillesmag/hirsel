use super::*;

pub(crate) trait NativeSteps {
    /// The reached instances' objects in link order, and for a Cranelift
    /// development build whose walk drafted a reach record, their table.
    fn emit_reached(
        &self,
        entry: &DefPath,
        reached: &ReachedObjects<'_>,
        options: &NativeOptions,
    ) -> Result<(Vec<ObjectProduct>, Option<Table>), NativeStop>;

    /// Emit `instances` for `options`, each a hit on its stored object or
    /// compiled and published under its key, with the table `reach`'s draft
    /// gathers; an instance `reach` expanded is read from its prior record.
    fn emit_instances(
        &self,
        instances: &[Identity],
        materialized: &crate::instances::InstanceSet,
        inputs: &NativeInputs,
        reach: Option<&crate::reach::Use>,
        options: &NativeOptions,
    ) -> Result<(Vec<ObjectProduct>, Option<Table>), NativeStop>;

    fn build_once(
        &self,
        entry: &DefPath,
        reached: &mut ReachedObjects<'_>,
        options: &NativeOptions,
        damaged: &BTreeSet<Identity>,
        out_sources: Option<&mut Option<hirsel_core_ir::source::SourceMap>>,
    ) -> Result<Linked, NativeStop>;

    /// The entry's ABI from its declaration part and its body's IR, and its
    /// result cleanup module.
    fn entry_abi(
        &self,
        entry: &DefPath,
        decl: &EntryDecl,
    ) -> Result<Result<(EntryAbi, Option<Module>), String>, NativeStop>;

    /// The entry's ABI and its cleanup object. A Cranelift development build
    /// reads both from the entry record and the cleanup's instance record, and
    /// demands the entry body's IR only on a miss; LLVM keeps the v4 key for
    /// the cleanup object.
    fn bind_entry_native(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
        inputs: &NativeInputs,
        damaged: &BTreeSet<Identity>,
    ) -> Result<(EntryAbi, Option<ObjectProduct>), NativeStop>;
}

impl NativeSteps for CheckProduct {
    fn emit_reached(
        &self,
        entry: &DefPath,
        reached: &ReachedObjects<'_>,
        options: &NativeOptions,
    ) -> Result<(Vec<ObjectProduct>, Option<Table>), NativeStop> {
        let inputs = &reached.native;
        let instances = reached.require_native(self, entry, options)?;
        if matches!(options.backend, Backend::Llvm) && options.codegen.optimized() {
            return Err(NativeStop::Entry(
                "an optimised LLVM build is assembled from its recipe over the release std".into(),
            ));
        }
        self.emit_instances(
            instances,
            &reached.materialized,
            inputs,
            reached.reach.as_ref(),
            options,
        )
    }

    fn emit_instances(
        &self,
        instances: &[Identity],
        materialized: &crate::instances::InstanceSet,
        inputs: &NativeInputs,
        reach: Option<&crate::reach::Use>,
        options: &NativeOptions,
    ) -> Result<(Vec<ObjectProduct>, Option<Table>), NativeStop> {
        if !options.backend.supports_target(&options.target) {
            return Err(NativeStop::Entry(format!(
                "{:?} engine does not support target {}",
                options.backend, options.target
            )));
        }
        let store = Store::cas(&options.cas)?;
        if matches!(options.backend, Backend::Llvm) && options.codegen.optimized() {
            return Err(NativeStop::Entry(
                "an optimised LLVM build is assembled from its recipe over the release std".into(),
            ));
        }
        let mut objects = Vec::new();
        let names = materialized.symbol_names();
        if let Some(records) = &inputs.records {
            let prior = reach.and_then(|r| r.prior.as_ref());
            let mut table = reach
                .filter(|_| options.output_kind != OutputKind::Module)
                .and_then(|r| r.draft.as_ref())
                .map(|_| Table::default());
            // A hit's instances are its record's, in order.
            let hit = reach.is_some_and(|r| r.hit);
            let mut expansions = materialized.expansions(instances);
            let expanded: Vec<Option<u32>> = (0..instances.len())
                .map(|k| expansions.next().flatten().or(hit.then_some(k as u32)))
                .collect();
            // The instances with neither a prior nor a stored record compile in
            // worker batches on the jobs pool; their products join in order.
            let misses: Vec<&Identity> = instances
                .iter()
                .zip(&expanded)
                .filter(|(instance, expanded)| {
                    expanded.is_none() && !materialized.hits.contains_key(*instance)
                })
                .map(|(instance, _)| instance)
                .collect();
            let mut emitted =
                self.emit_record_misses(&misses, materialized, records, &names, options)?;
            for (k, instance) in instances.iter().enumerate() {
                if let Some(i) = expanded[k] {
                    let prior = prior.expect("an expanded instance has its record");
                    let e = prior.entry(i as usize);
                    objects.push(
                        ObjectProduct::stored(
                            instance.clone(),
                            records.key(instance, e.own)?,
                            records.store(e.location),
                            e.object,
                            e.debug,
                        )
                        .with_definitions(e.definitions.clone()),
                    );
                    if let Some(table) = &mut table {
                        table.push(
                            instances,
                            &materialized.foreign,
                            instance,
                            e.own,
                            e.body,
                            &e.pass,
                            e.location,
                            e.object,
                            e.debug,
                            &e.definitions,
                            e.children
                                .iter()
                                .map(|&c| (Some(c), &prior.entry(c as usize).identity)),
                            &e.slots,
                            &e.signatures,
                            &e.adapters,
                            e.described
                                .iter()
                                .map(|&c| (Some(c), &prior.entry(c as usize).identity)),
                            prior.items(e).cloned().collect(),
                            prior.closures_of(e),
                        );
                    }
                    continue;
                }
                let (object_key, location) = materialized.keys[instance];
                let store = records.store(location);
                if let Some(record) = materialized.hits.get(instance) {
                    objects.push(
                        ObjectProduct::stored(
                            instance.clone(),
                            object_key,
                            store,
                            record.object,
                            record.debug,
                        )
                        .with_definitions(record.definitions.clone()),
                    );
                    if let Some(table) = &mut table {
                        table.push(
                            instances,
                            &materialized.foreign,
                            instance,
                            record.own,
                            record.body,
                            &record.pass,
                            location,
                            record.object,
                            record.debug,
                            &record.definitions,
                            record.children.iter().map(|c| (None, c)),
                            &record.slots,
                            &record.signatures,
                            &record.adapters,
                            record.described.iter().map(|c| (None, c)),
                            record.items.clone(),
                            &record.closures,
                        );
                    }
                    continue;
                }
                let (bare, debug, definitions, items) =
                    emitted.next().expect("every miss was emitted");
                let materialized_body = materialized.get(instance);
                let fields = &materialized.fields[instance];
                if let Some(table) = &mut table {
                    table.push(
                        instances,
                        &materialized.foreign,
                        instance,
                        fields.own,
                        materialized_body.body,
                        &materialized_body.pass,
                        location,
                        bare,
                        debug,
                        &definitions,
                        fields.children.iter().map(|c| (None, c)),
                        &materialized_body.slots,
                        &materialized_body.signatures,
                        &materialized_body.adapters,
                        materialized_body.described.iter().map(|c| (None, c)),
                        items,
                        &fields.closures,
                    );
                }
                objects.push(
                    ObjectProduct::stored_compiled(
                        instance.clone(),
                        object_key,
                        store,
                        bare,
                        debug,
                    )
                    .with_definitions(definitions),
                );
            }
            return Ok((objects, table));
        }
        // LLVM development: the v4 key, the environment, the instance, its
        // body key and its module's hash.
        let env = environment(options, inputs.toolchain.runtime)?;
        let target = hirsel_core_layout::Target::from_triple(&options.target)
            .expect("supported target")
            .into();
        let reach = self.reach(options)?;
        let empty = hirsel_core_ir::extent::ViewImports::new();
        let objects = staged::emit_v4_instances(
            instances,
            materialized,
            inputs,
            &store,
            &env,
            &names,
            options,
            reach,
            |_, instance| {
                !self.definitions.contains_key(&instance.definition)
                    && !hirsel_core_front::is_glue(&instance.definition)
            },
            None,
            |_, body, module| {
                if body
                    .product
                    .as_ref()
                    .is_some_and(|product| !product.imports_views)
                {
                    return Ok(Cow::Borrowed(&empty));
                }
                self.view_imports(module, target, options.instances())
                    .map(|views| Cow::Owned(views.imports))
                    .map_err(NativeStop::Instances)
            },
        )?;
        Ok((objects, None))
    }

    fn build_once(
        &self,
        entry: &DefPath,
        reached: &mut ReachedObjects<'_>,
        options: &NativeOptions,
        damaged: &BTreeSet<Identity>,
        out_sources: Option<&mut Option<hirsel_core_ir::source::SourceMap>>,
    ) -> Result<Linked, NativeStop> {
        let (link_archives, foreign_modules, address, files, recorded_items, item_paths) = {
            let inputs = &reached.native;
            let (link_archives, foreign_modules) =
                self.preflight_foreign_link(reached, entry, options, inputs)?;
            let instances = reached.require_native(self, entry, options)?;
            let address = reached.address(entry)?;
            let reach = reached.reach.as_ref();
            let prior = reach.and_then(|r| r.prior.as_ref());
            // The items of instances expanded from the record, by its path
            // indices, and those of the rest.
            let mut recorded_items: Vec<u32> = Vec::new();
            let mut seen_items = rustc_hash::FxHashSet::default();
            let mut item_paths: Vec<DefPath> = Vec::new();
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
        let (mut objects, table) = self.emit_reached(entry, reached, options)?;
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
                    let (abi, cleanup) = self.bind_entry_native(entry, options, inputs, damaged)?;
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
        objects.extend(cleanup);
        let place = {
            let instances = reached.require_native(self, entry, options)?;
            self.place(instances, reached, options)?
        };
        let opaque_spawns = if options.recording || options.replay.is_some() {
            reached.unit_opacity(self, entry)?.opaque_spawns
        } else {
            Vec::new()
        };
        let revisions = reached.revisions();
        let foreign = std::mem::take(&mut reached.materialized.foreign);
        // Release materialized instance bodies, drafted reach tables and pending
        // pack buffers before linking loads object bytes into memory.
        let counters = reached.finish();
        let _ = crate::store::commit_all();
        crate::working_sets::finish_materialisation();
        let draft = reached.reach.as_mut().and_then(|reach| reach.draft.take());
        let item_refs: Vec<&DefPath> = item_paths.iter().collect();
        let (same_files, source_rows, sources, staged_reach) = {
            let inputs = &reached.native;
            let reach = reached.reach.as_ref();
            let prior = reach.and_then(|r| r.prior.as_ref());
            let hit = reach.is_some_and(|r| r.hit);
            // A hit's items are its record's: with the same request files they
            // have the record's sources, and the rows are built only for a link.
            let same_files = prior.is_some_and(|p| Some(p.head.files) == files);
            let recorded = prior.filter(|_| hit && same_files).map(|p| p.head.sources);
            let source_rows = match recorded {
                Some(_) => None,
                None => Some(self.link_rows(prior, &recorded_items, &item_refs, same_files)?),
            };
            let sources = match (&source_rows, recorded) {
                (Some(rows), _) => crate::reach::sources_digest(self, rows)?,
                (None, Some(sources)) => sources,
                (None, None) => unreachable!("rows are built without a recorded digest"),
            };
            let staged_reach = match (reach, &draft, &table) {
                (Some(reach), Some(draft), Some(table)) => {
                    let records = inputs
                        .records
                        .as_ref()
                        .expect("a reach record has its records");
                    let head = crate::reach::Head {
                        sources,
                        files: files.expect("a record is drafted with its reach"),
                        verified: self.root,
                        executable: ContentHash::default(),
                        environment: records.digest,
                        toolchain: inputs.toolchain.image,
                        recipe: inputs.recipe.identity,
                        tools: inputs.toolchain.environment,
                        policy: key(
                            "hirsel.core-entry-policy.v1",
                            &crate::native_entry::policy(options),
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
                        source_rows.as_deref().unwrap_or_default(),
                        &foreign,
                    )?
                }
                _ => None,
            };
            (same_files, source_rows, sources, staged_reach)
        };
        drop(draft);
        drop(table);
        drop(foreign);
        crate::link_batch::settle_for_link();
        let inputs = &reached.native;
        let instances = reached.require_native(self, entry, options)?;
        let reach = reached.reach.as_ref();
        let prior = reach.and_then(|r| r.prior.as_ref());
        let rows = || self.link_rows(prior, &recorded_items, &item_refs, same_files);
        // The record is published once the executable is stored: a walk's
        // pre-encoded draft, or a hit's sections under its current head.
        let record = |executable: ContentHash| -> io::Result<u64> {
            let Some(reach) = reach else {
                return Ok(0);
            };
            let content = match staged_reach {
                Some(bytes) => crate::reach::Content::Staged(bytes),
                None if reach.hit => crate::reach::Content::Held {
                    places: source_rows.as_deref(),
                },
                None => return Ok(0),
            };
            let records = inputs
                .records
                .as_ref()
                .expect("a reach record has its records");
            let head = crate::reach::Head {
                sources,
                files: files.expect("a record is drafted with its reach"),
                verified: self.root,
                executable,
                environment: records.digest,
                toolchain: inputs.toolchain.image,
                recipe: inputs.recipe.identity,
                tools: inputs.toolchain.environment,
                policy: key(
                    "hirsel.core-entry-policy.v1",
                    &crate::native_entry::policy(options),
                )?,
                address,
                instance_limit: options.instance_limit as u64,
            };
            Ok(crate::reach::publish(&store, reach.selection, prior, &head, content)? as u64)
        };
        let launch = crate::native_entry::reached_launch_plan(
            &entry.to_string(),
            &link.abi.parameters,
            options,
            instances,
        )?;
        let entry_plan = crate::native_entry::Plan::new(
            Identity::plain(entry.clone()).symbol(),
            entry.to_string(),
            &link.abi,
            link.cleanup.as_ref().map(|c| c.identity.symbol()),
            false,
            &launch,
            options,
        )?
        .with_place(place, options)?
        .with_store_teardown(options.store_teardown, instances.iter())
        .with_reach(self.reach(options)?.map(|sites| &**sites))
        .with_foreign(foreign_modules.values(), Some(&link_archives))
        .with_opaque_spawns(&opaque_spawns);
        let module_exports: Vec<&crate::PackExportDecl> =
            if options.output_kind == OutputKind::Module {
                options
                    .module_exports
                    .iter()
                    .map(|path| {
                        self.pack_exports.get(path).ok_or_else(|| {
                            NativeStop::Entry(format!("missing checked module export {path:?}"))
                        })
                    })
                    .collect::<Result<_, _>>()?
            } else {
                vec![]
            };
        let link = source_link(&link_archives, inputs, options)?;
        if let Some(slot) = out_sources {
            let map = match &source_rows {
                Some(rows) => self.source_map(rows)?,
                None => self.source_map(&rows()?)?,
            };
            *slot = Some(map);
        }
        link_objects(
            &entry_plan,
            &module_exports,
            objects,
            &link_archives,
            inputs.library.as_ref(),
            options,
            sources,
            || {
                let map = match &source_rows {
                    Some(rows) => self.source_map(rows),
                    None => self.source_map(&rows()?),
                };
                Ok((recipe_build::binding::Sources::Ready(Arc::new(map?)), None))
            },
            inputs.toolchain.image,
            link,
            false,
            counters,
            record,
            address,
            || revisions,
            None,
        )
    }

    fn entry_abi(
        &self,
        entry: &DefPath,
        decl: &EntryDecl,
    ) -> Result<Result<(EntryAbi, Option<Module>), String>, NativeStop> {
        let product = match self.demand_body(entry) {
            Ok(product) => product,
            Err(_) => return Ok(Err("entry has no checked body product".into())),
        };
        let module = product.ir()?;
        Ok(entry_abi(decl, entry, &product, module))
    }

    fn bind_entry_native(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
        inputs: &NativeInputs,
        damaged: &BTreeSet<Identity>,
    ) -> Result<(EntryAbi, Option<ObjectProduct>), NativeStop> {
        let decl = self.entry_decl(entry)?;
        let store = Store::cas(&options.cas)?;
        let Some(records) = &inputs.records else {
            let (abi, cleanup) = self.entry_abi(entry, decl)?.map_err(NativeStop::Entry)?;
            let Some(module) = cleanup else {
                return Ok((abi, None));
            };
            let env = environment(options, inputs.toolchain.runtime)?;
            let object = staged::emit_v4_cleanup(entry, &module, &store, &env, options)?;
            return Ok((abi, Some(object)));
        };
        let Ok(product) = self.demand_body(entry) else {
            return Err(NativeStop::Entry(
                "entry has no checked body product".into(),
            ));
        };
        let own = product.record;
        // The entry record is keyed by the environment, the entry's identity,
        // its body record's address, the link-plan policy and the declaration
        // part. The address commits to the entry module, so to the closures of
        // the `Result` and `Exit` rows the ABI is read from.
        let entry_key = environment_key(
            "hirsel.core-entry.v1",
            &records.env,
            &(
                Identity::plain(entry.clone()),
                own,
                crate::native_entry::policy(options),
                decl,
            ),
        )?;
        let mut computed = None;
        let record = match entry_record(&store, entry_key)? {
            Some(record) => record,
            None => {
                let bound = self.entry_abi(entry, decl)?;
                let record = EntryRecord {
                    schema: ENTRY_SCHEMA,
                    abi: bound
                        .as_ref()
                        .map(|(abi, _)| abi.clone())
                        .map_err(Clone::clone),
                    cleanup: bound
                        .as_ref()
                        .ok()
                        .and_then(|(_, m)| m.as_ref())
                        .map(cleanup_identity),
                };
                store.put_keyed(entry_key, &encode(&record)?)?;
                computed = bound.ok().and_then(|(_, m)| m);
                record
            }
        };
        let abi = record.abi.map_err(NativeStop::Entry)?;
        let Some(identity) = record.cleanup else {
            return Ok((abi, None));
        };
        // The cleanup is a function of the entry module: its key takes the
        // entry body's address as its `own`.
        let object_key = records.key(&identity, Some(own))?;
        let hit = match damaged.contains(&identity) {
            true => None,
            false => crate::native_object::load_instance(&store, object_key)?.filter(|r| {
                r.identity == identity && r.own == Some(own) && r.env == records.digest
            }),
        };
        if let Some(record) = hit {
            return Ok((
                abi,
                Some(
                    ObjectProduct::stored(
                        identity,
                        object_key,
                        &store,
                        record.object,
                        record.debug,
                    )
                    .with_definitions(record.definitions),
                ),
            ));
        }
        let module = match computed {
            Some(module) => module,
            None => self
                .entry_abi(entry, decl)?
                .map_err(NativeStop::Entry)?
                .1
                .ok_or_else(|| NativeStop::Entry("entry cleanup is unavailable".into()))?,
        };
        let mut glue = glue::Stored::new(
            &store,
            records.digest,
            options::optimized(options, &identity),
        );
        let object = emit_unit(
            &module,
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
        let code = hirsel_core_ir::normal::encode(&module, hirsel_core_ir::FuncId(0));
        let record = crate::native_object::Instance {
            schema: crate::native_object::INSTANCE_SCHEMA,
            identity: identity.clone(),
            own: Some(own),
            body: code.hash(),
            pass: Arc::new(crate::pass_facts::PassFacts::of(&module)),
            env: records.digest,
            object: Default::default(),
            debug: None,
            definitions: glue.definitions.clone(),
            children: vec![],
            slots: code
                .slots
                .iter()
                .map(|slot| slot.identity(&module))
                .collect(),
            signatures: Default::default(),
            adapters: vec![],
            described: code.described,
            items: module.items.clone(),
            closures: vec![],
        };
        let (bare, debug) =
            crate::native_object::publish_instance(&store, object_key, &object, record)?;
        Ok((
            abi,
            Some(
                ObjectProduct::held((identity, object_key), &store, bare, object, debug, true)
                    .with_definitions(glue.definitions),
            ),
        ))
    }
}
