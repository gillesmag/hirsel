//! One instance's walk step: prepared on a worker against a frozen set and
//! resolver, then merged into the set in identity order.
use super::*;
use crate::instance_walk::Reads;

/// The instance walk's state: the closures its instances' arguments name and
/// the set it fills. Instances read it while a level is prepared and the
/// level's merges, serial in identity order, write it.
pub(crate) struct Walk<'s> {
    pub resolver: Resolver,
    pub instances: &'s mut InstanceSet,
    pub recipe_prior: Option<&'s RecipeWalk>,
}
/// What one instance's walk found, merged into the set by [`InstanceSet::merge`].
pub(crate) enum Stepped {
    /// A foreign instance the set summarises, and the functions its imports
    /// may bind (FFI-11).
    Foreign {
        children: Vec<Identity>,
    },
    /// An unchanged instance: its table entry, by M2 rule 1.
    Table {
        entry: u32,
        closures: Vec<Arc<hirsel_core_ir::Closure>>,
        children: Vec<Identity>,
    },
    /// An unchanged recipe instance: its summary entry in `recipe_prior`.
    RecipeTable {
        entry: u32,
        target_inputs: bool,
    },
    /// An instance walked over instance records: its key and store, its
    /// record on a hit, and its body unless the hit is all the set keeps.
    Record {
        key: (ContentHash, Location),
        hit: Option<Arc<crate::native_object::Instance>>,
        made: Option<Box<Made>>,
    },
    Made(Box<Made>),
}
/// A materialised instance, to be added to the set.
pub(crate) struct Made {
    own: Option<ContentHash>,
    imports: hirsel_core_ir::extent::ViewImports,
    target_inputs: bool,
    /// Whether the set keeps the instance's record fields.
    fields: bool,
    /// Every closure a child's arguments name.
    closures: Vec<Arc<hirsel_core_ir::Closure>>,
    /// The instances it reaches, sorted and deduplicated.
    children: Vec<Identity>,
    body: InstanceBody,
}
impl InstanceSet {
    /// Add what `key`'s walk found; the instances it reaches.
    pub(crate) fn merge(
        &mut self,
        resolver: &mut Resolver,
        key: &Identity,
        stepped: Stepped,
    ) -> Reads {
        Reads::Fresh(match stepped {
            Stepped::Foreign { children } => {
                self.foreign.insert(key.clone());
                children
            }
            Stepped::Table {
                entry,
                closures,
                children,
            } => {
                resolver.add_closures(&closures);
                self.table.insert(key.clone(), entry);
                children
            }
            Stepped::RecipeTable {
                entry,
                target_inputs,
            } => {
                self.target_inputs |= target_inputs;
                self.recipe_table
                    .insert(entry, self.recipe_prior.as_ref().unwrap().len());
                return Reads::Retained(entry);
            }
            Stepped::Record { key: at, hit, made } => {
                self.keys.insert(key.clone(), at);
                let mut pending = Vec::new();
                if let Some(record) = hit {
                    resolver.add_closures(&record.closures);
                    pending = record.children.clone();
                    self.hits.insert(key.clone(), record);
                }
                match made {
                    Some(made) => self.add_made(resolver, key, *made),
                    None => pending,
                }
            }
            Stepped::Made(made) => self.add_made(resolver, key, *made),
        })
    }
    fn add_made(&mut self, resolver: &mut Resolver, key: &Identity, made: Made) -> Vec<Identity> {
        let Made {
            own,
            imports,
            target_inputs,
            fields,
            closures,
            children,
            body,
        } = made;
        if !imports.is_empty() {
            self.view_imports.insert(key.clone(), imports);
        }
        self.target_inputs |= target_inputs;
        if fields {
            let mut shared = std::collections::BTreeMap::new();
            for closure in &closures {
                shared
                    .entry(closure.hash)
                    .or_insert_with(|| Arc::clone(resolver.intern(closure)));
            }
            self.fields.insert(
                key.clone(),
                Fields {
                    own,
                    children: children.clone(),
                    closures: shared.into_values().collect(),
                },
            );
        } else {
            resolver.add_closures(&closures);
        }
        let row = self.bodies.len();
        self.rows.insert(key.clone(), row);
        self.bodies.push(body);
        children
    }
}
impl CheckProduct {
    /// Walk one instance into `instances` on the calling thread; the instances
    /// it reaches.
    pub(crate) fn instance_step(
        &self,
        key: &Identity,
        limit: InstanceLimit,
        instances: &mut InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        resolver: &mut Resolver,
    ) -> Result<Vec<Identity>, InstanceStop> {
        let stepped =
            self.instance_prepare(key, limit, instances, records, None, resolver, &|_, _| {})?;
        let Reads::Fresh(children) = instances.merge(resolver, key, stepped) else {
            unreachable!("a single instance has no prior recipe walk")
        };
        Ok(children)
    }
    /// Walk one instance: its record on a hit, else its materialised body
    /// (both when the set materialises hits). It reads `instances`' settings
    /// and `resolver`, and changes neither; [`InstanceSet::merge`] adds it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn instance_prepare(
        &self,
        key: &Identity,
        limit: InstanceLimit,
        instances: &InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        recipe_prior: Option<&RecipeWalk>,
        resolver: &Resolver,
        observe: &(dyn Fn(&Identity, &'static str) + Sync),
    ) -> Result<Stepped, InstanceStop> {
        {
            observe(key, "start");
            self.check_columns_instance(&key.definition)?;
            if self.is_foreign(&key.definition) {
                if instances.summarize_foreign {
                    return Ok(Stepped::Foreign {
                        children: self.contained_targets(&key.definition),
                    });
                }
                return Err(InstanceStop::Incomplete {
                    definition: key.definition.clone(),
                    message: "foreign code requires a native build".into(),
                });
            }
            if let Some((_, expand)) = records
                && let Some(i) = expand.entry(key)
            {
                // An unchanged instance: its table entry, by M2 rule 1.
                let prior = expand.prior.unwrap();
                let entry = prior.entry(i);
                observe(key, "table");
                return Ok(Stepped::Table {
                    entry: i as u32,
                    closures: prior.closures_of(entry).cloned().collect(),
                    children: entry
                        .children
                        .iter()
                        .map(|&c| &prior.entry(c as usize).identity)
                        .chain(
                            entry
                                .slots
                                .iter()
                                .filter(|slot| self.is_foreign(&slot.definition)),
                        )
                        .cloned()
                        .collect(),
                });
            }
            let input = |message: String| InstanceStop::Input {
                definition: key.definition.clone(),
                message,
            };
            let placement = self.placement_adapter(key)?;
            let glue = hirsel_core_front::is_glue(&key.definition);
            // Glue and placement adapters have no separate source definition.
            let product = if glue || placement.is_some() {
                None
            } else {
                let installed = self
                    .image
                    .as_ref()
                    .map(|i| i.has_body(&key.definition))
                    .transpose()
                    .map_err(|e| input(e.to_string()))?
                    .unwrap_or(false);
                if !self.definitions.contains_key(&key.definition) && !installed {
                    if let Some(message) = self
                        .body_source_stop(&key.definition)
                        .map_err(|e| input(e.to_string()))?
                    {
                        return Err(input(message));
                    }
                    if let Some(header) = self.headers.get(&key.definition) {
                        let site = self
                            .render_site(&header.site)
                            .map_err(|e| input(e.to_string()))?;
                        let reason = self.missing_body_reason(&key.definition);
                        return Err(input(format!("{site}: body is unavailable. {reason}")));
                    }
                    let path = &key.definition.0;
                    if let Some(module) = self.index.module_at(&path.package, &path.modules) {
                        if let Some(refusal) = self
                            .diagnostics
                            .iter()
                            .find(|r| r.primary.module == module && r.primary.item == u32::MAX)
                        {
                            let message = self
                                .render_refusal(refusal)
                                .map_err(|e| input(e.to_string()))?;
                            return Err(input(message));
                        }
                        if let Some(file) = self.files.iter().find(|file| file.module == module) {
                            let site = self
                                .render_site(&Site {
                                    module,
                                    source: Some(file.file),
                                    item: u32::MAX,
                                    span: Default::default(),
                                })
                                .map_err(|e| input(e.to_string()))?;
                            return Err(input(format!(
                                "{site}: body is unavailable. This module has no declaration named `{}`. Check the entry path",
                                path.name
                            )));
                        }
                    }
                    return Err(InstanceStop::OutsideReached(key.definition.clone()));
                }
                let product = self
                    .demand_body(&key.definition)
                    .map_err(|e| input(e.to_string()))?;
                let message = if let Some(refusal) = product.check.refusals.first() {
                    Some(format!("{}: {}", refusal.rule, refusal.message))
                } else if let Some(gap) = product.incomplete.first() {
                    Some(gap.message.clone())
                } else if product.check.function.is_none() {
                    Some(
                        self.body_source_stop(&key.definition)
                            .map_err(|e| input(e.to_string()))?
                            .unwrap_or_else(|| "body has no complete native product".to_owned()),
                    )
                } else {
                    None
                };
                if let Some(message) = message {
                    return Err(InstanceStop::Incomplete {
                        definition: key.definition.clone(),
                        message,
                    });
                }
                Some(product)
            };
            let target = instances
                .target
                .unwrap_or_else(|| crate::reachability::default_target().into());
            // The values of the constants the body reads, on this target: a
            // changed value changes the instance's record, its memo and its group.
            let values = self.instance_constants(key, product.as_deref(), target)?;
            let own = product
                .as_ref()
                .map(|p| crate::comptime::own_with_values(p.record, &values))
                .or_else(|| placement.map(crate::PackExportDecl::adapter_hash));
            let verifier = if instances.teardown_constructor.as_ref() == Some(&key.definition) {
                self.store_teardown_def()
            } else {
                None
            };
            let own = if verifier.is_some() {
                own.map(|hash| {
                    ContentHash::of_parts("hirsel.test-db-constructor.v1", [hash.0.as_slice()])
                })
            } else {
                own
            };
            let memo_key =
                (own != Some(ContentHash::default())).then(|| (key.clone(), own, target));
            let share = memo_key.as_ref();
            let make = || -> Result<Materialised, InstanceStop> {
                let owned_args: Vec<Arc<hirsel_core_ir::Closure>> = key
                    .closures
                    .iter()
                    .map(|&hash| {
                        resolver
                            .get(hash)
                            .cloned()
                            .or_else(|| recipe_prior.and_then(|prior| prior.closures.decode(hash)))
                            .ok_or_else(|| {
                                input(format!(
                                    "no closure {} reached this instance",
                                    hirsel_core_ir::symbol(hash)
                                ))
                            })
                    })
                    .collect::<Result<_, _>>()?;
                let arguments: Vec<&hirsel_core_ir::Closure> =
                    owned_args.iter().map(|c| &**c).collect();
                // A resident compiler retains both code and its representation.
                crate::working_sets::MATERIALISED.get_or(memo_key.clone(), || {
                    materialise(
                        key,
                        product.as_deref(),
                        placement,
                        &arguments,
                        observe,
                        verifier.clone(),
                        target,
                        &values,
                    )
                })
            };
            // Unrelated record hits need no specialization. Only an imported
            // scoped result can make this object's ABI depend on another body.
            let has_imports = if records.is_some() {
                if let Some(decl) = placement {
                    view_results::has_imports(&decl.module)
                } else if let Some(p) = &product {
                    p.imports_views
                } else {
                    false
                }
            } else {
                false
            };
            let mut prepared = None;
            let mut views = Views::default();
            if has_imports {
                // Known view imports need no materialisation before the record.
                views = self.shared.views(share, || {
                    let made = make()?;
                    let module = made.module.as_ref().expect("materialized module");
                    let views = self.view_imports(
                        &module.transient(&made.code, &made.values),
                        target,
                        limit,
                    );
                    prepared = Some(made);
                    views
                })?;
            }
            let own = if views.reads.is_empty() {
                own
            } else {
                Some(ContentHash::of_parts(
                    "hirsel.view-instance.v1",
                    [encode(&(own, &views.reads, &views.imports))
                        .map_err(|e| input(e.to_string()))?
                        .as_slice()],
                ))
            };
            let finish =
                |prepared: Option<Materialised>, views: Views| -> Result<Made, InstanceStop> {
                    let Materialised {
                        module,
                        function,
                        closures: child_closures,
                        externals,
                        body,
                        code,
                        slots,
                        signatures,
                        adapters,
                        described,
                        pass,
                        selected_target,
                        unsupported,
                        values,
                    } = self.shared.instance(share, || match prepared {
                        Some(made) => Ok(made),
                        None => make(),
                    })?;
                    let pass = if views.reads.is_empty() {
                        pass
                    } else {
                        let mut pass = pass;
                        Arc::make_mut(&mut pass).view_reads = views.reads;
                        pass
                    };
                    if let Some(why) = unsupported {
                        let stop = crate::unsupported_reach::Unsupported {
                            why,
                            target,
                            chain: Vec::new(),
                        };
                        return Err(InstanceStop::Unsupported(Box::new(stop)));
                    }
                    let target_inputs = selected_target || values.is_some();
                    let fields = records.is_some();
                    let closures = {
                        let mut out = Vec::new();
                        for closure in child_closures.iter() {
                            if let Some(existing) = resolver.get(closure.hash) {
                                if fields {
                                    out.push(Arc::clone(existing));
                                }
                            } else {
                                out.push(self.shared.intern_closure(Arc::clone(closure)));
                            }
                        }
                        out
                    };
                    let pending = externals
                        .iter()
                        .map(|(_, identity)| identity.clone())
                        .collect::<BTreeSet<_>>();
                    let from_image =
                        product.is_some() && !self.definitions.contains_key(&key.definition);
                    let has_computed = product
                        .as_ref()
                        .is_some_and(|p| !p.check.computed.is_empty());
                    let body = InstanceBody {
                        product: product.clone(),
                        pass,
                        module,
                        function,
                        body,
                        code,
                        slots,
                        signatures,
                        adapters,
                        described,
                        externals,
                        values,
                        own,
                        from_image,
                        has_computed,
                        is_placement: placement.is_some(),
                        target_inputs,
                    };
                    observe(key, "dependencies");
                    Ok(Made {
                        own,
                        imports: views.imports,
                        target_inputs,
                        fields,
                        closures,
                        children: pending.into_iter().collect(),
                        body,
                    })
                };
            if let Some((records, expand)) = records {
                let location = if glue
                    || placement.is_some()
                    || self.definitions.contains_key(&key.definition)
                {
                    Location::Request
                } else {
                    Location::Library
                };
                let instance_key = records.key(key, own).map_err(|e| input(e.to_string()))?;
                let hit = match expand.damaged.contains(key) {
                    true => None,
                    false => (records.load(location, instance_key))
                        .map_err(|e| input(e.to_string()))?
                        .filter(|r| r.identity == *key && r.own == own && r.env == records.digest),
                };
                if hit.is_some() {
                    observe(key, "hit");
                }
                let made = match hit.is_some() && !instances.materialize_hits {
                    true => None,
                    false => Some(Box::new(finish(prepared, views)?)),
                };
                return Ok(Stepped::Record {
                    key: (instance_key, location),
                    hit,
                    made,
                });
            }
            Ok(Stepped::Made(Box::new(finish(prepared, views)?)))
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn instances_observed_recipe(
        &self,
        roots: impl IntoIterator<Item = Identity>,
        limit: InstanceLimit,
        instances: &mut InstanceSet,
        records: Option<(&Records, Expand<'_>)>,
        recipe_prior: Option<&Arc<RecipeWalk>>,
        capture_recipe_walk: bool,
        store_teardown: bool,
        jobs: usize,
        observe: &(dyn Fn(&Identity, &'static str) + Sync),
    ) -> (Result<Vec<Identity>, InstanceStop>, Option<Arc<RecipeWalk>>) {
        instances.teardown_constructor = store_teardown
            .then(|| DefPath::from_full(hirsel_core_ir::law::STORE_EMPTY_DB).unwrap());
        instances.recipe_prior = recipe_prior.cloned();
        let mut walk = Walk {
            resolver: Resolver::default(),
            instances,
            recipe_prior: recipe_prior.map(Arc::as_ref),
        };
        let reuse = |walk: &Walk<'_>, key: &Identity, row: u32| {
            let instances = &*walk.instances;
            let prior = walk
                .recipe_prior
                .expect("a retained row belongs to a prior walk");
            if records.is_some() || self.is_foreign(&key.definition) {
                return Ok(None);
            }
            self.check_columns_instance(&key.definition)?;
            let target = instances
                .target
                .unwrap_or_else(|| crate::reachability::default_target().into());
            let entry = prior.entry(row as usize);
            if !self.recipe_entry_valid(key, entry, prior, instances, target)? {
                return Ok(None);
            }
            observe(key, "start");
            observe(key, "recipe-table");
            Ok(Some(Stepped::RecipeTable {
                entry: row,
                target_inputs: entry.target_inputs,
            }))
        };
        let prepare = |walk: &Walk<'_>, key: &Identity| {
            self.instance_prepare(
                key,
                limit,
                walk.instances,
                records,
                walk.recipe_prior,
                &walk.resolver,
                observe,
            )
        };
        let merge = |walk: &mut Walk<'_>, key: &Identity, stepped| {
            Ok(walk.instances.merge(&mut walk.resolver, key, stepped))
        };
        let result = crate::instance_walk::walk(
            roots,
            limit,
            jobs,
            &mut walk,
            recipe_prior.map(Arc::as_ref),
            reuse,
            prepare,
            merge,
        );
        let (result, next_walk) = match result {
            Ok(mut reached) => {
                if !walk.instances.foreign.is_empty() {
                    reached.retain(|identity| !walk.instances.foreign.contains(identity));
                }
                let next_walk = capture_recipe_walk.then(|| {
                    let verifier = store_teardown.then(|| self.store_teardown_def()).flatten();
                    RecipeWalk::build(
                        self.image.as_ref().map(|i| i.identity),
                        store_teardown,
                        verifier,
                        &reached,
                        walk.instances,
                        recipe_prior,
                        &walk.resolver,
                    )
                });
                (Ok(reached), next_walk)
            }
            Err(stop) => (Err(stop), None),
        };
        drop(walk);
        self.shared.prune();
        (result, next_walk)
    }
}
