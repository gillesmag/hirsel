//! Link a Runner Place from the activation and factory projection of an admitted Serve.
use super::*;
use crate::code_admission::limits::local_admission_limits;
use crate::native::module::{activation, baseline_fma};
use hirsel_core_ir::decode::Debit;
use hirsel_mod::EntryRole;
use hirsel_native_link::module_link;

#[path = "place_image/cold.rs"]
mod cold;
use cold::{ColdBytes, ColdInput, PlaceInputs};

#[path = "place_image/class_install.rs"]
mod class_install;
pub(super) use class_install::Helpers;
use class_install::serving_recipe_from_root;
#[path = "place_image/runtime.rs"]
mod runtime;
use runtime::launch_plan;
pub use runtime::{read_packed_launch, read_serve_bindings, read_serve_services};
#[path = "place_image/describe.rs"]
mod describe;
pub use describe::evaluate_packed_describe;
#[path = "place_image/roots.rs"]
mod roots;
use roots::read_roots;

impl CheckProduct {
    pub fn has_placement(&self) -> bool {
        self.serving_selection.is_some()
    }

    /// Select dev's artifact from the checked Serve declaration. Executor selection
    /// and dev's places grants depend only on the entry bindings and target.
    pub fn dev_serving_plan(
        &self,
        entry: &DefPath,
        options: &NativeOptions,
    ) -> Result<(hirsel_core_net::LaunchPlan, ServingExecutor), NativeStop> {
        let parameters = &self.entry_decl(entry)?.parameters;
        let plan = crate::native_entry::launch_plan(&entry.to_string(), parameters, options)?;
        let executor = serving_executor(self.has_placement(), &plan);
        Ok((plan, executor))
    }
}

impl PlacePublication {
    pub fn assemble_place(
        self,
        store: &CodeStore,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        retained: Option<&mut PlaceLink>,
    ) -> Result<BuildProduct, NativeStop> {
        self.0.assemble_place(store, options, counters, retained)
    }
}

impl Publication {
    pub fn assemble_place(
        self,
        store: &CodeStore,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        mut retained: Option<&mut PlaceLink>,
    ) -> Result<BuildProduct, NativeStop> {
        let root = self.root();
        drop(self);
        crate::working_sets::finish_materialisation();
        let verified = match retained.as_deref_mut() {
            Some(link) => link.admission.admit(options.compiler, store, root)?,
            None => admit_local(
                options.compiler,
                store,
                root,
                &local_admission_limits(),
                &NativeSemantics,
            )?,
        };
        let published = retained.is_none().then_some(store);
        verified.assemble_place_from(options, counters, retained, published)
    }
}

/// The Place module a pack host serves the published release `root` from, or
/// None when the release serves in a dedicated process: the selection rule
/// says so, or the release cannot be a module (PACK-3 `Unsupported`).
pub fn packed_module(
    store: &CodeStore,
    root: ContentHash,
    limits: &crate::code_admission::AdmissionLimits,
    options: &NativeOptions,
) -> Result<Option<BuildProduct>, NativeStop> {
    let verified = admit_local(options.compiler, store, root, limits, &NativeSemantics)?;
    let plan = verified.launch_plan(options)?;
    if verified.serving_executor(&plan) != ServingExecutor::Packed {
        return Ok(None);
    }
    match verified.assemble_place_from(options, Default::default(), None, Some(store)) {
        Ok(product) => Ok(Some(product)),
        Err(NativeStop::Module(_)) => Ok(None),
        Err(stop) => Err(stop),
    }
}

/// The selection rule over a release's launch plan. A Program, a grant only a
/// process can hold, and a UDP or Unix-socket grant select a dedicated process. A Place's TCP Listen rule
/// does not: under the launcher the Front session replaces the Runner's own
/// listener.
fn serving_executor(place: bool, plan: &hirsel_core_net::LaunchPlan) -> ServingExecutor {
    use hirsel_core_ids::launch::GrantKind::{Compiler, Env, Exec, Foreign, Loader, Stdin};
    use hirsel_core_net::{AddressDirection, GrantRule};
    if !place {
        return ServingExecutor::Dedicated("Program");
    }
    if crate::native_entry::launch_config::cores(&plan.parameters).is_some_and(|n| n > 0) {
        return ServingExecutor::Dedicated("Cores");
    }
    for kind in [Exec, Foreign, Stdin, Env, Compiler, Loader] {
        if plan.has_kind(kind) {
            return ServingExecutor::Dedicated(hirsel_core_ids::launch::GRANT_NAMES[kind as usize]);
        }
    }
    for rule in &plan.net_rules {
        match rule {
            GrantRule::Address(rule)
                if matches!(
                    rule.direction(),
                    AddressDirection::UdpBind | AddressDirection::UdpSend
                ) =>
            {
                return ServingExecutor::Dedicated(rule.direction().word());
            }
            GrantRule::Unix(rule) => return ServingExecutor::Dedicated(rule.direction.word()),
            _ => {}
        }
    }
    if !hirsel_core_layout::Target::from_triple(&plan.target).is_some_and(|target| {
        target
            .admits(hirsel_core_layout::OutputKind::Module)
            .is_ok()
    }) {
        return ServingExecutor::Dedicated("target without module support");
    }
    ServingExecutor::Packed
}

#[cfg(test)]
#[path = "place_image/executor_laws.rs"]
mod executor_laws;

/// The executor a served release runs in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServingExecutor {
    /// Its own OS process.
    Dedicated(&'static str),
    /// An Execution in a pack host shared with other Places.
    Packed,
}

impl VerifiedRelease {
    pub fn prepare_recipe(&self) -> Result<Option<hirsel_mod::PrepareRecipe>, AdmissionError> {
        Ok(self.serving_recipe()?.map(|recipe| recipe.prepare_recipe()))
    }

    pub fn serving_recipe(&self) -> Result<Option<hirsel_mod::ServingRecipe>, AdmissionError> {
        self.serving_recipe_with_budget(&crate::code_admission::limits::local_budget().debit())
    }

    pub(crate) fn serving_recipe_with_budget(
        &self,
        budget: &Debit<'_>,
    ) -> Result<Option<hirsel_mod::ServingRecipe>, AdmissionError> {
        let main = self.recipe().serve().expect("admitted Serve");
        let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
            return Ok(None);
        };
        let (body, annex) = self.serve_body();
        serving_recipe_from_root(
            self.root(),
            self.recipe(),
            placement,
            &body.module,
            annex,
            budget,
        )
        .map(Some)
    }

    /// The grants this release's Serve entry starts with, from the admitted
    /// recipe. An executable's launch record and a Place module's serving
    /// factory are linked against the same plan.
    pub fn launch_plan(
        &self,
        options: &NativeOptions,
    ) -> Result<hirsel_core_net::LaunchPlan, NativeStop> {
        let (_, annex) = self.serve_body();
        launch_plan(self.recipe(), annex, options)
    }

    /// Where the launcher serves this release (launch.md "Serving executor").
    pub fn serving_executor(&self, plan: &hirsel_core_net::LaunchPlan) -> ServingExecutor {
        let main = self.recipe().serve().expect("admitted Serve");
        serving_executor(
            matches!(main.role, Role::Serve(wire::Serve::Place(_))),
            plan,
        )
    }

    /// The launcher and public module builder accept the same verified release.
    pub fn assemble_place_image(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        retained: Option<&mut PlaceLink>,
    ) -> Result<BuildProduct, NativeStop> {
        self.assemble_place_from(options, counters, retained, None)
    }

    fn assemble_place_from(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        retained: Option<&mut PlaceLink>,
        published: Option<&CodeStore>,
    ) -> Result<BuildProduct, NativeStop> {
        let library = installed_std_library(options.compiler);
        self.assemble_place_with(options, counters, retained, published, library.as_deref())
    }

    pub(crate) fn assemble_place_image_with(
        self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        retained: Option<&mut PlaceLink>,
        library: Option<&Path>,
    ) -> Result<BuildProduct, NativeStop> {
        self.assemble_place_with(options, counters, retained, None, library)
    }

    fn assemble_place_with(
        mut self,
        options: &NativeOptions,
        counters: crate::reach::ReachCounters,
        mut retained: Option<&mut PlaceLink>,
        published: Option<&CodeStore>,
        library: Option<&Path>,
    ) -> Result<BuildProduct, NativeStop> {
        let main = self.recipe().serve().expect("admitted Serve");
        let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
            return Err(NativeStop::Entry(
                "module requires a Place(binding) Serve".into(),
            ));
        };
        let placement = placement.clone();
        let serving_recipe = self.serving_recipe()?.expect("admitted Place");
        let (_, annex) = self.serve_body();
        let parameters = annex
            .1
            .as_deref()
            .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?
            .to_vec();
        let (mut options, decl) = launch_options(self.recipe(), &parameters, None, options)?;
        options.output_kind = OutputKind::Module;
        if options.backend == Backend::Llvm {
            options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        }
        let phase = crate::meter::trace::span("Place verified projection");
        let ordinary = self.place_bodies().expect("verified Place projection");
        let main = self
            .recipe()
            .serve()
            .expect("verified Serve")
            .identity
            .clone();
        let source = self.source();
        // Reuse the authenticated pack bytes through emission, decoding only
        // the chunks the current pass needs.
        let _hold = source.hold_request();
        let serving = self.serving(retained.is_some());
        let mut export = class_install::ordinary(&serving, &ordinary, &source);
        let helpers = class_install::project(
            &main,
            &placement,
            &self.recipe().toolchain,
            &serving,
            &source,
            &mut export,
            retained.as_deref_mut().map(|link| &mut link.helpers),
        )?;
        drop(serving);
        drop(phase);
        let root = self.root();
        let toolchain = self.recipe().toolchain.clone();
        let files = self.recipe().sources.clone();
        let packed_libraries = if options.backend == Backend::Llvm {
            packed_libraries(&options.target, &self.recipe().prepared)
        } else {
            Vec::new()
        };
        let body_source = (published.is_some() || retained.is_some()).then(|| Arc::clone(&source));
        drop(self);
        assemble_place_closure(
            root,
            &toolchain,
            &files,
            &placement,
            &serving_recipe,
            (&main, &helpers),
            export,
            &decl,
            options,
            counters,
            retained,
            body_source,
            None,
            (library, &packed_libraries),
        )
    }
}

#[expect(clippy::too_many_arguments, reason = "shared Place module assembler")]
fn assemble_place_closure(
    root: ContentHash,
    toolchain: &[hirsel_core_ids::PackageId],
    files: &[wire::SourceRow],
    placement: &wire::Placement,
    serving_recipe: &hirsel_mod::ServingRecipe,
    (main, [install, prepare, preflight]): (&Identity, &[Identity; 3]),
    export: crate::code_admission::ExportClosure<crate::code_admission::AdmittedModule>,
    decl: &EntryDecl,
    options: NativeOptions,
    mut counters: crate::reach::ReachCounters,
    mut retained: Option<&mut PlaceLink>,
    body_source: Option<Arc<crate::code_admission::BodySource>>,
    precomputed_facts: Option<BTreeMap<Identity, Arc<place_members::Facts>>>,
    (library, packed_libraries): (Option<&Path>, &[PathBuf]),
) -> Result<BuildProduct, NativeStop> {
    let memory = crate::assembly_memory::Probe::enabled();
    let schema = Some(serving_recipe.schema);
    let target = hirsel_core_layout::Target::from_triple(&options.target)
        .ok_or_else(|| NativeStop::Entry("unknown module target".into()))?;
    let environment =
        ContentHash::of_bytes(&crate::native::environment(&options, hirsel_mod::abi())?);
    let mut members =
        place_members::Members::new(retained.is_some() && options.backend != Backend::Llvm);
    let entry = &placement.factory.identity;
    let factory_unit = &export.units[entry];
    let declaration = factory_unit
        .annex
        .declaration()
        .expect("admitted factory declaration");
    let server_adapter_id = crate::program_exports::adapter_identity(entry);
    let root_ids = [
        entry,
        install,
        prepare,
        &server_adapter_id,
        &placement.activation.identity,
    ];
    let roots_key = key(
        "hirsel.place-roots.v1",
        &(
            decl,
            toolchain,
            root_ids.map(|id| (id, export.units[id].code.body.hash)),
        ),
    )?;
    let roots = match retained
        .as_deref()
        .and_then(|link| link.roots.clone())
        .filter(|roots| roots.key == roots_key)
    {
        Some(roots) => roots,
        None => Arc::new(read_roots(roots_key, decl, toolchain, &export, root_ids)?),
    };
    if let Some(link) = retained.as_deref_mut() {
        link.roots = Some(Arc::clone(&roots));
    }
    let launch = crate::native_entry::launch_plan(
        &entry.definition.to_string(),
        &roots.factory.parameters,
        &options,
    )?;
    let plan = crate::native_entry::Plan::new(
        entry.symbol(),
        entry.definition.to_string(),
        &roots.factory,
        None,
        false,
        &launch,
        &options,
    )?;
    let private_plan = |id: &Identity, abi| {
        crate::native_entry::Plan::new(
            id.symbol(),
            id.definition.to_string(),
            abi,
            None,
            false,
            &launch,
            &options,
        )
    };
    let install_plan = private_plan(install, &roots.install)?;
    let prepare_plan = private_plan(prepare, &roots.prepare)?;
    let prepare_recipe = serving_recipe.prepare_recipe();
    let wrapper = members.support(
        retained.as_deref(),
        key(
            "hirsel.place-entries.v1",
            &(
                target.triple(),
                &plan,
                &install_plan,
                &prepare_plan,
                preflight,
            ),
        )?,
        || {
            plan.emit_place_entries(target, &install_plan, &prepare_plan, &preflight.symbol())
                .map_err(|e| e.to_string())
        },
    )?;
    let link_roots = [
        module_link::Root {
            role: EntryRole::Activation,
            identity: Some(placement.registration.identity.digest()),
            symbol: &roots.activation_symbol,
            descriptor: Some(&roots.activation_descriptor),
            signature: roots.activation_signature,
            waits: false,
        },
        module_link::Root {
            role: EntryRole::ServingFactory,
            identity: Some(entry.digest()),
            symbol: hirsel_mod::SERVING_FACTORY,
            descriptor: Some(&roots.server_descriptor),
            signature: declaration.adapter,
            waits: declaration.waits,
        },
        module_link::Root {
            role: EntryRole::ClassInstall,
            identity: Some(serving_recipe.install.member),
            symbol: hirsel_mod::CLASS_INSTALL,
            descriptor: None,
            signature: serving_recipe.install.signature,
            waits: serving_recipe.install.waits,
        },
        module_link::Root {
            role: EntryRole::Prepare,
            identity: Some(prepare_recipe.entry.member),
            symbol: hirsel_mod::PREPARE,
            descriptor: None,
            signature: prepare_recipe.entry.signature,
            waits: prepare_recipe.entry.waits,
        },
    ];
    let header = hirsel_mod::Header {
        target,
        backend: match options.backend {
            Backend::Cranelift => hirsel_mod::Backend::Cranelift,
            Backend::Llvm => hirsel_mod::Backend::Llvm,
        },
        policy: u64::from(options.recording),
        abi: hirsel_mod::abi(),
        compiler: options.compiler.0,
        coreir: root,
        text_align: 64,
        data_align: 64,
        density: options.backend.density(),
    };
    let mut table = module_link::Binding {
        schema,
        prepare: Some(prepare_recipe.entry.descriptor),
        class_install: Some(serving_recipe.install.descriptor.clone()),
        ..Default::default()
    };
    let store = Store::cas(&options.cas)?;
    let revisions = export
        .addresses
        .iter()
        .map(|(id, address)| {
            (
                hirsel_core_ir::revision_symbol(id.digest()),
                hirsel_core_ir::code_revision(*address).0,
            )
        })
        .collect::<Vec<_>>();
    drop(export.addresses);
    let (objects, symbols, sites, compiled, use_retained) = if options.backend == Backend::Llvm {
        let phase = crate::meter::trace::span("Place partitioned LLVM emission");
        let mut ordered: Vec<_> = export.units.into_iter().collect();
        ordered.sort_by_key(|(_, unit)| unit.code.pack);
        let mut units: BTreeMap<Identity, Unit> = BTreeMap::new();
        let mut entered = vec![
            entry.clone(),
            placement.activation.identity.clone(),
            server_adapter_id,
            install.clone(),
            prepare.clone(),
            preflight.clone(),
        ];
        for (identity, unit) in ordered {
            if unit.has_pack_exports {
                let module = unit.module.transient();
                activation::collect_bindings(&module, &mut table)?;
                if &identity != entry {
                    entered.push(identity.clone());
                }
            }
            let module = if unit.module.is_owned() {
                UnitModule::Decoded(Box::new(unit.module.into_module()))
            } else {
                UnitModule::Admitted(Arc::new(unit.module))
            };
            let values: crate::instances::Bindings = (!unit.values.is_empty()).then(|| {
                unit.values
                    .into_iter()
                    .map(|(path, v)| (path, Arc::unwrap_or_clone(v)))
                    .collect()
            });
            units.insert(
                identity,
                Unit {
                    code: unit.code,
                    module,
                    values,
                    annex: Arc::clone(unit.annex.shared()),
                    builtins: unit.builtins,
                    memo: None,
                    coverage: None,
                },
            );
        }
        if let Some(source) = &body_source {
            source.clear_pack_cache();
        }
        drop(body_source);
        drop(phase);
        let phase = crate::meter::trace::span("Place std selection and lowering");
        entered.sort();
        entered.dedup();
        let std = match crate::native::std_release::packed_library_side(
            &units,
            packed_libraries,
            files,
            &options,
            &entered,
        )? {
            Some(side) => side,
            None => std_side(&units, entry, library, &options, files)?,
        };
        counters.std_lowered = std.lowered;
        drop(phase);
        let phase = crate::meter::trace::span("Place bind program sites");
        units.retain(|identity, _| {
            identity == entry || entered.contains(identity) || !std.roots.contains(identity)
        });
        #[cfg(any(test, feature = "native-test-fixtures"))]
        crate::native::std_release::residual_roots(units.keys());
        crate::working_sets::release_unused_pages();
        let Bindings {
            sources,
            key: sources_key,
            ..
        } = bind_annexes(
            &mut units,
            &BTreeMap::new(),
            &std.points,
            files,
            true,
            Some(Some(std.key)),
        )?;
        let codegen = key(
            "hirsel.place-release-program.v1",
            &(
                root,
                std.key,
                std.lent_key(),
                environment,
                options.instance_limit,
                &entered,
                &prepare_plan,
            ),
        )?;
        drop(phase);
        let emitted = release::release_objects(
            units,
            entry,
            std,
            &options,
            (hirsel_mod::abi(), Some(codegen), &entered),
            &store,
            false,
        )?;
        let phase = crate::meter::trace::span("Place collect program sites");
        let mut ranges = Vec::with_capacity(emitted.objects.len());
        let mut keys = Vec::with_capacity(emitted.objects.len());
        let mut compiled = 0usize;
        for object in emitted.objects {
            compiled += usize::from(object.compiled);
            keys.push((object.identity, object.check));
            ranges.push(object.range.expect("a staged release object"));
        }
        let read = |index: usize| ranges[index].read();
        let (runtime_sources, _) = sources.runtime(sources_key, &keys, read)?;
        drop(sources);
        drop(phase);
        let phase = crate::meter::trace::span("Place carriers and sites");
        let sites = crate::native_entry::encode_module_sources(&runtime_sources)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = crate::native_entry::emit_module_support_with_sites(
            target,
            &runtime_sources,
            &emitted.release_sites,
            &[],
        )
        .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = members
            .reads
            .decode_shared(Arc::from(symbols))
            .map_err(NativeStop::Module)?;
        drop(phase);
        let objects = ranges.into_iter().map(ColdInput::Prepared).collect();
        (PlaceInputs::Cold(objects), symbols, sites, compiled, false)
    } else {
        let phase = crate::meter::trace::span("Place member emission");
        let facts: Vec<_> = if let Some(mut precomputed) = precomputed_facts {
            export
                .units
                .iter()
                .map(|(id, unit)| match precomputed.remove(id) {
                    Some(facts) => Ok(facts),
                    None => members.facts(retained.as_deref(), unit.code.body.hash, &unit.module),
                })
                .collect::<Result<_, NativeStop>>()?
        } else {
            members.facts_all(retained.as_deref(), &export.units)?
        };
        let contracts = members.contracts(retained.as_deref(), &export.units, &facts)?;
        if let Some(source) = &body_source {
            source.clear_pack_cache();
        }
        for facts in &facts {
            activation::merge_bindings(&mut table, &facts.bindings)?;
        }
        let units = export
            .units
            .into_iter()
            .zip(&facts)
            .enumerate()
            .map(|(index, ((identity, unit), facts))| (index, identity, unit, &**facts))
            .collect();
        let placed = members.units(
            retained.as_deref(),
            environment,
            (&store, body_source.as_deref()),
            units,
            &options,
            &contracts,
        )?;
        drop(body_source);
        drop(facts);
        drop(contracts);
        let mut objects = Vec::with_capacity(placed.len());
        let bound = placed
            .into_iter()
            .map(|(identity, member, sites)| {
                objects.push(member);
                (identity, sites)
            })
            .collect();
        drop(phase);
        let phase = crate::meter::trace::span("Place carriers and sites");
        let sources = place_members::ProjectionSources::for_members(
            retained.as_deref_mut().and_then(|link| link.sources.take()),
            target,
            bound,
            files,
            &members.reads,
        )?;
        let symbols = sources.table.clone();
        let sites = if let Some(link) = retained.as_deref_mut() {
            let bytes = sources.encoded.clone();
            link.sources = Some(sources);
            bytes
        } else {
            sources.encoded
        };
        drop(phase);
        (
            PlaceInputs::Members(objects),
            symbols,
            sites,
            members.emitted,
            true,
        )
    };
    let carriers = members.revision_carriers(
        if use_retained {
            retained.as_deref_mut()
        } else {
            None
        },
        target,
        &revisions,
    )?;
    drop(revisions);
    let baseline = if let Some(bytes) = baseline_fma(target) {
        let key = key("hirsel.place-baseline.v1", &target.triple())?;
        Some(members.support(
            if use_retained {
                retained.as_deref()
            } else {
                None
            },
            key,
            || Ok(bytes.to_vec()),
        )?)
    } else {
        None
    };
    let map_link_err = |reason: String| {
        if let Some(symbol_name) = reason.strip_prefix("the release reaches ")
            && let Some(row) = hirsel_mod::row(symbol_name)
            && !hirsel_mod::Mask::PROVIDER.admits_row(row, true)
        {
            let (symbol, class) = hirsel_mod::ROWS[row as usize];
            return NativeStop::Pack7 {
                row,
                symbol,
                class: crate::native::placement::class_name(class),
            };
        }
        NativeStop::Module(reason)
    };
    let phase = crate::meter::trace::span("Place link and encode");
    let (file, identity, write_error, placement_summary) = if use_retained
        && let Some(link) = retained.as_deref_mut()
    {
        let mut inputs = vec![carriers, symbols, wrapper];
        if let Some(baseline) = baseline {
            inputs.push(baseline);
        }
        match objects {
            PlaceInputs::Members(placed) => {
                for member in placed {
                    inputs.push(
                        member
                            .as_loaded()
                            .expect("retained Place inputs are loaded")
                            .clone(),
                    );
                }
            }
            PlaceInputs::Cold(_) => unreachable!("retained Place link never uses cold inputs"),
        }
        inputs.extend(members.glue.values().map(|member| {
            member
                .as_loaded()
                .expect("retained Place glue is loaded")
                .clone()
        }));
        if let Some(probe) = &memory {
            probe.sample("link", 0, 0);
        }
        module_link::link_members_in_place(
            header,
            &inputs,
            &link_roots,
            sites,
            Some(table),
            &mut link.layout,
        )
        .map_err(map_link_err)?;
        drop(inputs);
        let linked = link.layout.image().expect("retained link holds image");
        crate::native::placement::check_serving_pack7_imports(&linked.imports)?;
        let placement_summary = crate::native::placement::ModulePlacement::place_from_parts(
            &linked.imports,
            &linked.entries,
            placement,
            &main.definition,
        );
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&options.output);
        let (file, identity, write_error) = match opened {
            Ok(mut file) => {
                let dirty = link.layout.dirty();
                let out = linked.write_and_digest_over_ref(&mut file, &mut link.written, dirty);
                if let (Ok(_), Some(state)) = (&out, &link.written) {
                    link.layout.record_written(state.id());
                }
                match out {
                    Ok(written) => (Some(file), written.digest, None),
                    Err(error) => {
                        drop(file);
                        let _ = std::fs::remove_file(&options.output);
                        (None, ContentHash::default(), Some(error))
                    }
                }
            }
            Err(error) => {
                let identity = hirsel_mod::digest(&linked.encode_ref());
                (None, identity, Some(error))
            }
        };
        (file, identity, write_error, placement_summary)
    } else {
        let mut cold_inputs = vec![
            ColdInput::Raw(carriers.raw_bytes(), true),
            ColdInput::Raw(symbols.raw_bytes(), true),
            ColdInput::Raw(wrapper.raw_bytes(), true),
        ];
        drop((carriers, symbols, wrapper));
        if let Some(baseline) = baseline {
            cold_inputs.push(ColdInput::Raw(baseline.raw_bytes(), true));
            drop(baseline);
        }
        match objects {
            PlaceInputs::Cold(raw) => cold_inputs.extend(raw),
            PlaceInputs::Members(placed) => {
                cold_inputs.extend(placed.into_iter().map(ColdInput::from_place_member));
            }
        }
        cold_inputs.extend(
            std::mem::take(&mut members.glue)
                .into_values()
                .map(ColdInput::from_place_member),
        );
        // Flush pending emitted blobs into immutable read-only mapped packs before
        // linking so `store.pending` releases its heap buffer and streaming reads
        // borrow straight from mapped pack bytes without copying.
        store.commit()?;
        crate::working_sets::release_unused_pages();
        let observed_once: Vec<std::sync::atomic::AtomicBool> = if members.reads.is_observing() {
            (0..cold_inputs.len())
                .map(|_| std::sync::atomic::AtomicBool::new(false))
                .collect()
        } else {
            Vec::new()
        };
        if let Some(probe) = &memory {
            probe.sample("link", 0, 0);
        }
        let linked = module_link::link_streaming(
            header,
            cold_inputs.len(),
            |index| {
                let (raw, already_observed) = match &cold_inputs[index] {
                    ColdInput::Raw(bytes, observed) => {
                        (ColdBytes::Raw(Arc::clone(bytes)), *observed)
                    }
                    ColdInput::Prepared(range) => {
                        let bytes = range.read().map_err(|error| error.to_string())?;
                        (ColdBytes::Read(bytes), false)
                    }
                    ColdInput::Blob(bare) => {
                        let entry = store
                            .get_blob(*bare)
                            .map_err(|e| e.to_string())?
                            .ok_or_else(|| {
                                format!("missing stored Place object {}", bare.address)
                            })?;
                        (ColdBytes::Entry(entry), false)
                    }
                };
                if !already_observed
                    && let Some(flag) = observed_once.get(index)
                    && !flag.swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    members.reads.observe(raw.as_ref());
                }
                Ok(raw)
            },
            &link_roots,
            sites,
            Some(table),
        )
        .map_err(map_link_err)?;
        drop(cold_inputs);
        crate::working_sets::release_unused_pages();
        crate::native::placement::check_serving_pack7_imports(&linked.imports)?;
        let placement_summary = crate::native::placement::ModulePlacement::place_from_parts(
            &linked.imports,
            &linked.entries,
            placement,
            &main.definition,
        );
        let opened = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&options.output);
        let (file, identity, write_error) = match opened {
            Ok(mut file) => match linked.write_and_digest(&mut file) {
                Ok(written) => (Some(file), written.digest, None),
                Err(error) => {
                    drop(file);
                    let _ = std::fs::remove_file(&options.output);
                    (None, ContentHash::default(), Some(error))
                }
            },
            Err(error) => {
                let identity = hirsel_mod::digest(&linked.encode());
                (None, identity, Some(error))
            }
        };
        (file, identity, write_error, placement_summary)
    };
    if retained.is_none() {
        crate::working_sets::release_unused_pages();
    }
    drop(phase);
    if use_retained && let Some(reason) = retained.as_deref().and_then(|link| link.layout.refusal())
    {
        crate::meter::trace::mark("Place full link, because:");
        crate::meter::trace::mark(reason);
    }
    let summary = if let Some(file) = file {
        drop(file);
        Some(placement_summary)
    } else {
        None
    };
    counters.source_map_rebased = 0;
    members.reads.report();
    let product = BuildProduct {
        debug_file: None,
        private_variants: 0,
        executable: options.output.clone(),
        identity,
        address: placement.activation.address,
        recipe: Some(root),
        assembly: None,
        placement: summary,
        revision: hirsel_core_ir::code_revision(placement.activation.address),
        compiled,
        linked: true,
        observation_mode: false,
        debug_lines: options.debug_lines,
        reach: counters,
        coverage: None,
    };
    match write_error {
        None => {
            if use_retained && let Some(retained) = retained {
                members.retain(retained, environment);
            }
            if let Some(probe) = &memory {
                probe.sample("hand-off", 0, 0);
            }
            Ok(product)
        }
        Some(error) => Err(NativeStop::Output {
            product: Box::new(product),
            error,
        }),
    }
}

fn installed_std_library(compiler: hirsel_core_ids::CompilerIdentity) -> Option<PathBuf> {
    let executable = hirsel_host_tools::compiler_executable().ok()?;
    let installed = crate::installation::Installed::discover(&executable).ok()??;
    installed
        .product(compiler, "std")
        .ok()?
        .map(|image| image.store_root())
}

fn packed_libraries(target: &str, prepared: &[ContentHash]) -> Vec<PathBuf> {
    if prepared.is_empty() {
        return Vec::new();
    }
    hirsel_host_tools::compiler_executable()
        .and_then(|path| crate::installation::Installed::discover(&path))
        .ok()
        .flatten()
        .map_or_else(Vec::new, |install| {
            install.packed_library_directories(target, prepared)
        })
}

pub use hirsel_core_eval::PlaceProgram as EvaluatorPlace;
#[cfg(unix)]
pub use hirsel_core_eval::ServingInput;

#[path = "place_image/evaluator.rs"]
mod evaluator;
