//! Runtime-release helpers for single-decode packed Place module assembly and
//! service inspection without compiling a standalone ELF.
use super::*;

impl crate::code_admission::RuntimeRelease {
    pub fn serves_place(&self) -> bool {
        let main = self.recipe.serve().expect("verified main");
        matches!(main.role, Role::Serve(wire::Serve::Place(_)))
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
            options.optimize = true;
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
            options.optimize = true;
        }

        let body_source = Arc::new(lease.body_source(&self.recipe().packs));
        let main_bytes = body_source.read_body(&main_unit.code)?;
        let main_decoded =
            normal::decode(&main_bytes, &Debit::unlimited()).map_err(AdmissionError::from)?;
        let serving_recipe =
            serving_recipe_from_root(self.root(), self.recipe(), placement, &main_decoded.module)?;
        drop(main_decoded);
        drop(main_bytes);

        let phase = crate::meter::trace::span("Place verified projection");
        let server_adapter_id =
            crate::program_exports::adapter_identity(&placement.factory.identity);
        let keep_all_decoded = options.backend == Backend::Llvm;
        let mut precomputed_facts = (!keep_all_decoded).then(BTreeMap::new);
        let mut queue = std::collections::VecDeque::from([
            placement.activation.identity.clone(),
            server_adapter_id.clone(),
        ]);
        let mut units = BTreeMap::new();
        let mut addresses = BTreeMap::new();
        while let Some(identity) = queue.pop_front() {
            if units.contains_key(&identity) {
                continue;
            }
            let source = self.closure.export.units.get(&identity).ok_or_else(|| {
                NativeStop::Entry(format!("missing admitted Place unit {identity:?}"))
            })?;
            if let Some(&address) = self.closure.export.addresses.get(&identity) {
                addresses.insert(identity.clone(), address);
            }
            let bytes = body_source.read_body(&source.code)?;
            let mut decoded =
                normal::decode(&bytes, &Debit::unlimited()).map_err(AdmissionError::from)?;
            for (slot_index, slot) in decoded.slots.iter().enumerate() {
                let target = decoded
                    .slot_identity(slot_index, &Debit::unlimited())
                    .map_err(AdmissionError::from)?;
                match slot {
                    hirsel_core_ir::normal::Slot::External(_) => {
                        if !units.contains_key(&target) {
                            queue.push_back(target);
                        }
                    }
                    hirsel_core_ir::normal::Slot::Builtin(_) => {
                        if let Some(&address) = self.closure.export.addresses.get(&target) {
                            addresses.insert(target, address);
                        }
                    }
                }
            }
            let module = if let Some(facts) = precomputed_facts.as_mut() {
                if !source.values.is_empty() {
                    let bindings: Vec<_> = source
                        .values
                        .iter()
                        .map(|(path, value)| (path.clone(), (**value).clone()))
                        .collect();
                    crate::instances::bind_values(&mut decoded.module, &bindings);
                }
                // Stream non-entry, non-view Core IR modules during Cranelift cold assembly:
                // compute compact `Facts` now and drop the decoded `Module` immediately so
                // `members.units` reloads bodies lazily from `body_source` without holding
                // thousands of decoded IR modules resident at once.
                let fact = place_members::Facts::compute(&decoded.module)?;
                let keep_module = fact.view
                    || identity == placement.factory.identity
                    || identity == server_adapter_id
                    || identity == placement.activation.identity;
                facts.insert(identity.clone(), Arc::new(fact));
                if keep_module {
                    crate::code_admission::AdmittedModule::owned(decoded.module)
                } else {
                    drop(decoded);
                    crate::code_admission::AdmittedModule::owned(hirsel_core_ir::Module::default())
                }
            } else {
                // The projection has already verified these bytes. Let LLVM bind
                // the source map before keeping the decoded bodies for lowering.
                crate::code_admission::AdmittedModule::verified_bytes(bytes, source.values.clone())
            };
            units.insert(
                identity,
                crate::code_admission::AssemblyUnit {
                    code: source.code,
                    module,
                    values: source.values.clone(),
                    annex: Arc::clone(&source.annex),
                    builtins: source.builtins.clone(),
                },
            );
        }
        body_source.clear_pack_cache();
        crate::working_sets::release_unused_pages();
        let export = crate::code_admission::ExportClosure {
            units,
            addresses: Arc::new(addresses),
        };
        drop(phase);
        let library = installed_std_library(options.compiler);
        assemble_place_closure(
            self.root(),
            &self.recipe().toolchain,
            placement,
            &serving_recipe,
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

/// Read the launcher `Services` declared by `recipe`'s Serve entry directly from
/// its stored group and annex in `code`, without reading an ELF or re-admitting
/// the whole closure.
pub fn read_serve_services(
    code: &CodeStore,
    recipe: &Recipe,
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<hirsel_launch::Services, String> {
    let (_, annex) = read_serve_entry(code, recipe)?;
    let plan = retained_launch_plan(recipe, &annex, compiler)?;
    Ok(crate::native_entry::launch_config::services(&plan))
}

/// Recover launch facts for a module the launcher has already admitted and
/// assembled. Its installer must verify the exact module digest from that
/// assembly, and check its private descriptors against the returned recipe.
pub fn read_packed_launch(
    code: &CodeStore,
    root: ContentHash,
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<(hirsel_mod::ServingRecipe, hirsel_core_net::LaunchPlan), String> {
    let recipe = crate::code_admission::read_stored_recipe(code, root, None)
        .map_err(|error| error.to_string())?;
    let main = recipe.serve().ok_or("recipe lacks a Serve export")?;
    let Role::Serve(wire::Serve::Place(placement)) = &main.role else {
        return Err("the release is no Place".into());
    };
    let (body, annex) = read_serve_entry(code, &recipe)?;
    let plan = retained_launch_plan(&recipe, &annex, compiler)?;
    if serving_executor(true, &plan) != ServingExecutor::Packed {
        return Err("the release serves in a dedicated process".into());
    }
    let serving = serving_recipe_from_root(root, &recipe, placement, &body)
        .map_err(|error| error.to_string())?;
    Ok((serving, plan))
}

fn read_serve_entry(code: &CodeStore, recipe: &Recipe) -> Result<(Module, Annex), String> {
    let main = recipe.serve().ok_or("recipe lacks a Serve export")?;
    let body_hash = find_member_body(code, recipe, main.address)?;
    let pair = recipe
        .bodies
        .binary_search_by_key(&body_hash, |row| row.body.hash)
        .map(|i| &recipe.bodies[i])
        .map_err(|_| format!("recipe lacks Serve body {body_hash}"))?;
    let source = crate::code_admission::BodySource::store(code.clone(), None, &recipe.packs);
    let body_bytes = source.read_body(pair).map_err(|e| e.to_string())?;
    let decoded = normal::decode(&body_bytes, &Debit::unlimited()).map_err(|e| e.to_string())?;
    let annex_bytes = source.read_annex(pair).map_err(|e| e.to_string())?;
    let annex = Annex::decode(&annex_bytes, &decoded.module, &Debit::unlimited())
        .map_err(|e| e.to_string())?;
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
            &Debit::unlimited(),
        )
        .map_err(|e| e.to_string())?;
        Group::decode(&bytes, &Debit::unlimited()).map_err(|e| e.to_string())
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
