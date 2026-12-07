//! Staged development object builds: collect every checked input before
//! dropping `CheckProduct`, then emit LLVM development objects and link
//! without keeping the checked product or decoded modules in memory.
use super::*;
use crate::tool_inputs::system::source_link;
use hirsel_core_ir::extent::ViewImports;
use hirsel_core_ir::source::{ItemSource, SourceMap};
use rustc_hash::{FxHashMap, FxHashSet};
use std::borrow::Cow;

#[path = "staged_cranelift.rs"]
mod cranelift;

/// One pre-emitted Cranelift object row shared across every test in a
/// `--link-only` batch that links that object.
pub(super) struct PreemittedRow {
    pub(super) instance: Identity,
    pub(super) key: ContentHash,
    pub(super) library: bool,
    pub(super) bare: Bare,
    pub(super) debug: Option<Bare>,
    pub(super) definitions: glue::Definitions,
    pub(super) compiled: bool,
}

/// One staged row's emitted development object metadata, shared across every
/// test in the batch that reaches that row under the same emission environment.
#[derive(Clone)]
struct EmittedRow {
    key: ContentHash,
    bare: Bare,
    debug: Option<Bare>,
    definitions: glue::Definitions,
    compiled: bool,
}

type EmittedOutcome = Result<EmittedRow, (DefPath, String)>;

/// The instance bodies, source tables, revisions and emitted objects a
/// request's staged object builds share. A package's tests reach mostly the
/// same instances, so each body, source entry, revision and emitted object is
/// kept once however many tests are staged, and a staged build holds only its
/// row indices into them (release-memory.md, "Many-test requests").
#[derive(Clone, Default)]
pub struct StagedObjects(Arc<std::sync::RwLock<SharedRows>>);

#[derive(Default)]
struct SharedRows {
    /// Every staged body, materialised once by identity, dropped once
    /// `pre_emit_and_release` has emitted every unique row in the batch.
    materialized: crate::instances::InstanceSet,
    /// By row of `materialized`: its identity, whether the package image
    /// owns its definition, and its published definition's key.
    identities: Vec<Identity>,
    library: Vec<bool>,
    keys: Vec<Option<DefinitionKey>>,
    /// Source files by path and digest.
    files: Vec<hirsel_core_ir::source::SourceFile>,
    file_rows: BTreeMap<(String, ContentHash), u32>,
    /// Source map items, storing `SharedRows::files` index as `ItemSource::file`.
    source_items: Vec<(DefPath, ItemSource)>,
    source_item_rows: FxHashMap<(DefPath, u32, u32), u32>,
    /// Source point tables, deduplicated by path and content digest.
    source_points: Vec<(String, Vec<(u32, u32)>)>,
    source_point_rows: FxHashMap<(String, ContentHash), u32>,
    /// Revision pairs, deduplicated across tests.
    revisions: Vec<(Identity, ContentHash)>,
    revision_rows: FxHashMap<(Identity, ContentHash), u32>,
    /// Emitted objects by emission-environment key and row index.
    emitted: FxHashMap<ContentHash, Vec<Option<EmittedOutcome>>>,
    /// Pre-emitted Cranelift objects shared across staged builds.
    pub(super) preemitted: Vec<PreemittedRow>,
    pub(super) preemitted_rows: FxHashMap<(Identity, ContentHash, ContentHash, u64), u32>,
    /// The stores pre-emission committed objects to, held open so the packs
    /// it published stay mapped here until the last staged build links,
    /// whatever another process's flips retire meanwhile.
    stores: Vec<Store>,
}

/// A staged build's source map, by row indices into [`SharedRows`].
pub(super) struct StagedSources {
    pub(super) files: Vec<u32>,
    pub(super) items: Vec<u32>,
    pub(super) points: Vec<u32>,
}

/// A development object build staged from its compact reach so the caller can
/// drop `CheckProduct` before lowering and linking with LLVM or Cranelift.
pub struct StagedObjectBuild {
    shared: StagedObjects,
    /// The instances to emit, by row of the shared bodies.
    rows: Vec<u32>,
    /// Pre-emitted Cranelift object rows and optional cleanup symbol.
    preemitted: Option<(Vec<u32>, Option<String>)>,
    revisions: Vec<u32>,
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
    staged_reach: Option<cranelift::StagedReach>,
    counters: crate::reach::ReachCounters,
}

fn emit_cache_key(
    env: &[u8],
    options: &NativeOptions,
    inputs: &NativeInputs,
    reach: Option<&Arc<hirsel_core_ir::law::Tripwires>>,
) -> io::Result<ContentHash> {
    let library = inputs
        .library
        .as_ref()
        .map(|store| store.root().to_path_buf());
    let reach_ptr = reach.map(|r| Arc::as_ptr(r) as usize);
    key(
        "hirsel.staged-emit-env.v1",
        &(env, &options.cas, library, reach_ptr),
    )
}

fn emit_missing_rows(
    shared: &SharedRows,
    missing: &[u32],
    inputs: &NativeInputs,
    store: &Store,
    env: &[u8],
    options: &NativeOptions,
    reach: Option<&Arc<hirsel_core_ir::law::Tripwires>>,
) -> Result<Vec<(u32, EmittedOutcome)>, NativeStop> {
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    let materialized = &shared.materialized;
    let names = materialized.symbol_names();
    let library_store = inputs.library.as_ref();
    let empty = ViewImports::new();
    let workers = hirsel_guard::jobs().max(1);
    let chunks: Vec<&[u32]> = if workers <= 1 || missing.len() <= 1 {
        vec![missing]
    } else {
        let chunk = missing.len().div_ceil(workers * 4).clamp(1, 32);
        missing.chunks(chunk).collect()
    };
    let batches = hirsel_guard::in_order(chunks, |chunk| -> Result<Vec<_>, NativeStop> {
        let mut scratch = Vec::new();
        let mut out = Vec::with_capacity(chunk.len());
        let mut compiled_since_release = 0usize;
        for &row in chunk {
            let row_idx = row as usize;
            let instance = &shared.identities[row_idx];
            let target_store = if shared.library[row_idx] {
                library_store.unwrap_or(store)
            } else {
                store
            };
            let instance_body = materialized.get(instance);
            let (module, hash) = instance_body.hashed_ir(&mut scratch)?;
            let imports = materialized.view_imports.get(instance).unwrap_or(&empty);
            let body_key = shared.keys[row_idx].as_ref();
            let object_key = environment_key(
                "hirsel.core-object.v4",
                env,
                &(instance, body_key, hash, imports),
            )?;
            let outcome = if let Some((bare, debug, definitions)) =
                crate::native_object::read_stored(target_store, object_key)?
            {
                Ok(EmittedRow {
                    key: object_key,
                    bare,
                    debug,
                    definitions,
                    compiled: false,
                })
            } else {
                let mut glue = glue::Stored::new(
                    target_store,
                    ContentHash::of_bytes(env),
                    options::optimized(options, instance),
                );
                let symbols = materialized.link_symbols(instance, &module, &names);
                match emit_bound(
                    module,
                    (symbols, imports),
                    options,
                    object_key,
                    instance,
                    &mut glue,
                    reach,
                ) {
                    Ok(object) => {
                        let (bare, debug) = crate::native_object::publish_parts(
                            target_store,
                            object_key,
                            &object,
                            glue.definitions.clone(),
                        )?;
                        let large = object.bytes.len() >= 1 << 18;
                        drop(object);
                        compiled_since_release += 1;
                        if large || compiled_since_release.is_multiple_of(256) {
                            crate::working_sets::release_unused_pages();
                        }
                        Ok(EmittedRow {
                            key: object_key,
                            bare,
                            debug,
                            definitions: glue.definitions,
                            compiled: true,
                        })
                    }
                    Err(message) => Err((instance.definition.clone(), message)),
                }
            };
            out.push((row, outcome));
        }
        Ok(out)
    })?;
    let mut emitted = Vec::with_capacity(missing.len());
    for batch in batches {
        emitted.extend(batch);
    }
    Ok(emitted)
}

impl StagedObjects {
    /// Drop staging-only deduplication maps once every build in a request has
    /// been staged, before emission and linking begin.
    pub fn finish_staging(&self) {
        let mut pool = self.0.write().unwrap_or_else(|poison| poison.into_inner());
        pool.file_rows = Default::default();
        pool.source_item_rows = Default::default();
        pool.source_point_rows = Default::default();
        pool.revision_rows = Default::default();
        pool.preemitted_rows = Default::default();
    }

    /// Emit every unique staged row needed by `builds` once in parallel, then
    /// release the shared compact IR bodies before per-test linking begins.
    pub fn pre_emit_and_release(&self, builds: &[&StagedObjectBuild]) -> Result<(), NativeStop> {
        if builds.is_empty() {
            return Ok(());
        }
        self.finish_staging();
        struct Group<'a> {
            build: &'a StagedObjectBuild,
            env: Vec<u8>,
            rows: FxHashSet<u32>,
        }
        let mut groups: FxHashMap<ContentHash, Group<'_>> = FxHashMap::default();
        let mut order = Vec::new();
        for &build in builds {
            if build.preemitted.is_some()
                || !build.options.backend.supports_target(&build.options.target)
                || build.options.llvm_release()
            {
                continue;
            }
            let env = environment(&build.options, build.inputs.toolchain.runtime)?;
            let cache_key =
                emit_cache_key(&env, &build.options, &build.inputs, build.reach.as_ref())?;
            let group = groups.entry(cache_key).or_insert_with(|| {
                order.push(cache_key);
                Group {
                    build,
                    env,
                    rows: FxHashSet::default(),
                }
            });
            group.rows.extend(build.rows.iter().copied());
        }
        for cache_key in order {
            let group = &groups[&cache_key];
            let store = Store::cas(&group.build.options.cas)?;
            let emitted = {
                let shared = self.0.read().unwrap_or_else(|poison| poison.into_inner());
                let cached = shared.emitted.get(&cache_key);
                let mut missing: Vec<u32> = group
                    .rows
                    .iter()
                    .copied()
                    .filter(|&row| {
                        cached
                            .and_then(|rows| rows.get(row as usize))
                            .and_then(Option::as_ref)
                            .is_none()
                    })
                    .collect();
                missing.sort_unstable();
                emit_missing_rows(
                    &shared,
                    &missing,
                    &group.build.inputs,
                    &store,
                    &group.env,
                    &group.build.options,
                    group.build.reach.as_ref(),
                )?
            };
            let mut pool = self.0.write().unwrap_or_else(|poison| poison.into_inner());
            pool.stores.push(store);
            if !emitted.is_empty() {
                let total = pool.identities.len();
                let slot = pool.emitted.entry(cache_key).or_default();
                if slot.len() < total {
                    slot.resize(total, None);
                }
                for (row, outcome) in emitted {
                    slot[row as usize] = Some(outcome);
                }
            }
        }
        let _ = crate::store::commit_all();
        crate::working_sets::link_batch::clear_instances();
        {
            let mut pool = self.0.write().unwrap_or_else(|poison| poison.into_inner());
            pool.materialized = Default::default();
            pool.keys = Default::default();
        }
        crate::working_sets::release_unused_pages();
        Ok(())
    }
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
        let mut compiled_any = false;
        let (objects, instances, sources, revisions, cleanup) =
            if let Some((pre_rows, cleanup_sym)) = self.preemitted.take() {
                let shared = self
                    .shared
                    .0
                    .read()
                    .unwrap_or_else(|poison| poison.into_inner());
                let (objects, instances) = cranelift::materialize_preemitted(
                    &shared,
                    &pre_rows,
                    cleanup_sym.is_some(),
                    &store,
                    self.inputs.library.as_ref(),
                );
                let (sources, revisions) =
                    reconstruct_sources_and_revisions(&shared, &self.sources, &self.revisions);
                (objects, instances, sources, revisions, cleanup_sym)
            } else {
                let env = environment(&self.options, self.inputs.toolchain.runtime)?;
                let cache_key =
                    emit_cache_key(&env, &self.options, &self.inputs, self.reach.as_ref())?;
                // Emit any rows not yet cached in `SharedRows` (e.g. single-test or
                // TestSession callers that did not pre-emit the batch up front).
                let newly_emitted = {
                    let shared = self
                        .shared
                        .0
                        .read()
                        .unwrap_or_else(|poison| poison.into_inner());
                    let cached = shared.emitted.get(&cache_key);
                    let mut seen = FxHashSet::default();
                    let missing: Vec<u32> = self
                        .rows
                        .iter()
                        .copied()
                        .filter(|&row| {
                            cached
                                .and_then(|rows| rows.get(row as usize))
                                .and_then(Option::as_ref)
                                .is_none()
                                && seen.insert(row)
                        })
                        .collect();
                    emit_missing_rows(
                        &shared,
                        &missing,
                        &self.inputs,
                        &store,
                        &env,
                        &self.options,
                        self.reach.as_ref(),
                    )?
                };
                if !newly_emitted.is_empty() {
                    compiled_any = newly_emitted
                        .iter()
                        .any(|(_, outcome)| outcome.as_ref().is_ok_and(|row| row.compiled));
                    let mut pool = self
                        .shared
                        .0
                        .write()
                        .unwrap_or_else(|poison| poison.into_inner());
                    let total = pool.identities.len();
                    let slot = pool.emitted.entry(cache_key).or_default();
                    if slot.len() < total {
                        slot.resize(total, None);
                    }
                    for (row, outcome) in newly_emitted {
                        slot[row as usize] = Some(outcome);
                    }
                }
                let (mut objects, instances, sources, revisions) = {
                    let shared = self
                        .shared
                        .0
                        .read()
                        .unwrap_or_else(|poison| poison.into_inner());
                    let slot = shared
                        .emitted
                        .get(&cache_key)
                        .expect("every staged row was emitted or cached");
                    let library_store = self.inputs.library.as_ref();
                    let mut objects = Vec::with_capacity(self.rows.len());
                    let mut instances = Vec::with_capacity(self.rows.len());
                    for &row in &self.rows {
                        let row_idx = row as usize;
                        let instance = shared.identities[row_idx].clone();
                        let outcome = slot[row_idx]
                            .as_ref()
                            .expect("staged row present in emitted cache");
                        let emitted = match outcome {
                            Ok(emitted) => emitted,
                            Err((definition, message)) => {
                                return Err(NativeStop::Emit {
                                    definition: definition.clone(),
                                    message: message.clone(),
                                });
                            }
                        };
                        let target_store = if shared.library[row_idx] {
                            library_store.unwrap_or(&store)
                        } else {
                            &store
                        };
                        let product = if emitted.compiled {
                            ObjectProduct::stored_compiled(
                                instance.clone(),
                                emitted.key,
                                target_store,
                                emitted.bare,
                                emitted.debug,
                            )
                        } else {
                            ObjectProduct::stored(
                                instance.clone(),
                                emitted.key,
                                target_store,
                                emitted.bare,
                                emitted.debug,
                            )
                        }
                        .with_definitions(emitted.definitions.clone());
                        objects.push(product);
                        instances.push(instance);
                    }
                    let (sources, revisions) =
                        reconstruct_sources_and_revisions(&shared, &self.sources, &self.revisions);
                    (objects, instances, sources, revisions)
                };
                let cleanup = match self.entry_cleanup.take() {
                    Some(module) => {
                        let object =
                            emit_v4_cleanup(&self.entry, &module, &store, &env, &self.options)?;
                        compiled_any |= object.compiled;
                        let symbol = object.instance.symbol();
                        objects.push(object);
                        Some(symbol)
                    }
                    None => None,
                };
                (objects, instances, sources, revisions, cleanup)
            };
        // Drop our handle to the shared staging pool before `ld.lld`.
        self.shared = StagedObjects::default();
        self.rows = Vec::new();
        self.revisions = Vec::new();
        self.sources = StagedSources {
            files: Vec::new(),
            items: Vec::new(),
            points: Vec::new(),
        };
        if compiled_any {
            let _ = crate::store::commit_all();
        }
        crate::working_sets::settle_for_link();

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
        drop(instances);
        let staged_reach = self.staged_reach.take();
        let record = |executable: ContentHash| -> io::Result<u64> {
            staged_reach.map_or(Ok(0), |reach| reach.publish(&store, executable))
        };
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
            record,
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
    /// linking. Its bodies, source entries and revisions join `shared`, which
    /// the request's other staged builds may share.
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

        let mut seen_items = FxHashSet::default();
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
        let (sources, revisions) = intern_sources_and_revisions(pool, sources, revisions);

        Ok(StagedObjectBuild {
            shared: shared.clone(),
            rows,
            preemitted: None,
            revisions,
            sources,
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
            staged_reach: None,
            counters,
        })
    }
}

pub(super) fn intern_sources_and_revisions(
    pool: &mut SharedRows,
    sources: SourceMap,
    revisions: BTreeMap<Identity, ContentHash>,
) -> (StagedSources, Vec<u32>) {
    let files: Vec<u32> = sources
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
    let items = sources
        .items
        .into_iter()
        .map(|(path, item)| {
            let shared_file = files[item.file as usize];
            let next = u32::try_from(pool.source_items.len())
                .expect("fewer than 2^32 staged source items");
            *pool
                .source_item_rows
                .entry((path.clone(), shared_file, item.file_offset))
                .or_insert_with(|| {
                    pool.source_items.push((
                        path,
                        ItemSource {
                            file: shared_file,
                            file_offset: item.file_offset,
                        },
                    ));
                    next
                })
        })
        .collect();
    let points = sources
        .points
        .into_iter()
        .map(|(path, pts)| {
            let digest = ContentHash::of_bytes(&encode(&pts).unwrap_or_default());
            let next = u32::try_from(pool.source_points.len())
                .expect("fewer than 2^32 staged point tables");
            *pool
                .source_point_rows
                .entry((path.clone(), digest))
                .or_insert_with(|| {
                    pool.source_points.push((path, pts));
                    next
                })
        })
        .collect();
    let revisions = revisions
        .into_iter()
        .map(|pair| {
            let next =
                u32::try_from(pool.revisions.len()).expect("fewer than 2^32 staged revisions");
            *pool.revision_rows.entry(pair.clone()).or_insert_with(|| {
                pool.revisions.push(pair);
                next
            })
        })
        .collect();
    (
        StagedSources {
            files,
            items,
            points,
        },
        revisions,
    )
}

fn reconstruct_sources_and_revisions(
    shared: &SharedRows,
    staged: &StagedSources,
    revision_rows: &[u32],
) -> (Arc<SourceMap>, BTreeMap<Identity, ContentHash>) {
    let local_file: FxHashMap<u32, u32> = staged
        .files
        .iter()
        .enumerate()
        .map(|(local, &shared_file)| (shared_file, local as u32))
        .collect();
    let sources = Arc::new(SourceMap {
        files: staged
            .files
            .iter()
            .map(|&row| shared.files[row as usize].clone())
            .collect(),
        items: staged
            .items
            .iter()
            .map(|&row| {
                let (path, item) = &shared.source_items[row as usize];
                (
                    path.clone(),
                    ItemSource {
                        file: local_file[&item.file],
                        file_offset: item.file_offset,
                    },
                )
            })
            .collect(),
        points: staged
            .points
            .iter()
            .map(|&row| shared.source_points[row as usize].clone())
            .collect(),
    });
    let revisions: BTreeMap<Identity, ContentHash> = revision_rows
        .iter()
        .map(|&row| shared.revisions[row as usize].clone())
        .collect();
    (sources, revisions)
}

/// Emit v4-keyed development instances (LLVM development), streaming decoded
/// bodies transiently across the worker pool and releasing object/debug buffers
/// to the store as each instance completes.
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
    in_library: impl Fn(usize, &Identity) -> bool + Sync,
    body_keys: Option<&[Option<DefinitionKey>]>,
    resolve_views: impl Fn(
        &Identity,
        &crate::instances::InstanceBody,
        &Module,
    ) -> Result<Cow<'v, ViewImports>, NativeStop>
    + Sync,
) -> Result<Vec<ObjectProduct>, NativeStop> {
    let library_store = inputs.library.as_ref();
    let workers = hirsel_guard::jobs().max(1);
    let indices: Vec<usize> = (0..instances.len()).collect();
    let chunks: Vec<&[usize]> = if workers <= 1 || indices.len() <= 1 {
        if indices.is_empty() {
            Vec::new()
        } else {
            vec![&indices]
        }
    } else {
        let chunk = indices.len().div_ceil(workers * 4).clamp(1, 32);
        indices.chunks(chunk).collect()
    };
    let batches = hirsel_guard::in_order(chunks, |chunk| -> Result<Vec<_>, NativeStop> {
        let mut scratch = Vec::new();
        let mut out = Vec::with_capacity(chunk.len());
        let mut compiled = 0usize;
        for &idx in chunk {
            let instance = &instances[idx];
            let target_store = if in_library(idx, instance) {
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
                crate::native_object::read_stored(target_store, object_key)?
            {
                out.push(
                    ObjectProduct::stored(instance.clone(), object_key, target_store, bare, debug)
                        .with_definitions(definitions),
                );
            } else {
                let mut glue = glue::Stored::new(
                    target_store,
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
                    target_store,
                    object_key,
                    &object,
                    glue.definitions.clone(),
                )?;
                let large = object.bytes.len() >= 1 << 18;
                drop(object);
                out.push(
                    ObjectProduct::stored_compiled(
                        instance.clone(),
                        object_key,
                        target_store,
                        bare,
                        debug,
                    )
                    .with_definitions(glue.definitions),
                );
                compiled += 1;
                if large || compiled.is_multiple_of(256) {
                    crate::working_sets::release_unused_pages();
                }
            }
        }
        Ok(out)
    })?;
    let mut objects = Vec::with_capacity(instances.len());
    for batch in batches {
        objects.extend(batch);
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
