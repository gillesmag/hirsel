//! Link a Runner Place from the activation and factory projection of an admitted Serve.
use super::*;
use crate::code_admission::limits::local_admission_limits;
use crate::native::module::{activation, baseline_fma};
use hirsel_mod::EntryRole;
use hirsel_native_link::module_link;

#[path = "place_image/cold.rs"]
mod cold;
use cold::{ColdBytes, ColdInput, PlaceInputs, ReadOnlyMap};

#[path = "place_image/class_install.rs"]
mod class_install;
use class_install::serving_recipe_from_root;
#[path = "place_image/runtime.rs"]
mod runtime;
use runtime::launch_plan;
pub use runtime::{read_packed_launch, read_serve_services};
#[path = "place_image/describe.rs"]
mod describe;

impl CheckProduct {
    pub fn has_placement(&self) -> bool {
        self.serving_selection.is_some()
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
        let verified = match retained.as_deref_mut().filter(|_| store.is_cache()) {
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
    if verified.serving_executor(&plan) == ServingExecutor::Dedicated {
        return Ok(None);
    }
    match verified.assemble_place_from(options, Default::default(), None, Some(store)) {
        Ok(product) => Ok(Some(product)),
        Err(NativeStop::Module(_)) => Ok(None),
        Err(stop) => Err(stop),
    }
}

/// The selection rule over a release's launch plan. A Program, a grant only a
/// process can hold, a Dir named through the process's surroundings, and a UDP
/// or Unix-socket bind select a dedicated process. A Place's TCP Listen rule
/// does not: under the launcher the Front session replaces the Runner's own
/// listener.
fn serving_executor(place: bool, plan: &hirsel_core_net::LaunchPlan) -> ServingExecutor {
    use hirsel_core_ir::release_recipe::GrantKind::{
        Compiler, Cred, Env, Exec, Foreign, Loader, Secret, Stdin,
    };
    use hirsel_core_net::{AddressDirection, GrantRule, UnixDirection};
    let process_kind = [Stdin, Env, Secret, Foreign, Exec, Cred, Compiler, Loader]
        .into_iter()
        .any(|kind| {
            let kind = kind as u8;
            plan.grant_mask & (1 << kind) != 0 || plan.parameters.iter().any(|p| p.kind == kind)
        });
    let ambient_directory = plan.directories.iter().any(|slot| {
        slot.strip_prefix(hirsel_core_ids::launch::READ_ONLY_DIR_PREFIX)
            .unwrap_or(slot)
            .starts_with('\0')
    });
    let binds = plan.net_rules.iter().any(|rule| match rule {
        GrantRule::Address(rule) => rule.direction() == AddressDirection::UdpBind,
        GrantRule::Unix(rule) => {
            matches!(rule.direction, UnixDirection::Listen | UnixDirection::Bind)
        }
        GrantRule::Tls(_) | GrantRule::TlsClient(_) | GrantRule::Resolve(_) => false,
    });
    if place && !process_kind && !ambient_directory && !binds {
        ServingExecutor::Packed
    } else {
        ServingExecutor::Dedicated
    }
}

#[cfg(test)]
#[path = "place_image/executor_laws.rs"]
mod executor_laws;

/// The executor a served release runs in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServingExecutor {
    /// Its own OS process.
    Dedicated,
    /// An Execution in a pack host shared with other Places.
    Packed,
}

impl VerifiedRelease {
    pub fn serving_recipe(&self) -> Result<Option<hirsel_mod::ServingRecipe>, AdmissionError> {
        self.serving_recipe_with_budget(&Debit::unlimited())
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
        retained: Option<&mut PlaceLink>,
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
            options.optimize = true;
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
        let serving = self.serving();
        let mut export = class_install::ordinary(&serving, &ordinary, &source);
        let install = class_install::project(
            &main,
            &placement,
            &self.recipe().toolchain,
            &serving,
            &source,
            &mut export,
        )?;
        drop(serving);
        drop(phase);
        let root = self.root();
        let toolchain = self.recipe().toolchain.clone();
        let body_source = published.map(|_| self.source());
        drop(self);
        assemble_place_closure(
            root,
            &toolchain,
            &placement,
            &serving_recipe,
            (&main, &install),
            export,
            &decl,
            options,
            counters,
            retained,
            body_source,
            None,
            library,
        )
    }
}

#[expect(clippy::too_many_arguments, reason = "shared Place module assembler")]
fn assemble_place_closure(
    root: ContentHash,
    toolchain: &[hirsel_core_ids::PackageId],
    placement: &wire::Placement,
    serving_recipe: &hirsel_mod::ServingRecipe,
    (main, install): (&Identity, &Identity),
    export: crate::code_admission::ExportClosure<crate::code_admission::AdmittedModule>,
    decl: &EntryDecl,
    options: NativeOptions,
    mut counters: crate::reach::ReachCounters,
    mut retained: Option<&mut PlaceLink>,
    body_source: Option<Arc<crate::code_admission::BodySource>>,
    precomputed_facts: Option<BTreeMap<Identity, Arc<place_members::Facts>>>,
    library: Option<&Path>,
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
        .3
        .as_ref()
        .expect("admitted factory declaration");
    let factory = factory_unit.module.module();
    let (abi, cleanup) = super::super::bound_entry_abi(decl, &entry.definition, factory, FuncId(0))
        .map_err(NativeStop::Entry)?;
    if !decl.exit || cleanup.is_some() {
        return Err(NativeStop::Entry(
            "serving factory must return Result[(), Exit]".into(),
        ));
    }
    let launch =
        crate::native_entry::launch_plan(&entry.definition.to_string(), &abi.parameters, &options)?;
    let plan = crate::native_entry::Plan::new(
        entry.symbol(),
        entry.definition.to_string(),
        &abi,
        None,
        false,
        &launch,
        &options,
    )?;
    let error = |msg: String| NativeStop::Link(format!("Place module: {msg}"));
    let install_module = export.units[install].module.module();
    let (install_abi, cleanup) =
        super::super::bound_entry_abi(decl, &install.definition, install_module, FuncId(0))
            .map_err(NativeStop::Entry)?;
    if cleanup.is_some() {
        return Err(NativeStop::Entry(
            "class Install must return Result[(), Exit]".into(),
        ));
    }
    let install_plan = crate::native_entry::Plan::new(
        install.symbol(),
        install.definition.to_string(),
        &install_abi,
        None,
        false,
        &launch,
        &options,
    )?;
    let wrapper = members.support(
        retained.as_deref(),
        key(
            "hirsel.place-entries.v1",
            &(
                target.triple(),
                &plan,
                &install_plan,
                EntryRole::ClassInstall as u32,
            ),
        )?,
        || {
            plan.emit_place_entries(target, &install_plan)
                .map_err(|e| e.to_string())
        },
    )?;
    let server_adapter_id = crate::program_exports::adapter_identity(entry);
    let server_adapter = export.units[&server_adapter_id].module.module();
    let server_descriptor =
        server_adapter.descriptor_symbol(FuncId(0), &server_adapter.link_symbols()[0]);
    let binder = export.units[&placement.activation.identity].module.module();
    let registration = crate::placement::activation_registration(
        binder,
        |p| toolchain.binary_search(p).is_ok(),
        &Debit::unlimited(),
    )
    .map_err(AdmissionError::from)?
    .expect("verified activation");
    let symbols = binder.link_symbols();
    let descriptor = binder.descriptor_symbol(
        registration.function,
        &symbols[registration.function.index()],
    );
    let roots = [
        module_link::Root {
            role: EntryRole::Activation,
            identity: Some(placement.registration.identity.digest()),
            symbol: &symbols[0],
            descriptor: Some(&descriptor),
            signature: normal::signature(binder, registration.function),
            waits: false,
        },
        module_link::Root {
            role: EntryRole::ServingFactory,
            identity: Some(entry.digest()),
            symbol: hirsel_mod::SERVING_FACTORY,
            descriptor: Some(&server_descriptor),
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
    };
    let mut table = module_link::Binding {
        schema,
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
            placement.activation.identity.clone(),
            server_adapter_id,
            install.clone(),
        ];
        for (identity, unit) in ordered {
            let module = if unit.module.is_owned() {
                Cow::Borrowed(unit.module.module())
            } else {
                Cow::Owned(unit.module.decode_fresh())
            };
            activation::collect_bindings(&module, &mut table)?;
            if &identity != entry
                && module
                    .functions
                    .iter()
                    .any(|f| f.pack_export && f.body.is_some())
            {
                entered.push(identity.clone());
            }
            drop(module);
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
                    annex: unit.annex,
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
        let std = std_side(&units, entry, library, &options)?;
        counters.std_lowered = std.lowered;
        entered.sort();
        entered.dedup();
        units.retain(|identity, _| {
            identity == entry || entered.contains(identity) || !std.roots.contains(identity)
        });
        crate::working_sets::release_unused_pages();
        let Bindings {
            sources,
            key: sources_key,
            ..
        } = bind_annexes(
            &mut units,
            &BTreeMap::new(),
            &std.points,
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
                EntryRole::ClassInstall as u32,
            ),
        )?;
        let emitted = release::release_objects(
            units,
            entry,
            std,
            &options,
            (hirsel_mod::abi(), Some(codegen), &entered),
            &store,
            false,
        )?;
        let mut raw_members = Vec::with_capacity(emitted.objects.len());
        let mut keys = Vec::with_capacity(emitted.objects.len());
        let mut compiled = 0usize;
        for object in emitted.objects {
            compiled += usize::from(object.compiled);
            let bytes = object.bytes.expect("a held release object");
            keys.push((object.identity, object.check));
            raw_members.push(bytes);
        }
        let (sources, _) =
            crate::native_entry::runtime_sources(&sources, sources_key, &raw_members, &keys)?;
        drop(phase);
        let phase = crate::meter::trace::span("Place carriers and sites");
        let sites = crate::native_entry::encode_module_sources(&sources)
            .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = crate::native_entry::emit_module_support_with_sites(
            target,
            &sources,
            &emitted.release_sites,
            &[],
        )
        .map_err(|e| NativeStop::Module(e.to_string()))?;
        let symbols = members
            .reads
            .decode_shared(Arc::from(symbols))
            .map_err(NativeStop::Module)?;
        drop(phase);
        let objects: Vec<ColdInput> = raw_members
            .into_iter()
            .map(|bytes| ColdInput::Raw(bytes, false))
            .collect();
        (PlaceInputs::Cold(objects), symbols, sites, compiled, false)
    } else {
        let mut bound = BTreeMap::new();
        let phase = crate::meter::trace::span("Place member emission");
        let mut objects = Vec::with_capacity(export.units.len());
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
            // Each packed chunk is opened once. A hit needs only its body hash,
            // and a miss holds a decoding just long enough to derive its facts.
            let mut ordered: Vec<_> = export.units.values().enumerate().collect();
            ordered.sort_by_key(|(_, unit)| unit.code.pack);
            let mut slots = vec![None; export.units.len()];
            for (index, unit) in ordered {
                let fact = members.facts(retained.as_deref(), unit.code.body.hash, &unit.module)?;
                slots[index] = Some(fact);
            }
            slots
                .into_iter()
                .map(|slot| slot.expect("every unit fact computed"))
                .collect()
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
            .map(|((identity, unit), facts)| (identity, unit, &**facts))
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
        for (identity, member, sites) in placed {
            objects.push(member);
            bound.insert(identity, sites);
        }
        drop(phase);
        let phase = crate::meter::trace::span("Place carriers and sites");
        // Preserve the full file/coordinate table. Only native inputs can name
        // its absolute symbols; the revision carriers define data words alone.
        let names = if retained.is_some() {
            let inputs = objects.iter().chain(members.glue.values()).map(|member| {
                member
                    .as_loaded()
                    .expect("retained Place member")
                    .raw_bytes()
            });
            Some(crate::native_entry::place_site_symbols(
                inputs
                    .chain(std::iter::once(wrapper.raw_bytes()))
                    .chain(baseline_fma(target).map(Arc::from)),
            )?)
        } else {
            None
        };
        let sources = place_members::ProjectionSources::for_members(
            retained.as_deref_mut().and_then(|link| link.sources.take()),
            target,
            bound,
            names,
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
    let linked = if use_retained && retained.is_some() {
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
        let linked = module_link::link_members(
            header,
            &inputs,
            &roots,
            sites,
            Some(table),
            retained.as_deref_mut().map(|r| &mut r.layout),
        )
        .map_err(map_link_err)?;
        drop(inputs);
        linked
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
            &roots,
            sites,
            Some(table),
        )
        .map_err(map_link_err)?;
        drop(cold_inputs);
        crate::working_sets::release_unused_pages();
        linked
    };
    crate::native::placement::check_serving_pack7_imports(&linked.imports)?;
    let opened = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&options.output);
    let (file, identity, write_error) = match opened {
        Ok(mut file) => match linked.write_and_digest(&mut file) {
            Ok(identity) => (Some(file), identity, None),
            Err(error) => {
                drop(file);
                let _ = std::fs::remove_file(&options.output);
                (None, ContentHash::default(), Some(error))
            }
        },
        Err(error) => {
            let identity = linked
                .write_and_digest(&mut std::io::sink())
                .unwrap_or_default();
            (None, identity, Some(error))
        }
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
        let phase = crate::meter::trace::span("Place parse and digest");
        let mapped = ReadOnlyMap::open(&file).map_err(|e| {
            let _ = std::fs::remove_file(&options.output);
            error(e.to_string())
        })?;
        let parsed = hirsel_mod::Module::parse(mapped.bytes())
            .map_err(|e| error(format!("{e:?}")))
            .and_then(|module| {
                crate::native::placement::check_serving_pack7(&module)?;
                Ok(crate::native::placement::ModulePlacement::place(
                    &module,
                    placement,
                    &main.definition,
                ))
            });
        drop(mapped);
        drop(file);
        drop(phase);
        match parsed {
            Ok(summary) => Some(summary),
            Err(stop) => {
                let _ = std::fs::remove_file(&options.output);
                return Err(stop);
            }
        }
    } else {
        None
    };
    counters.source_map_rebased = 0;
    members.reads.report();
    let product = BuildProduct {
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

pub use hirsel_core_eval::PlaceProgram as EvaluatorPlace;
#[cfg(unix)]
pub use hirsel_core_eval::ServingInput;

impl VerifiedRelease {
    pub fn evaluator_place(mut self) -> Result<EvaluatorPlace, NativeStop> {
        let root = self.root();
        let Role::Serve(wire::Serve::Place(place)) =
            &self.recipe().serve().expect("admitted Serve").role
        else {
            return Err(NativeStop::Entry(
                "evaluator requires a Place(binding) Serve".into(),
            ));
        };
        let place = place.clone();
        let mut export = self
            .place_image(|body| body.into_module())
            .expect("admitted Place");
        drop(self);
        let mut table = module_link::Binding::default();
        let factory_id = export.units[&place.factory.identity]
            .module
            .code_identity(FuncId(0));
        let mut units = Vec::with_capacity(export.units.len());
        for (identity, unit) in &mut export.units {
            bind_module(&mut unit.module, &unit.annex, None);
            activation::collect_bindings(&unit.module, &mut table)?;
            units.push((
                identity,
                std::borrow::Cow::Owned(std::mem::take(&mut unit.module)),
                FuncId(0),
            ));
        }
        let (module, activation) =
            hirsel_core_materialize::join_units(units, &place.activation.identity)
                .map_err(NativeStop::Link)?;
        let functions: BTreeMap<_, _> = module
            .functions
            .iter()
            .enumerate()
            .filter(|(_, function)| function.body.is_some())
            .map(|(i, _)| {
                let f = FuncId(i as u32);
                (module.code_identity(f), f)
            })
            .collect();
        let resolve = |identity: ContentHash| {
            functions
                .get(&identity)
                .copied()
                .ok_or_else(|| NativeStop::Entry(format!("missing checked Place body {identity}")))
        };
        let factory = resolve(factory_id)?;
        let [fact, key, release] = table.accessors;
        let accessor = |id: Option<ContentHash>| {
            resolve(id.ok_or_else(|| NativeStop::Entry("missing Place accessor".into()))?)
        };
        let accessors = [accessor(fact)?, accessor(key)?, accessor(release)?];
        let handoff = table
            .handoff
            .map(|(id, input, _)| {
                if Some(input) != table.table_type {
                    return Err(NativeStop::Entry(
                        "serving factory requires another registration type".into(),
                    ));
                }
                resolve(id)
            })
            .transpose()?;
        let revisions = export
            .addresses
            .iter()
            .map(|(id, address)| (id.digest(), hirsel_core_ir::code_revision(*address)))
            .collect();
        // SAFETY: place_image projected the verified release and the join
        // used exactly its assembly units. Every index above resolves a closed
        // identity in that same join, including the transfer's table type.
        Ok(unsafe {
            EvaluatorPlace::from_verified(
                root, module, activation, factory, accessors, revisions, handoff,
            )
        })
    }
}
