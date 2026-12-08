//! Runtime-release helpers for single-decode packed Place module assembly and
//! service inspection without compiling a standalone ELF.
use super::*;
use crate::code_admission::{AdmittedModule, AssemblyUnit, BodySource, ExportClosure};

#[cfg(test)]
#[path = "runtime_laws.rs"]
mod laws;

impl crate::code_admission::RuntimeRelease {
    pub fn serves_place(&self) -> bool {
        let main = self.recipe.serve().expect("verified main");
        matches!(main.role, Role::Serve(wire::Serve::Place(_)))
    }

    /// The bound grants and their names from the admitted Serve declaration.
    pub fn entry_bindings(&self) -> Result<Vec<super::recipe_grants::EntryBinding>, String> {
        let main = self.recipe().serve().ok_or("recipe lacks a Serve export")?;
        bindings_from_serve_annex(
            self.recipe(),
            &self.closure.export.units[&main.identity].annex,
        )
    }

    /// Executor selection from the runtime verifier's checked serving annex.
    pub fn serving_plan(
        &self,
        options: &NativeOptions,
    ) -> Result<(hirsel_core_net::LaunchPlan, ServingExecutor), NativeStop> {
        let main = self.recipe().serve().expect("admitted Serve");
        let annex = &self.closure.export.units[&main.identity].annex;
        let plan = launch_plan(self.recipe(), annex, options)?;
        let executor = serving_executor(
            matches!(main.role, Role::Serve(wire::Serve::Place(_))),
            &plan,
        );
        Ok((plan, executor))
    }

    /// The toolchain key that identifies a packed Place module assembled from
    /// this verified release under `options` (recipe, backend, target, module ABI,
    /// recording, and launch emission flags).
    pub fn packed_toolchain(&self, options: &NativeOptions) -> Result<ContentHash, NativeStop> {
        let main = self.recipe().serve().expect("admitted Serve");
        let annex = &self.closure.export.units[&main.identity].annex;
        let parameters = annex
            .1
            .as_deref()
            .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?;
        let (mut options, _) = launch_options(self.recipe(), parameters, None, options)?;
        options.output_kind = OutputKind::Module;
        if options.backend == Backend::Llvm {
            options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        }
        let environment =
            ContentHash::of_bytes(&crate::native::environment(&options, hirsel_mod::abi())?);
        Ok(key(
            "hirsel.packed-assembly-toolchain.v1",
            &(
                environment,
                options.debug_lines,
                options.place_allowance,
                options.stack_reserve,
            ),
        )?)
    }

    /// Assemble a packed Place module directly from this already-admitted runtime
    /// release and its collection lease, without running a second `admit_local`.
    pub fn assemble_place_module(
        &self,
        _published: &CodeStore,
        lease: &crate::code_admission::ReleaseLease<'_>,
        options: &NativeOptions,
    ) -> Result<BuildProduct, NativeStop> {
        let main = self.recipe().serve().expect("admitted Serve");
        let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
            return Err(NativeStop::Entry(
                "module requires a Place(binding) Serve".into(),
            ));
        };
        let main_unit = &self.closure.export.units[&main.identity];
        let parameters = main_unit
            .annex
            .1
            .as_deref()
            .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?;
        let (mut options, decl) = launch_options(self.recipe(), parameters, None, options)?;
        options.output_kind = OutputKind::Module;
        if options.backend == Backend::Llvm {
            options.codegen = hirsel_core_ids::CodegenProfile::Speed;
        }

        let place = self
            .closure
            .place
            .as_ref()
            .expect("verified Place projection");
        let body_source = Arc::new(lease.body_source(&self.recipe().packs));
        let phase = crate::meter::trace::span("Place verified projection");
        let server_adapter_id =
            crate::program_exports::adapter_identity(&placement.factory.identity);
        let mut precomputed_facts = (options.backend != Backend::Llvm).then(BTreeMap::new);
        let mut export = project_place(
            &self.closure.export,
            &place.bodies,
            &body_source,
            |identity, source, bytes, mut module| {
                let Some(facts) = precomputed_facts.as_mut() else {
                    return Ok(AdmittedModule::verified_bytes(bytes, source.values.clone()));
                };
                if !source.values.is_empty() {
                    let bindings: Vec<_> = source
                        .values
                        .iter()
                        .map(|(path, value)| (path.clone(), (**value).clone()))
                        .collect();
                    crate::instances::bind_values(&mut module, &bindings);
                }
                // Stream non-entry, non-view Core IR. Emission loads cold
                // modules from the body source as it needs them.
                let fact = place_members::Facts::compute(&module)?;
                let keep_module = fact.view
                    || identity == &placement.factory.identity
                    || identity == &server_adapter_id
                    || identity == &placement.activation.identity;
                facts.insert(identity.clone(), Arc::new(fact));
                Ok(AdmittedModule::owned(if keep_module {
                    module
                } else {
                    Module::default()
                }))
            },
        )?;
        let helpers = class_install::project(
            &main.identity,
            placement,
            &self.recipe().toolchain,
            &self.closure.export,
            &body_source,
            &mut export,
            None,
        )?;
        crate::working_sets::release_unused_pages();
        drop(phase);
        let library = installed_std_library(options.compiler);
        assemble_place_closure(
            self.root(),
            &self.recipe().toolchain,
            &self.recipe().sources,
            placement,
            &place.recipe,
            (&main.identity, &helpers),
            export,
            &decl,
            options,
            Default::default(),
            None,
            Some(body_source),
            precomputed_facts,
            library.as_deref(),
        )
    }
}

pub(super) fn project_place(
    serving: &ExportClosure<()>,
    bodies: &[ContentHash],
    source: &BodySource,
    mut prepare: impl FnMut(
        &Identity,
        &AssemblyUnit<()>,
        Vec<u8>,
        Module,
    ) -> Result<AdmittedModule, NativeStop>,
) -> Result<ExportClosure<AdmittedModule>, NativeStop> {
    let mut ordered: Vec<_> = serving
        .units
        .iter()
        .filter(|(_, unit)| bodies.binary_search(&unit.code.body.hash).is_ok())
        .collect();
    debug_assert_eq!(ordered.len(), bodies.len());
    // Keep BodySource's single resident pack hot throughout each chunk.
    // The returned maps retain canonical identity order for assembly.
    ordered.sort_by_key(|(_, unit)| unit.code.pack);
    let mut units = BTreeMap::new();
    let mut addresses = BTreeMap::new();
    for (identity, unit) in ordered {
        addresses.insert(identity.clone(), serving.addresses[identity]);
        let bytes = source.read_body(&unit.code)?;
        let decoded = normal::decode(
            &bytes,
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(AdmissionError::from)?;
        for slot in decoded.slots {
            if let normal::Slot::Builtin(definition) = slot {
                let target = Identity::plain(definition);
                if let Some(&address) = serving.addresses.get(&target) {
                    addresses.insert(target, address);
                }
            }
        }
        let module = prepare(identity, unit, bytes, decoded.module)?;
        units.insert(
            identity.clone(),
            AssemblyUnit {
                code: unit.code,
                module,
                values: unit.values.clone(),
                annex: unit.annex.clone(),
                builtins: unit.builtins.clone(),
                dependencies: unit.dependencies.clone(),
            },
        );
    }
    source.clear_pack_cache();
    Ok(ExportClosure {
        units,
        addresses: Arc::new(addresses),
    })
}

/// The bound grants and parameter names committed by a pinned recipe and its Serve annex.
pub fn read_serve_bindings(
    code: &CodeStore,
    recipe: &Recipe,
    decoded_bytes: u64,
) -> Result<Vec<super::recipe_grants::EntryBinding>, String> {
    let (_, annex) = read_serve_entry(code, recipe, decoded_bytes)?;
    bindings_from_serve_annex(recipe, &annex)
}

fn bindings_from_serve_annex(
    recipe: &Recipe,
    annex: &Annex,
) -> Result<Vec<super::recipe_grants::EntryBinding>, String> {
    let parameters = annex.1.as_deref().ok_or("Serve lacks startup parameters")?;
    super::recipe_grants::entry_bindings(recipe, parameters)
}

/// Read the launcher `Services` declared by `recipe`'s Serve entry directly from
/// its stored group and annex in `code`, without reading an ELF or re-admitting
/// the whole closure.
pub fn read_serve_services(
    code: &CodeStore,
    recipe: &Recipe,
    decoded_bytes: u64,
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<hirsel_launch::Services, String> {
    let (_, annex) = read_serve_entry(code, recipe, decoded_bytes)?;
    let plan = retained_launch_plan(recipe, &annex, compiler)?;
    Ok(crate::native_entry::launch_config::services(&plan))
}

/// Recover launch facts for a module the launcher has already admitted and
/// assembled. Its installer must verify the exact module digest from that
/// assembly, and check its private descriptors against the returned recipe.
pub fn read_packed_launch(
    code: &CodeStore,
    listed: ObjectRef,
    decoded_bytes: u64,
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<(hirsel_mod::ServingRecipe, hirsel_core_net::LaunchPlan), String> {
    let root = listed.hash;
    let recipe = crate::code_admission::read_listed_recipe(code, listed, decoded_bytes)
        .map_err(|error| error.to_string())?;
    let main = recipe.serve().ok_or("recipe lacks a Serve export")?;
    let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
        return Err("the release is no Place".into());
    };
    let (body, annex) = read_serve_entry(code, &recipe, decoded_bytes)?;
    let plan = retained_launch_plan(&recipe, &annex, compiler)?;
    if serving_executor(true, &plan) != ServingExecutor::Packed {
        return Err("the release serves in a dedicated process".into());
    }
    let serving = serving_recipe_from_root(
        root,
        &recipe,
        placement,
        &body,
        &annex,
        &crate::code_admission::limits::listed_budget(decoded_bytes).debit(),
    )
    .map_err(|error| error.to_string())?;
    Ok((serving, plan))
}

fn read_serve_entry(
    code: &CodeStore,
    recipe: &Recipe,
    decoded_bytes: u64,
) -> Result<(Module, Annex), String> {
    let main = recipe.serve().ok_or("recipe lacks a Serve export")?;
    let body_hash = find_member_body(code, recipe, main.address)?;
    let pair = recipe
        .bodies
        .binary_search_by_key(&body_hash, |row| row.body.hash)
        .map(|i| &recipe.bodies[i])
        .map_err(|_| format!("recipe lacks Serve body {body_hash}"))?;
    let source = crate::code_admission::BodySource::store(code.clone(), None, &recipe.packs);
    let body_bytes = source.read_body(pair).map_err(|e| e.to_string())?;
    let budget = crate::code_admission::limits::listed_budget(decoded_bytes);
    let decoded = normal::decode(&body_bytes, &budget.debit()).map_err(|e| e.to_string())?;
    let annex_bytes = source.read_annex(pair).map_err(|e| e.to_string())?;
    let annex =
        Annex::decode(&annex_bytes, &decoded.module, &budget.debit()).map_err(|e| e.to_string())?;
    Ok((decoded.module, annex))
}

fn retained_launch_plan(
    recipe: &Recipe,
    annex: &Annex,
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<hirsel_core_net::LaunchPlan, String> {
    let options = NativeOptions::development(
        compiler,
        recipe.launch.target.clone(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        PathBuf::new(),
        PathBuf::new(),
    );
    launch_plan(recipe, annex, &options).map_err(|error| error.to_string())
}

fn find_member_body(
    code: &CodeStore,
    recipe: &Recipe,
    address: ContentHash,
) -> Result<ContentHash, String> {
    if let Some(inline) = recipe
        .inline_groups
        .iter()
        .find(|group| Group::member_address(group.hash, 0) == address)
    {
        return Ok(inline.body);
    }
    let read_group = |group_ref: &ObjectRef| -> Result<Group, String> {
        let bytes = crate::code_admission::read_stored_object(
            code,
            ObjectKind::Group,
            group_ref,
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(|e| e.to_string())?;
        Group::decode(
            &bytes,
            &crate::code_admission::limits::local_budget().debit(),
        )
        .map_err(|e| e.to_string())
    };
    if let Some(group_ref) = recipe
        .groups
        .iter()
        .find(|group| Group::member_address(group.hash, 0) == address)
    {
        let group = read_group(group_ref)?;
        return group
            .members
            .first()
            .map(|member| member.body)
            .ok_or_else(|| "Serve group has no members".into());
    }
    for group_ref in &recipe.groups {
        let group = read_group(group_ref)?;
        for (i, member) in group.members.iter().enumerate() {
            if Group::member_address(group_ref.hash, i as u32) == address {
                return Ok(member.body);
            }
        }
    }
    Err(format!("recipe has no group member at {address}"))
}

pub(super) fn launch_plan(
    recipe: &Recipe,
    annex: &Annex,
    options: &NativeOptions,
) -> Result<hirsel_core_net::LaunchPlan, NativeStop> {
    let main = recipe.serve().expect("admitted Serve");
    let entry = match &main.role {
        Role::Serve(wire::Serve::Place(placement)) => &placement.factory.identity,
        _ => &main.identity,
    };
    let parameters = annex
        .1
        .as_deref()
        .ok_or_else(|| NativeStop::Entry("Serve lacks startup parameters".into()))?;
    let (options, _) = launch_options(recipe, parameters, None, options)?;
    crate::native_entry::launch_plan(&entry.definition.to_string(), parameters, &options)
}
