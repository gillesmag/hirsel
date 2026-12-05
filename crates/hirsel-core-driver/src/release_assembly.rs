//! Assemble the serving closure from a checked publication.
use super::*;
use crate::instances::view_results::{defines_view, recipe_contracts};
use hirsel_core_ir::extent::{ViewImports, ViewUses};

pub(super) fn launch_options(
    recipe: &Recipe,
    parameters: &[EntryParameter],
    error: Option<crate::entry_show::ErrorShown>,
    options: &NativeOptions,
) -> Result<(NativeOptions, EntryDecl), NativeStop> {
    super::foreign::check_launch_foreign(recipe, options)?;
    let mut options = options.clone();
    options.target.clone_from(&recipe.launch.target);
    options.backend = match recipe.launch.backend {
        wire::Backend::Cranelift => Backend::Cranelift,
        wire::Backend::Llvm => Backend::Llvm,
    };
    options.root_limit = recipe.launch.root_limit;
    options.default_place_root = None;
    options.directories.clear();
    options.loader_pools.clear();
    options.grant_mask = 0;
    options.net_rules.clear();
    options.unix_roots.clear();
    options.secret_grants.clear();
    options.cred_grants.clear();
    options.foreign_grants.clear();
    let configured_exec = std::mem::take(&mut options.exec_grants);
    options.env_patterns = None;
    if parameters.len() != recipe.launch.grants.len() {
        return Err(NativeStop::Entry(
            "grant bindings do not match main parameters".into(),
        ));
    }
    if options.require_entry_grants {
        super::recipe_grants::refuse_ungranted(&recipe.launch.grants, parameters)?;
    }
    let mut next = [0usize; GRANT_NAMES.len()];
    for (i, (binding, parameter)) in recipe.launch.grants.iter().zip(parameters).enumerate() {
        let name = &parameter.name;
        let kind = binding.kind;
        let index = next[kind as usize];
        next[kind as usize] += 1;
        let values = &binding.values;
        let invalid = || NativeStop::Entry(format!("invalid recipe binding for parameter {i}"));
        if i != binding.ordinal as usize {
            return Err(invalid());
        }
        if kind == GrantKind::Foreign {
            let [interface] = values.as_slice() else {
                return Err(invalid());
            };
            options.foreign_grants.insert(interface.clone());
            continue;
        }
        match kind {
            GrantKind::Loader => match values.as_slice() {
                [pool] if hirsel_core_ids::launch::valid_pool_name(pool) => {
                    options.loader_pools.push(pool.clone())
                }
                _ => return Err(invalid()),
            },
            GrantKind::Exec => match values.as_slice() {
                [] => {}
                [file, names @ ..] if !names.is_empty() && options.exec_grants.len() == index => {
                    options
                        .exec_grants
                        .push(hirsel_pkg::exec_binding::ExecBinding {
                            request: hirsel_core_net::exec::Request::parse(&format!(
                                "{file} {}",
                                names.join(",")
                            ))
                            .map_err(|_| invalid())?,
                            policy: Some(binding.policy.ok_or_else(invalid)?.0),
                            workdir: configured_exec
                                .get(index)
                                .filter(|configured| {
                                    configured.request.file == *file
                                        && configured.request.names == names
                                        && configured.policy
                                            == binding.policy.map(|policy| policy.0)
                                })
                                .and_then(|configured| configured.workdir.clone()),
                        });
                }
                _ => return Err(invalid()),
            },
            GrantKind::Dir => match values.as_slice() {
                [] => {}
                [path] if options.directories.len() == index => {
                    options.directories.push(path.clone())
                }
                _ => return Err(invalid()),
            },
            GrantKind::Net if index == 0 && !values.is_empty() => {
                let grant = hirsel_core_net::NetGrant::parse(values).map_err(NativeStop::Entry)?;
                options.net_rules = grant.rules;
                options.unix_roots = grant.roots;
                options.grant_mask |= 1 << kind as u8;
            }
            GrantKind::Env => match values.as_slice() {
                [] => {}
                [patterns] if index == 0 => {
                    options.env_patterns =
                        Some(hirsel_core_net::EnvPatterns::parse(patterns).ok_or_else(invalid)?);
                    options.grant_mask |= 1 << kind as u8;
                }
                _ => return Err(invalid()),
            },
            GrantKind::Secret => match values.as_slice() {
                [] => {}
                [source, patterns] => options.secret_grants.push(
                    hirsel_core_net::SecretGrant::new(name, source, patterns)
                        .ok_or_else(invalid)?,
                ),
                _ => return Err(invalid()),
            },
            GrantKind::Cred => match values.as_slice() {
                [] => {}
                [source, policy] => options.cred_grants.push(
                    hirsel_core_net::CredGrant::new(name, source, policy).map_err(|_| invalid())?,
                ),
                _ => return Err(invalid()),
            },
            GrantKind::Args if values.as_slice() == ["Args"] => {}
            _ if values.is_empty() => {}
            _ if index == 0 && values.as_slice() == [grant_name(kind)] => {
                options.grant_mask |= 1 << kind as u8
            }
            _ => return Err(invalid()),
        }
    }
    Ok((
        options,
        EntryDecl {
            exit: recipe.launch.exit_status,
            parameters: parameters.to_vec(),
            error,
        },
    ))
}

impl Publication {
    pub fn root(&self) -> ContentHash {
        self.root
    }

    pub fn recipe(&self) -> &Recipe {
        &self.recipe
    }

    pub fn open(
        compiler: hirsel_core_ids::CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
        limits: &AdmissionLimits,
    ) -> Result<Self, AdmissionError> {
        let mut verified = admit_local(compiler, store, root, limits, &NativeSemantics)?;
        let export = verified.serving(|_| false);
        let source = verified.source();
        let archives = std::mem::take(&mut verified.link_archives);
        let (_, recipe, ..) = verified.into_parts();
        Self::from_closure(root, recipe, archives, &export, |code| {
            source.read_body(code)
        })
    }

    /// Consume admission's decoded data. Host callers retain the collection
    /// lease until the assembly record and image are durably rooted.
    pub fn from_verified(release: VerifiedRelease) -> Self {
        let entry_index = release
            .recipe()
            .exports
            .iter()
            .position(|export| export.is_serve())
            .expect("an admitted recipe has main");
        Self::from_verified_export(release, entry_index)
    }

    pub(in crate::native) fn from_verified_export(
        mut release: VerifiedRelease,
        entry_index: usize,
    ) -> Self {
        let export = release.project(entry_index, |body| body.into_module());
        let units = export
            .units
            .into_iter()
            .map(|(identity, unit)| {
                (
                    identity,
                    Unit {
                        code: unit.code,
                        module: UnitModule::Decoded(Box::new(unit.module)),
                        values: (!unit.values.is_empty()).then(|| {
                            unit.values
                                .into_iter()
                                .map(|(path, v)| (path, Arc::unwrap_or_clone(v)))
                                .collect()
                        }),
                        annex: Arc::clone(unit.annex.shared()),
                        builtins: unit.builtins,
                        memo: None,
                        coverage: None,
                    },
                )
            })
            .collect();
        let link_archives = std::mem::take(&mut release.link_archives);
        let root = release.root();
        let (_, recipe, ..) = release.into_parts();
        Self {
            root,
            recipe,
            units,
            memos: BTreeMap::new(),
            index: None,
            addresses: export.addresses,
            link_archives,
        }
    }

    pub fn from_runtime(
        release: crate::code_admission::RuntimeRelease,
        lease: &crate::code_admission::ReleaseLease<'_>,
    ) -> Result<Self, AdmissionError> {
        let source = lease.body_source(&release.recipe.packs);
        Self::from_closure(
            release.root(),
            release.recipe,
            release.link_archives,
            &release.closure.export,
            |code| source.read_body(code),
        )
    }

    fn from_closure(
        root: ContentHash,
        recipe: Recipe,
        link_archives: LinkArchives,
        export: &crate::code_admission::ExportClosure<()>,
        body: impl Fn(&BodyRef) -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<Self, AdmissionError> {
        let entry = &recipe.serve().expect("verified main").identity;
        let mut ordered: Vec<_> = export.units.iter().collect();
        ordered.sort_by_key(|(_, unit)| unit.code.pack);
        let units = ordered
            .into_iter()
            .map(|(identity, unit)| {
                let bytes = Arc::from(body(&unit.code)?);
                let values: crate::instances::Bindings = (!unit.values.is_empty()).then(|| {
                    unit.values
                        .iter()
                        .map(|(path, v)| (path.clone(), v.as_ref().clone()))
                        .collect()
                });
                let mut module = UnitModule::Encoded(bytes, values.clone());
                if identity == entry {
                    module.decode(&mut Default::default());
                }
                Ok((
                    identity.clone(),
                    Unit {
                        code: unit.code,
                        module,
                        values,
                        annex: Arc::clone(unit.annex.shared()),
                        builtins: unit.builtins.clone(),
                        memo: None,
                        coverage: None,
                    },
                ))
            })
            .collect::<Result<_, AdmissionError>>()?;
        Ok(Self {
            root,
            recipe,
            units,
            memos: BTreeMap::new(),
            index: None,
            addresses: export.addresses.clone(),
            link_archives,
        })
    }
}

/// The object of `instance`'s module under `key`: stored in one of
/// `store`'s layers (an installed image's prebuilt objects under the user's
/// store, `Store::over`), else emitted now from `module` and published in
/// `store`'s own layer.
fn object<'m>(
    store: &Store,
    options: &NativeOptions,
    key: ContentHash,
    emitter: ContentHash,
    instance: &Identity,
    imports: &ViewImports,
    module: impl FnOnce() -> Result<Cow<'m, Module>, NativeStop>,
) -> Result<ObjectProduct, NativeStop> {
    let found = crate::store::remote::load_shared(store, options, key)?;
    let (held, debug, definitions, compiled) = match found {
        Some((bare, debug, bytes, definitions)) => ((bare, bytes), debug, definitions, false),
        None => {
            let module = module()?;
            let _emit = crate::meter::trace::span("emit");
            let mut glue = glue::Stored::new(store, emitter, options::optimized(options, instance));
            let symbols = module.link_symbols();
            let object = emit_bound(
                module,
                (symbols, imports),
                options,
                key,
                instance,
                &mut glue,
                None,
            )
            .map_err(|message| NativeStop::Emit {
                definition: instance.definition.clone(),
                message,
            })?;
            let bare = crate::store::remote::publish(
                store,
                options,
                key,
                &object,
                glue.definitions.clone(),
            )?;
            let debug = object.debug.map(Arc::new);
            ((bare, object.bytes.into()), debug, glue.definitions, true)
        }
    };
    Ok(
        ObjectProduct::shared((instance.clone(), key), store, held, debug, compiled)
            .with_definitions(definitions),
    )
}

/// Where a library image's store holds the objects an installation
/// prebuilt, under the keys a program's build computes.
pub const LIBRARY_OBJECTS: &str = "native";

#[path = "release_object_keys.rs"]
mod object_keys;
use object_keys::{emitter, unit_object_key};
#[path = "release_dedicated_setup.rs"]
mod dedicated_setup;
use dedicated_setup::{DedicatedSetup, dedicated_setup};

impl CheckProduct {
    /// Emit the recipe object of every plain instance in `instances` (each
    /// materialized in `materialized`) under `options` into `store`, as a
    /// development build of a program reaching it emits it. A store only
    /// adds what it lacks; the number of objects emitted now.
    pub(crate) fn prebuild_recipe_objects(
        &self,
        instances: &[Identity],
        materialized: &crate::instances::InstanceSet,
        options: &NativeOptions,
        store: &Store,
    ) -> Result<usize, NativeStop> {
        let items = instances
            .iter()
            .map(|i| materialized.get(i).ir().map(anchored_items))
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        let sources = self.native_sources(&items)?;
        let positions = sources.positions();
        let mut units = BTreeMap::new();
        for identity in instances {
            let instance = materialized.get(identity);
            units.insert(
                identity.clone(),
                prepare_unit(instance.ir()?, instance.function, &positions),
            );
        }
        bind_annexes(&mut units, &BTreeMap::new(), &BTreeMap::new(), true, None)?;
        let target = hirsel_core_layout::Target::from_triple(&options.target)
            .filter(|_| options.backend.supports_target(&options.target))
            .ok_or_else(|| {
                NativeStop::Entry(format!("unsupported prebuild target {}", options.target))
            })?;
        let (tools, _) =
            crate::tool_inputs::toolchain(&options.link, &options.target, &options.runtime)?;
        let emitter = emitter(options, tools.runtime, &target)?;
        let mut compiled = 0;
        for (identity, unit) in &units {
            let views = self
                .view_imports(unit.module(), target.into(), options.instance_limit)
                .map_err(NativeStop::Instances)?;
            let key = unit_object_key(
                emitter,
                identity,
                unit.module(),
                &unit.builtins,
                &views.imports,
            )?;
            let object = object(
                store,
                options,
                key,
                emitter,
                identity,
                &views.imports,
                || Ok(Cow::Borrowed(unit.module())),
            )?;
            compiled += usize::from(object.compiled);
        }
        Ok(compiled)
    }
}

impl Publication {
    fn reaches_place(&self) -> bool {
        crate::native_entry::reaches_place(
            self.addresses.keys().map(|identity| &identity.definition),
            |package| self.recipe.toolchain.contains(package),
        )
    }

    pub fn assemble(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
    ) -> Result<BuildProduct, NativeStop> {
        self.assemble_with(options, counters, None)
    }

    /// Assemble with prebuilt objects from the library image's store.
    pub fn assemble_with(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        library: Option<&Path>,
    ) -> Result<BuildProduct, NativeStop> {
        let mut options = options.clone();
        options.place_allowance = self.reaches_place().then_some(self.recipe.launch.n_place);
        self.assemble_image(&options, counters, library)
    }

    /// Link with the caller's image allowance. The host leaves it unset and
    /// passes each assembly record's allowance when it launches the shared image.
    pub fn assemble_image(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        library: Option<&Path>,
    ) -> Result<BuildProduct, NativeStop> {
        let std = self.std_side(options, library)?;
        self.assemble_over(options, counters, std, library)
    }

    /// Check `cached(toolchain, link_closure)` after computing the exact Dedicated
    /// assembly identity (including `std_side` for optimised LLVM builds). On a
    /// hit, returns `Ok(Ok(hit))` without compiling or linking; on a miss, assembles
    /// over that already-prepared `std_side` and returns `Ok(Err(product))`.
    pub fn assemble_image_or_cached<T>(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        library: Option<&Path>,
        cached: impl FnOnce(ContentHash, ContentHash) -> Result<Option<T>, NativeStop>,
    ) -> Result<Result<T, BuildProduct>, NativeStop> {
        let std = self.std_side(options, library)?;
        let (launched, _) = self.launch(options)?;
        let setup = dedicated_setup(
            &self.recipe,
            &self.link_archives,
            self.reaches_place(),
            launched,
            std.as_ref(),
        )?;
        if let Some(hit) = cached(setup.fingerprint, setup.link_closure)? {
            return Ok(Ok(hit));
        }
        self.assemble_over(options, counters, std, library).map(Err)
    }

    /// The separately lowered release std an optimised LLVM build of this
    /// publication under `options` takes ([`std_side`]), prebuilt in
    /// `library` (a library image's store) or not; None for any other.
    pub(crate) fn std_side(
        &self,
        options: &NativeOptions,
        library: Option<&Path>,
    ) -> Result<Option<StdSide>, NativeStop> {
        let (options, _) = self.launch(options)?;
        if !options.llvm_release() {
            return Ok(None);
        }
        std_side(
            &self.units,
            &self
                .recipe
                .serve()
                .expect("a checked recipe has main")
                .identity,
            library,
            &options,
        )
        .map(Some)
    }

    /// Assemble the program; an optimised LLVM build over `std`, the
    /// separately lowered release std ([`Self::std_side`]), which every such
    /// build takes and no other does: the program holds none of its exports'
    /// bodies and calls each by its exported symbol. The side comes from
    /// `library` (a library image's store) when its std product prebuilt it.
    pub(crate) fn assemble_over(
        mut self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        std: Option<StdSide>,
        library: Option<&Path>,
    ) -> Result<BuildProduct, NativeStop> {
        let _phase = crate::meter::trace::span("assemble/admit");
        let memory = crate::assembly_memory::Probe::enabled();
        let mut counters = counters;
        counters.std_lowered = std.as_ref().map_or(0, |std| std.lowered);
        let manifest = (options.output_kind == OutputKind::StaticLibrary)
            .then(|| self.describe())
            .transpose()?;
        let entry_identity = self
            .recipe
            .serve()
            .expect("a checked recipe has main")
            .identity
            .clone();
        let (options, decl) = self.launch(options)?;
        let is_place = self.reaches_place();
        let DedicatedSetup {
            options,
            target,
            tools,
            link,
            optimised,
            emitter,
            image,
            codegen,
            fingerprint,
            link_closure,
        } = dedicated_setup(
            &self.recipe,
            &self.link_archives,
            is_place,
            options,
            std.as_ref(),
        )?;
        if let Some(std) = &std {
            self.units
                .retain(|identity, _| identity == &entry_identity || !std.roots.contains(identity));
        }
        let entry = &self
            .recipe
            .serve()
            .expect("a checked recipe has main")
            .identity;
        if is_place {
            if options.workers.is_some() {
                return Err(NativeStop::Entry(
                    "build.workers is unavailable for Places".into(),
                ));
            }
            hirsel_config_schema::launch::PLACE_BYTES
                .check(self.recipe.launch.n_place)
                .map_err(NativeStop::Entry)?;
            hirsel_config_schema::launch::check_place_budget(
                self.recipe.launch.n_place,
                options.root_limit,
            )
            .map_err(NativeStop::Entry)?;
        }
        options.check_workers()?;
        let address = self
            .recipe
            .serve()
            .expect("a checked recipe has main")
            .address;
        let store = Store::cas(&options.cas)?;
        // The recipe names the entire bound closure, including the bodies,
        // annexes, values, builtin bindings, foreign archives, and launch
        // grants. The fingerprint names the emitter and external link inputs.
        // Coverage needs its object rows.
        let mut assembly = link::Assembly {
            identity: link::AssemblyIdentity {
                recipe: self.root,
                toolchain: fingerprint,
                link_closure,
            },
            early_miss: None,
        };
        if options.output_kind == OutputKind::Executable
            && options.coverage.is_none()
            && let Some(cas) = options.link_slots()
        {
            let key = assembly.key(&options)?;
            let slot_key = options.slot_key(key)?;
            if let Some(binary) = crate::native_debug::detached::slots::load(cas, slot_key)? {
                let product = link::deliver(
                    &binary,
                    &options,
                    key,
                    address,
                    Some(assembly.identity),
                    link::Work {
                        reach: counters.image_hit(options.standalone && !is_place),
                        ..Default::default()
                    },
                )?;
                if let Some(probe) = &memory {
                    let bytes = self
                        .units
                        .values()
                        .filter(|unit| matches!(&unit.module, UnitModule::Decoded(_)))
                        .map(|unit| unit.code.body.len)
                        .sum();
                    probe.sample("hand-off", 0, bytes);
                }
                return Ok(product);
            }
            assembly.early_miss = Some(slot_key);
        }
        let sources_digest = source_bindings(
            std.as_ref(),
            (self.recipe.bodies.iter()).flat_map(|b| [&b.body.hash.0[..], &b.annex.hash.0[..]]),
        )?;
        let no_points = BTreeMap::new();
        let Bindings {
            sources,
            key: sources_key,
            rebased,
            mut bound,
        } = bind_annexes(
            &mut self.units,
            &self.memos,
            std.as_ref().map_or(&no_points, |std| &std.points),
            true,
            Some(std.as_ref().map(|std| std.key)),
        )?;
        counters.source_map_rebased = u64::from(rebased);
        let root = &self.units[entry];
        let (abi, cleanup) = bound_entry_abi(&decl, &entry.definition, root.module(), FuncId(0))
            .map_err(NativeStop::Entry)?;
        let root_body = root.code.body.hash;
        let (activation, mut entered) = self.place_entry(&options)?;
        if options.store_teardown {
            let verifier = Identity::plain(
                DefPath::from_full(hirsel_core_ir::law::STORE_VERIFY_TEARDOWN).unwrap(),
            );
            if self.addresses.contains_key(&verifier) {
                entered.push(verifier);
            }
        }
        let layered = library.map_or_else(|| store.clone(), |root| store.clone().over(root));
        let mut release_sites = Vec::new();
        let mut release_debug_sites = Vec::new();
        let mut remarks = Vec::new();
        let load = crate::meter::trace::span("unit objects");
        let (mut objects, closed_image, launch_digest_unused) = if let Some(std) = std {
            drop(bound);
            let emitted = release::release_objects(
                self.units,
                entry,
                std,
                &options,
                (
                    tools.runtime,
                    Some(key("hirsel.release-program.v1", &(self.root, codegen))?),
                    &entered,
                ),
                &store,
                options.output_kind == OutputKind::Executable
                    && link.uses_hirsel_launcher(&options.link),
            )?;
            release_sites = emitted.release_sites;
            release_debug_sites = emitted.release_debug_sites;
            remarks = emitted.remarks;
            (
                emitted.objects,
                emitted.closed_image,
                emitted.launch_digest_unused,
            )
        } else {
            let mut candidates = Vec::new();
            for (identity, (_, memo)) in &self.memos {
                if memo.defines_view {
                    candidates.push((
                        identity,
                        Cow::Owned(
                            self.index
                                .as_ref()
                                .expect("a memo has a publication index")
                                .module(identity, memo)?,
                        ),
                    ));
                }
            }
            let contracts = recipe_contracts(
                candidates
                    .into_iter()
                    .chain(self.units.iter().map(|(id, u)| (id, u.unbound()))),
            )?;
            // Every unit in identity order, as one map of them gives it.
            let mut all = self
                .units
                .into_iter()
                .map(|(identity, unit)| (identity, Ok(unit)))
                .chain(
                    self.memos
                        .into_iter()
                        .map(|(identity, hit)| (identity, Err(hit))),
                )
                .collect::<Vec<_>>();
            all.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
            let mut objects = Vec::with_capacity(all.len());
            let mut kept = BTreeMap::new();
            for (identity, unit) in all {
                match unit {
                    Ok(Unit {
                        module,
                        values,
                        annex,
                        code,
                        builtins,
                        memo,
                        coverage,
                    }) => {
                        let mut module = module.into_bound(&annex, &identity);
                        if let Some(decisions) = coverage {
                            let symbol = hirsel_core_ir::symbol(identity.digest());
                            module.coverage_rebound = Some(Arc::new([(symbol, decisions)].into()));
                            // A body whose blocks are not its source's is
                            // refused here, before any engine flags it.
                            hirsel_core_ir::coverage::fragment(&module)
                                .map_err(NativeStop::Coverage)?;
                        }
                        drop(annex);
                        let defines_view = defines_view(&module);
                        let view_uses = ViewUses::of(&module, &module.link_symbols());
                        let imports = contracts.bind(&view_uses);
                        let object_key =
                            unit_object_key(emitter, &identity, &module, &builtins, &imports)?;
                        objects.push(object(
                            &layered,
                            &options,
                            object_key,
                            emitter,
                            &identity,
                            &imports,
                            || Ok(Cow::Owned(module)),
                        )?);
                        if let (Some(memo), Some(bound)) = (memo, bound.remove(&identity)) {
                            let object = |object: ObjectRef| (object.hash, object.len);
                            kept.insert(
                                memo,
                                store.put(&crate::encode(&Memo {
                                    values: values.as_deref().unwrap_or_default().to_vec(),
                                    body: object(code.body),
                                    annex: object(code.annex),
                                    builtins,
                                    defines_view,
                                    view_uses,
                                    imports,
                                    points: bound.points,
                                    anchored: bound.anchored,
                                    object: (emitter, object_key),
                                })?)?,
                            );
                        }
                    }
                    Err((memo_key, memo)) => {
                        let index = self
                            .index
                            .as_ref()
                            .expect("a memo's publication keeps an index");
                        let imports = contracts.bind(&memo.view_uses);
                        let reuse = memo.object.0 == emitter && memo.imports == imports;
                        let (object_key, decoded) = if reuse {
                            (memo.object.1, None)
                        } else {
                            let module = index.module(&identity, &memo)?;
                            let key = unit_object_key(
                                emitter,
                                &identity,
                                &module,
                                &memo.builtins,
                                &imports,
                            )?;
                            (key, Some(module))
                        };
                        objects.push(object(
                            &layered,
                            &options,
                            object_key,
                            emitter,
                            &identity,
                            &imports,
                            || match decoded {
                                Some(module) => Ok(Cow::Owned(module)),
                                None => index.module(&identity, &memo).map(Cow::Owned),
                            },
                        )?);
                        let address = if reuse {
                            index.read.units[&memo_key]
                        } else {
                            store.put(&crate::encode(&Memo {
                                imports,
                                object: (emitter, object_key),
                                ..Arc::unwrap_or_clone(memo)
                            })?)?
                        };
                        kept.insert(memo_key, address);
                    }
                }
            }
            if let Some(index) = &self.index
                && kept != index.read.units
            {
                let written = UnitIndex {
                    schema: UNIT_INDEX_SCHEMA,
                    units: kept,
                };
                store.put_keyed_value(index.key, &written)?;
            }
            (objects, false, false)
        };
        let cleanup = if let Some(module) = cleanup {
            let id = cleanup_identity(&module);
            let k = key("hirsel.recipe-entry-cleanup.v1", &(emitter, root_body))?;
            objects.push(object(
                &store,
                &options,
                k,
                emitter,
                &id,
                &ViewImports::new(),
                || Ok(Cow::Borrowed(&module)),
            )?);
            Some(id.symbol())
        } else {
            None
        };
        drop(load);
        let launch = crate::native_entry::launch_plan(
            &entry.definition.to_string(),
            &abi.parameters,
            &options,
        )?;
        let plan = crate::native_entry::Plan::new(
            entry.symbol(),
            entry.definition.to_string(),
            &abi,
            cleanup,
            launch_digest_unused,
            &launch,
            &options,
        )?
        .with_place((is_place, activation), &options)?
        .with_store_teardown(options.store_teardown, self.addresses.keys())
        .with_release_sites(&release_sites, &release_debug_sites, &remarks)
        .with_foreign(&self.recipe.foreign_modules, Some(&self.link_archives))
        .with_manifest(manifest);
        if let Some(probe) = &memory {
            probe.sample("link", 0, 0);
        }
        let result = link_objects(
            &plan,
            &[],
            objects,
            &self.link_archives,
            None,
            &options,
            sources_digest,
            || Ok((sources.finish(), sources_key)),
            image,
            link,
            closed_image,
            counters,
            |_| Ok(0),
            address,
            || {
                Ok(Arc::unwrap_or_clone(self.addresses)
                    .into_iter()
                    .map(|(id, address)| (id, hirsel_core_ir::code_revision(address)))
                    .collect())
            },
            Some(assembly),
        )?;
        match result {
            Linked::Built(product) => {
                if let Some(probe) = &memory {
                    probe.sample("hand-off", 0, 0);
                }
                Ok(product)
            }
            Linked::Damaged(_, _, _) => Err(NativeStop::Link(
                "recipe object cache changed during link".into(),
            )),
        }
    }
}

pub fn parse_root(text: &str) -> Result<ContentHash, &'static str> {
    const ERROR: &str = "recipe hash must contain 64 lowercase hexadecimal digits";
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ERROR);
    }
    let mut hash = [0; 32];
    for (i, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| ERROR)?;
    }
    Ok(ContentHash(hash))
}

#[cfg(test)]
impl Publication {
    /// The B4 fixture installs a second version of the inline widening
    /// operation. The serialized body does not change, just the version
    /// binding and the backend's emitted constant in this closed fixture.
    pub(crate) fn bump_inline_builtin(&mut self, store: &CodeStore) {
        let unit = self
            .units
            .get_mut(
                &self
                    .recipe
                    .serve()
                    .expect("a checked recipe has main")
                    .identity,
            )
            .unwrap();
        let UnitModule::Decoded(module) = &mut unit.module else {
            unreachable!("the entry is prepared during publication");
        };
        let builtin = module.functions[0]
            .body
            .as_ref()
            .unwrap()
            .insts
            .iter()
            .filter_map(|instruction| match instruction {
                hirsel_core_ir::Inst::BuiltinUse { definition } => Some(definition),
                _ => None,
            })
            .position(|definition| definition.is_core("float.widen"))
            .unwrap();
        let mut old = 0;
        for instruction in module.functions[0].body.as_mut().unwrap().insts.iter_mut() {
            if let hirsel_core_ir::Inst::Const { bits, .. } = instruction
                && *bits == 7.0f32.to_bits() as u64
            {
                *bits = 8.0f32.to_bits() as u64;
                old += 1;
            }
        }
        assert_eq!(old, 1, "B4 modifies the designated inline input");
        assert_eq!(self.recipe.total_groups(), 1);
        let group_hash = if let Some(inline) = self.recipe.inline_groups.get_mut(0) {
            let Binding::Builtin(number) = &mut inline.slots[builtin] else {
                panic!("B4 expects the inline widening builtin");
            };
            assert_eq!(*number, unit.builtins[builtin]);
            *number += 1;
            unit.builtins[builtin] = *number;
            let hash = Group::hash(&inline.to_group().encode());
            inline.hash = hash;
            hash
        } else {
            let frame = crate::code_admission::read_stored_object(
                store,
                ObjectKind::Group,
                &self.recipe.groups[0],
                &Debit::unlimited(),
            )
            .unwrap();
            let mut group = Group::decode(&frame, &Debit::unlimited()).unwrap();
            assert_eq!(group.members.len(), 1);
            let Binding::Builtin(number) = &mut group.members[0].slots[builtin] else {
                panic!("B4 expects the inline widening builtin");
            };
            assert_eq!(*number, unit.builtins[builtin]);
            *number += 1;
            unit.builtins[builtin] = *number;
            let group = store.put(ObjectKind::Group, &group.encode()).unwrap();
            self.recipe.groups[0] = group;
            group.hash
        };
        let main = &mut self.recipe.exports[0];
        main.address = Group::member_address(group_hash, 0);
        Arc::make_mut(&mut self.addresses).insert(main.identity.clone(), main.address);
        self.root = store
            .put(ObjectKind::Recipe, &self.recipe.encode())
            .unwrap()
            .hash;
    }
}
