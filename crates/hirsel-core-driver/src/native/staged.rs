//! Staged development object builds: collect every checked input before
//! dropping `CheckProduct`, then emit LLVM development objects and link
//! without keeping the checked product or decoded modules in memory.
use super::*;
use crate::tool_inputs::system::source_link;
use hirsel_core_ir::extent::ViewImports;
use hirsel_core_ir::source::SourceMap;
use std::borrow::Cow;

/// The instance bodies and source files a request's staged object builds
/// share. A package's tests reach mostly the same instances, so each body and
/// file is kept once however many tests are staged, and a staged build holds
/// only its rows into them (release-memory.md, "Many-test requests").
#[derive(Clone, Default)]
pub struct StagedObjects(Arc<std::sync::RwLock<SharedRows>>);

#[derive(Default)]
struct SharedRows {
    /// Every staged body, materialised once by identity.
    materialized: crate::instances::InstanceSet,
    /// By row of `materialized`: its identity, whether the package image
    /// owns its definition, and its published definition's key.
    identities: Vec<Identity>,
    library: Vec<bool>,
    keys: Vec<Option<DefinitionKey>>,
    /// Source files by path and digest.
    files: Vec<hirsel_core_ir::source::SourceFile>,
    file_rows: BTreeMap<(String, ContentHash), u32>,
}

/// A staged build's source map, its files by row of [`SharedRows::files`].
struct StagedSources {
    files: Vec<u32>,
    items: BTreeMap<DefPath, hirsel_core_ir::source::ItemSource>,
    points: BTreeMap<String, Vec<(u32, u32)>>,
}

/// A development object build staged from its compact reach so the caller can
/// drop `CheckProduct` before lowering and linking with LLVM.
pub struct StagedObjectBuild {
    shared: StagedObjects,
    /// The instances to emit, by row of the shared bodies.
    rows: Vec<u32>,
    revisions: BTreeMap<Identity, ContentHash>,
    sources: StagedSources,
    entry: DefPath,
    options: NativeOptions,
    inputs: NativeInputs,
    link_archives: crate::foreign_archive::LinkArchives,
    foreign_modules: BTreeMap<String, hirsel_core_ir::release_recipe::ForeignLeaf>,
    address: ContentHash,
    place: (bool, Option<crate::native_entry::Activation>),
    reach: Option<Arc<hirsel_core_ir::law::Tripwires>>,
    sources_digest: ContentHash,
    entry_abi: EntryAbi,
    entry_cleanup: Option<Module>,
    counters: crate::reach::ReachCounters,
}

impl StagedObjectBuild {
    pub fn build(self) -> Result<BuildProduct, NativeStop> {
        self.build_with_options().map(|(built, _)| built)
    }

    pub fn build_with_options(mut self) -> Result<(BuildProduct, NativeOptions), NativeStop> {
        if !self.options.backend.supports_target(&self.options.target) {
            return Err(NativeStop::Entry(format!(
                "{:?} engine does not support target {}",
                self.options.backend, self.options.target
            )));
        }
        if self.options.llvm_release() {
            return Err(NativeStop::Entry(
                "an optimised LLVM build is assembled from its recipe over the release std".into(),
            ));
        }
        let store = Store::cas(&self.options.cas)?;
        let env = environment(&self.options, self.inputs.toolchain.runtime)?;
        let shared = self
            .shared
            .0
            .read()
            .unwrap_or_else(|poison| poison.into_inner());
        let instances: Vec<Identity> = self
            .rows
            .iter()
            .map(|&row| shared.identities[row as usize].clone())
            .collect();
        let body_keys: Vec<Option<DefinitionKey>> = self
            .rows
            .iter()
            .map(|&row| shared.keys[row as usize].clone())
            .collect();
        let materialized = &shared.materialized;
        let names = materialized.symbol_names();
        let empty = ViewImports::new();
        let mut objects = emit_v4_instances(
            &instances,
            materialized,
            &self.inputs,
            &store,
            &env,
            &names,
            &self.options,
            self.reach.as_ref(),
            |idx, _| shared.library[self.rows[idx] as usize],
            Some(&body_keys),
            |instance, _, _| {
                Ok(Cow::Borrowed(
                    materialized.view_imports.get(instance).unwrap_or(&empty),
                ))
            },
        )?;
        let sources = Arc::new(SourceMap {
            files: self
                .sources
                .files
                .iter()
                .map(|&row| shared.files[row as usize].clone())
                .collect(),
            items: std::mem::take(&mut self.sources.items),
            points: std::mem::take(&mut self.sources.points),
        });
        drop(shared);
        let cleanup = match self.entry_cleanup.take() {
            Some(module) => {
                let object = emit_v4_cleanup(&self.entry, &module, &store, &env, &self.options)?;
                let symbol = object.instance.symbol();
                objects.push(object);
                Some(symbol)
            }
            None => None,
        };
        drop(names);
        drop(body_keys);
        let revisions = std::mem::take(&mut self.revisions);
        let _ = crate::store::commit_all();
        crate::working_sets::release_unused_pages();

        let launch = crate::native_entry::launch_plan(
            &self.entry.to_string(),
            &self.entry_abi.parameters,
            &self.options,
        )?;
        let entry_plan = crate::native_entry::Plan::new(
            Identity::plain(self.entry.clone()).symbol(),
            self.entry.to_string(),
            &self.entry_abi,
            cleanup,
            false,
            &launch,
            &self.options,
        )?
        .with_place(self.place, &self.options)?
        .with_store_teardown(self.options.store_teardown, instances.iter())
        .with_reach(self.reach.as_deref())
        .with_foreign(self.foreign_modules.values(), Some(&self.link_archives));
        let link = source_link(&self.link_archives, &self.inputs, &self.options)?;
        let linked = link_objects(
            &entry_plan,
            &[],
            objects,
            &self.link_archives,
            self.inputs.library.as_ref(),
            &self.options,
            self.sources_digest,
            || Ok((sources, None)),
            self.inputs.toolchain.image,
            link,
            false,
            self.counters,
            |_| Ok(0),
            self.address,
            || Ok(revisions),
            None,
        )?;
        match linked {
            Linked::Built(product) => Ok((product, self.options)),
            Linked::Damaged(_, _, _) => Err(NativeStop::Link(
                "development object cache changed during link".into(),
            )),
        }
    }
}

impl CheckProduct {
    /// Stage a non-record development object build (LLVM development) from its
    /// compact reach so the caller can drop `CheckProduct` before lowering and
    /// linking. Its bodies and source files join `shared`, which the request's
    /// other staged builds may share.
    pub fn stage_objects(
        &self,
        entry: &DefPath,
        mut reached: Reachable<'_>,
        options: &NativeOptions,
        shared: &StagedObjects,
    ) -> Result<StagedObjectBuild, NativeStop> {
        if options.llvm_release() {
            return Err(NativeStop::Entry(
                "an optimised LLVM build is assembled from its recipe over the release std".into(),
            ));
        }
        if options.output_kind != OutputKind::Executable {
            return Err(NativeStop::Entry(
                "staged object builds require an executable output".into(),
            ));
        }
        self.walk_program_exports(entry, &reached, options, |_, _, _| Ok(()))?;
        let options = options.with_bound_exec()?.into_owned();
        let inputs = reached
            .native
            .take()
            .expect("an object build's reachable set");
        debug_assert!(
            inputs.records.is_none(),
            "stage_objects handles non-record development builds"
        );
        let (link_archives, foreign_modules) =
            self.preflight_foreign_link(&reached, entry, &options, &inputs)?;
        let instances = reached.require_native(self, entry, &options)?.to_vec();
        let address = reached.address(entry)?;
        let revisions = reached.revisions()?;
        let place = self.place(&instances, &reached, &options)?;
        let reach = self.reach(&options)?.cloned();

        let mut seen_items = rustc_hash::FxHashSet::default();
        let mut item_paths = Vec::new();
        for instance in &instances {
            for path in reached.materialized.items(instance)? {
                if seen_items.insert(path) {
                    item_paths.push(path.clone());
                }
            }
        }
        let item_refs: Vec<&DefPath> = item_paths.iter().collect();
        let source_rows = self.link_rows(None, &[], &item_refs, false)?;
        let sources_digest = crate::reach::sources_digest(self, &source_rows)?;
        let sources = self.source_map(&source_rows)?;
        drop(source_rows);
        drop(item_refs);
        drop(item_paths);

        let decl = self.entry_decl(entry)?;
        let (entry_abi, entry_cleanup) = self.entry_abi(entry, decl)?.map_err(NativeStop::Entry)?;

        let target = hirsel_core_layout::Target::from_triple(&options.target)
            .ok_or_else(|| NativeStop::Entry(format!("unsupported target {}", options.target)))?
            .into();
        let mut materialized = std::mem::take(&mut reached.materialized);
        let mut pool = shared
            .0
            .write()
            .unwrap_or_else(|poison| poison.into_inner());
        // The facts of each instance the shared bodies lack. A body staged by
        // an earlier build is the same body: one product materialised both.
        let mut fresh = Vec::new();
        for instance in &instances {
            if pool.materialized.row(instance).is_some() {
                continue;
            }
            let library = !self.definitions.contains_key(&instance.definition)
                && !hirsel_core_front::is_glue(&instance.definition);
            let instance_body = materialized.get(instance);
            fresh.push((
                instance.clone(),
                library,
                instance_body.product.as_ref().map(|p| p.key.clone()),
            ));
            if instance_body
                .product
                .as_ref()
                .is_none_or(|product| product.imports_views)
            {
                let module = instance_body.transient_ir()?;
                let views = self
                    .view_imports(&module, target, options.instance_limit)
                    .map_err(NativeStop::Instances)?;
                if !views.imports.is_empty() {
                    materialized
                        .view_imports
                        .insert(instance.clone(), views.imports);
                }
            }
        }
        // Compact instances carry their own encoded bodies and sites; drop
        // `DefinitionProduct` references so `CheckProduct` memory frees cleanly.
        materialized.drop_products();
        let counters = reached.counters;
        drop(reached);
        let pool = &mut *pool;
        pool.identities
            .extend(pool.materialized.absorb(materialized));
        pool.library.resize(pool.identities.len(), false);
        pool.keys.resize(pool.identities.len(), None);
        for (instance, library, key) in fresh {
            let row = pool
                .materialized
                .row(&instance)
                .expect("an absorbed instance");
            pool.library[row] = library;
            pool.keys[row] = key;
        }
        let rows = instances
            .iter()
            .map(|instance| {
                let row = pool.materialized.row(instance).expect("a staged instance");
                u32::try_from(row).expect("fewer than 2^32 staged instances")
            })
            .collect();
        let files = sources
            .files
            .into_iter()
            .map(|file| {
                let next = u32::try_from(pool.files.len()).expect("fewer than 2^32 source files");
                *pool
                    .file_rows
                    .entry((file.path.clone(), file.digest))
                    .or_insert_with(|| {
                        pool.files.push(file);
                        next
                    })
            })
            .collect();

        Ok(StagedObjectBuild {
            shared: shared.clone(),
            rows,
            revisions,
            sources: StagedSources {
                files,
                items: sources.items,
                points: sources.points,
            },
            entry: entry.clone(),
            options,
            inputs,
            link_archives,
            foreign_modules,
            address,
            place,
            reach,
            sources_digest,
            entry_abi,
            entry_cleanup,
            counters,
        })
    }
}

/// Emit v4-keyed development instances (LLVM development), streaming decoded
/// bodies transiently and releasing object/debug buffers to the store as each
/// instance completes.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_v4_instances<'v>(
    instances: &[Identity],
    materialized: &crate::instances::InstanceSet,
    inputs: &NativeInputs,
    store: &Store,
    env: &[u8],
    names: &[std::sync::OnceLock<String>],
    options: &NativeOptions,
    reach: Option<&Arc<hirsel_core_ir::law::Tripwires>>,
    in_library: impl Fn(usize, &Identity) -> bool,
    body_keys: Option<&[Option<DefinitionKey>]>,
    mut resolve_views: impl FnMut(
        &Identity,
        &crate::instances::InstanceBody,
        &Module,
    ) -> Result<Cow<'v, ViewImports>, NativeStop>,
) -> Result<Vec<ObjectProduct>, NativeStop> {
    let library_store = inputs.library.as_ref();
    let mut objects = Vec::with_capacity(instances.len());
    let mut scratch = Vec::new();
    for (idx, instance) in instances.iter().enumerate() {
        let store = if in_library(idx, instance) {
            library_store.unwrap_or(store)
        } else {
            store
        };
        let instance_body = materialized.get(instance);
        let (module, hash) = instance_body.hashed_ir(&mut scratch)?;
        let imports = resolve_views(instance, instance_body, &module)?;
        let body_key = match body_keys {
            Some(keys) => keys[idx].as_ref(),
            None => instance_body.product.as_ref().map(|product| &product.key),
        };
        let object_key = environment_key(
            "hirsel.core-object.v4",
            env,
            &(instance, body_key, hash, imports.as_ref()),
        )?;
        if let Some((bare, debug, definitions)) =
            crate::native_object::read_stored(store, object_key)?
        {
            objects.push(
                ObjectProduct::stored(instance.clone(), object_key, store, bare, debug)
                    .with_definitions(definitions),
            );
        } else {
            let mut glue = glue::Stored::new(
                store,
                ContentHash::of_bytes(env),
                options::optimized(options, instance),
            );
            let symbols = materialized.link_symbols(instance, &module, names);
            let object = emit_bound(
                module,
                (symbols, imports.as_ref()),
                options,
                object_key,
                instance,
                &mut glue,
                reach,
            )
            .map_err(|message| NativeStop::Emit {
                definition: instance.definition.clone(),
                message,
            })?;
            let (bare, debug) = crate::native_object::publish_parts(
                store,
                object_key,
                &object,
                glue.definitions.clone(),
            )?;
            let large = object.bytes.len() >= 1 << 18;
            drop(object);
            objects.push(
                ObjectProduct::stored_compiled(instance.clone(), object_key, store, bare, debug)
                    .with_definitions(glue.definitions),
            );
            if large || objects.len().is_multiple_of(256) {
                crate::working_sets::release_unused_pages();
            }
        }
    }
    Ok(objects)
}

/// Emit or load the v4-keyed entry result cleanup object for a non-record
/// development build.
pub(super) fn emit_v4_cleanup(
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
