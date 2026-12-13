//! Foreign leaves and the recipe's ordered launch grants.
use super::*;
use hirsel_core_ids::ForeignThread;
use hirsel_core_ir::release_recipe::ContainedImports;

type Selected<'a> = BTreeMap<ContentHash, &'a ForeignArchiveCapture>;
type ForeignModules = BTreeMap<String, ForeignLeaf>;

/// FFI-7 applies to reached modules across the whole image.
fn check_initial_thread<'a>(
    entry: &DefPath,
    output: OutputKind,
    modules: impl Iterator<Item = &'a ForeignLeaf>,
) -> Result<(), NativeStop> {
    let mut claims: Vec<_> = modules
        .filter(|leaf| leaf.thread() == ForeignThread::Initial && !leaf.functions.is_empty())
        .collect();
    claims.sort_by_cached_key(|leaf| leaf.module.definition_identity());
    if let [first, second, ..] = claims.as_slice() {
        return Err(NativeStop::Entry(format!(
            "FFI-7: {} and {} both claim the initial thread",
            first.module, second.module
        )));
    }
    if output == OutputKind::StaticLibrary
        && let Some(function) = claims
            .iter()
            .flat_map(|leaf| &leaf.functions)
            .map(|function| &function.identity.definition)
            .min_by_key(|path| path.definition_identity())
    {
        return Err(NativeStop::Entry(format!(
            "FFI-7: an embedded image cannot claim the initial thread: {entry} reaches {function}"
        )));
    }
    Ok(())
}

pub(super) fn check_launch_foreign(
    recipe: &Recipe,
    options: &NativeOptions,
) -> Result<(), NativeStop> {
    let entry = &recipe
        .serve()
        .expect("a checked recipe has main")
        .identity
        .definition;
    if options.recording
        && let Some(reason) = crate::reachability::foreign_recording_refusal(recipe)
    {
        return Err(NativeStop::ForeignRecording {
            reason,
            site: entry.to_string(),
        });
    }
    check_initial_thread(entry, options.output_kind, recipe.foreign_modules.iter())
}

pub(super) struct ForeignRelease {
    pub(super) modules: Vec<ForeignLeaf>,
    pub(super) archives: Vec<ObjectRef>,
    pub(super) grants: Vec<GrantBinding>,
    pub(super) link_archives: LinkArchives,
}

impl CheckProduct {
    /// Whether a checked test can reach an interface that owns the initial thread.
    pub fn test_reaches_initial_foreign(&self, test: &DefPath, options: &NativeOptions) -> bool {
        let initial = self
            .foreign_inputs
            .values()
            .flat_map(|modules| modules.values())
            .any(|capture| capture.thread() == hirsel_core_ids::ForeignThread::Initial);
        initial
            && self.reachable_recipe(test, options).is_ok_and(|reached| {
                reached.foreign_functions().any(|function| {
                    self.foreign_capture(function).is_ok_and(|(_, capture)| {
                        capture.thread() == hirsel_core_ids::ForeignThread::Initial
                    })
                })
            })
    }

    pub(super) fn release_foreign(
        &self,
        entry: &DefPath,
        functions: &BTreeSet<Identity>,
        tables: &BTreeMap<String, ContainedImports>,
        options: &NativeOptions,
        decl: &EntryDecl,
        store: &CodeStore,
    ) -> Result<ForeignRelease, NativeStop> {
        let target = options.target.as_str();
        for interface in &options.foreign_grants {
            if !self
                .foreign_headers
                .values()
                .any(|(path, _)| path.to_string() == *interface)
            {
                return Err(NativeStop::Entry(format!(
                    "unknown grant Foreign={interface}"
                )));
            }
        }
        let mut modules = self.foreign_modules(functions, tables)?;
        check_initial_thread(entry, options.output_kind, modules.values())?;
        let native_link = if modules.is_empty() || options.runtime.as_os_str().is_empty() {
            None
        } else {
            let (tools, link) = crate::tool_inputs::native_toolchain(options)?;
            Some((
                tools.runtime,
                link,
                contained::PartCache::new(options, tools.image)?,
            ))
        };
        let link = (native_link.as_ref())
            .map(|(runtime, link, cache)| (options.runtime.as_path(), *runtime, link, cache));
        let (selected, link_archives) =
            self.check_foreign_archives(&modules, options.compiler, target, link)?;
        let grants = bindings(entry, decl, options, |interface| {
            let mut functions = self
                .foreign_headers
                .iter()
                .filter(|(_, (path, _))| path.to_string() == interface);
            let (function, _) = functions
                .next()
                .ok_or_else(|| NativeStop::Entry(format!("unknown grant Foreign={interface}")))?;
            if functions.any(|(other, _)| {
                other.0.package != function.0.package || other.0.modules != function.0.modules
            }) {
                return Err(NativeStop::Entry(format!(
                    "FFI-4: two foreign modules name {interface}"
                )));
            }
            let (module, capture) = self.foreign_capture(function)?;
            if !modules.contains_key(&module.definition_identity()) {
                return Ok(None);
            }
            let row = match &capture.code {
                ForeignCode::Wasm { module, .. } => module,
                ForeignCode::Native { archives, .. } => select(&module, archives, target)?,
            };
            Ok(Some(archive_ref(row)))
        })?;

        for leaf in modules.values_mut() {
            leaf.functions
                .sort_by_cached_key(|f| normal::encode_identity(&f.identity));
        }

        let archives = selected
            .into_values()
            .map(|row| {
                let object = store.put(ObjectKind::ForeignArchive, &row.bytes)?;
                if object.hash.0 != row.pin.0 {
                    return Err(AdmissionError::Hash(ContentHash(row.pin.0)).into());
                }
                Ok(object)
            })
            .collect::<Result<_, NativeStop>>()?;
        let mut modules = modules.into_values().collect::<Vec<_>>();
        modules.sort_by_cached_key(|leaf| {
            normal::encode_identity(&Identity::plain(leaf.module.clone()))
        });
        Ok(ForeignRelease {
            modules,
            archives,
            grants,
            link_archives,
        })
    }

    fn foreign_modules(
        &self,
        functions: &BTreeSet<Identity>,
        tables: &BTreeMap<String, ContainedImports>,
    ) -> Result<ForeignModules, NativeStop> {
        let mut modules = BTreeMap::new();
        for identity in functions {
            let function = &identity.definition;
            let (module, capture) = self.foreign_capture(function)?;
            let (_, header) = self.foreign_headers.get(function).ok_or_else(|| {
                NativeStop::Entry(format!("no checked foreign header for {function}"))
            })?;
            let key = module.definition_identity();
            let leaf = modules.entry(key.clone()).or_insert_with(|| ForeignLeaf {
                module,
                symbols: capture.symbols.clone(),
                code: recipe_code(capture, || tables.get(&key).cloned().unwrap_or_default()),
                functions: Vec::new(),
            });
            leaf.functions.push(ForeignFunction {
                identity: identity.clone(),
                header: header.clone(),
            });
        }
        Ok(modules)
    }

    /// FFI-16: each reached foreign function's address, after each contained
    /// module's import table is made from its targets' addresses.
    pub(crate) fn bind_foreign_addresses(
        &self,
        instances: &mut crate::instances::InstanceSet,
        reached: &[Identity],
        prior: Option<&crate::reach::Reach>,
    ) -> io::Result<()> {
        let mut modules = self
            .foreign_modules(&instances.foreign, &BTreeMap::new())
            .map_err(io::Error::other)?;
        for (identity, leaf) in &mut modules {
            let (_, capture) = self
                .foreign_capture(&leaf.functions[0].identity.definition)
                .map_err(io::Error::other)?;
            if capture.wasm().is_some() {
                let table = self
                    .contained_table(leaf, capture, instances, reached, prior)
                    .map_err(io::Error::other)?;
                if let hirsel_core_ir::release_recipe::ForeignCode::Wasm { imports, .. } =
                    &mut leaf.code
                {
                    *imports = table.clone();
                }
                instances.contained_imports.insert(identity.clone(), table);
            }
        }
        for leaf in modules.values() {
            let (_, capture) = self
                .foreign_capture(&leaf.functions[0].identity.definition)
                .map_err(io::Error::other)?;
            let address = contained::addresses(leaf, capture);
            instances.foreign_addresses.extend(
                leaf.functions
                    .iter()
                    .map(|function| (function.identity.clone(), address(function))),
            );
        }
        Ok(())
    }

    fn check_foreign_archives<'a>(
        &'a self,
        modules: &BTreeMap<String, ForeignLeaf>,
        compiler: hirsel_core_ids::CompilerIdentity,
        target: &str,
        link: Option<contained::Link<'_>>,
    ) -> Result<(Selected<'a>, LinkArchives), NativeStop> {
        let cache = link.map(|(_, _, _, cache)| cache);
        let mut selected = BTreeMap::new();
        let mut sealed = LinkArchives::default();
        for leaf in modules.values() {
            let function = &leaf.functions[0].identity.definition;
            let row = match &self.foreign_capture(function)?.1.code {
                ForeignCode::Wasm { module, .. } => {
                    let artifact = contained::compile_module(leaf, module, target, cache)?;
                    sealed.contain(ContentHash(module.pin.0), artifact);
                    selected.insert(ContentHash(module.pin.0), module);
                    continue;
                }
                ForeignCode::Native { archives, .. } => select(&leaf.module, archives, target)?,
            };
            let object = archive_ref(row);
            sealed.admit(
                object,
                leaf,
                target,
                Some(&row.path),
                &hirsel_core_ir::decode::DecodeBudget::listed(row.bytes.len()).debit(),
                || Ok(row.bytes.to_vec()),
            )?;
            selected.insert(object.hash, row);
        }
        let mut symbols = sealed.definitions(&sealed.listed_budget().debit())?;
        if let Some((runtime, identity, link, _)) = link {
            let system = sealed.system_libraries();
            let recipe = sealed
                .link_recipe(
                    compiler,
                    link,
                    identity,
                    hirsel_core_layout::OutputKind::Executable,
                )
                .with_system(&system)?;
            symbols.check_tool_inputs(runtime, &recipe)?;
        }
        Ok((selected, sealed))
    }

    pub(in crate::native) fn preflight_foreign_link(
        &self,
        reached: &Reachable<'_>,
        entry: &DefPath,
        options: &NativeOptions,
        inputs: &crate::native::NativeInputs,
    ) -> Result<(LinkArchives, ForeignModules), NativeStop> {
        // A recording build whose root unit reaches native code is refused after this (FFI-8).
        // When only spawned helper units reach native code, native archives MUST still link (P6b).
        if reached.materialized.foreign.is_empty()
            || options.recording && reached.unit_opacity(self, entry)?.root_reaches_native()
        {
            return Ok((LinkArchives::default(), BTreeMap::new()));
        }
        let instances = reached.require()?;
        let materialized = &reached.materialized;
        let modules =
            self.foreign_modules(&materialized.foreign, &materialized.contained_imports)?;
        check_initial_thread(entry, options.output_kind, modules.values())?;
        let cache = contained::PartCache::new(options, inputs.toolchain.image)?;
        let is_place = options.output_kind == hirsel_core_layout::OutputKind::Executable
            && self.reaches_place(instances);
        if is_place {
            let system = crate::tool_inputs::system::declared(&options.target, modules.values());
            crate::tool_inputs::system::require_place(&options.target, &system)?;
        }
        let (_, sealed) = self.check_foreign_archives(
            &modules,
            options.compiler,
            &options.target,
            Some((
                &options.runtime,
                inputs.toolchain.runtime,
                &inputs.recipe,
                &cache,
            )),
        )?;
        if is_place {
            sealed.require_place_p3(options.compiler, &inputs.recipe, inputs.toolchain.runtime)?;
        }
        Ok((sealed, modules))
    }

    /// Verify captured foreign inputs without assembling a native executable.
    pub fn admit_test_foreign(
        &self,
        reached: &Reachable<'_>,
        options: &NativeOptions,
    ) -> Result<Vec<ContentHash>, NativeStop> {
        for interface in &options.foreign_grants {
            let mut owners = self
                .foreign_headers
                .iter()
                .filter(|(_, (name, _))| name.to_string() == *interface);
            let (first, _) = owners
                .next()
                .ok_or_else(|| NativeStop::Entry(format!("unknown grant Foreign={interface}")))?;
            if owners.any(|(path, _)| {
                path.0.package != first.0.package || path.0.modules != first.0.modules
            }) {
                return Err(NativeStop::Entry(format!(
                    "FFI-4: two foreign modules name {interface}"
                )));
            }
        }
        let mut modules = Vec::new();
        let mut sealed = LinkArchives::default();
        for leaf in self
            .foreign_modules(
                &reached.materialized.foreign,
                &reached.materialized.contained_imports,
            )?
            .values()
        {
            let function = &leaf.functions[0].identity.definition;
            let (_, capture) = self.foreign_capture(function)?;
            match &capture.code {
                ForeignCode::Wasm { module, .. } => {
                    contained::validate_module(leaf, module, &options.target)?;
                    modules.push(ContentHash(module.pin.0));
                }
                ForeignCode::Native { archives, .. } => {
                    let row = select(&leaf.module, archives, &options.target)?;
                    sealed.admit(
                        archive_ref(row),
                        leaf,
                        &options.target,
                        Some(&row.path),
                        &hirsel_core_ir::decode::DecodeBudget::listed(row.bytes.len()).debit(),
                        || Ok(row.bytes.to_vec()),
                    )?;
                }
            }
        }
        sealed.definitions(&sealed.listed_budget().debit())?;
        Ok(modules)
    }

    /// A function of a contained module (FFI-10).
    pub(crate) fn is_contained(&self, function: &DefPath) -> bool {
        self.foreign_capture(function)
            .is_ok_and(|(_, capture)| capture.wasm().is_some())
    }

    pub(crate) fn foreign_capture(
        &self,
        function: &DefPath,
    ) -> Result<(DefPath, &ForeignModuleCapture), NativeStop> {
        let path = &function.0;
        let capture = self
            .foreign_inputs
            .get(&path.package)
            .and_then(|modules| modules.get(&path.modules));
        let (Some(capture), Some((name, parent))) = (capture, path.modules.split_last()) else {
            return Err(NativeStop::Entry(format!(
                "no captured foreign table for {function}"
            )));
        };
        let module = DefPath::from(hirsel_core_ids::ItemPath {
            package: path.package.clone(),
            modules: parent.to_vec(),
            name: name.clone(),
        });
        Ok((module, capture))
    }
}

fn bindings(
    entry: &DefPath,
    decl: &EntryDecl,
    options: &NativeOptions,
    mut archive: impl FnMut(&str) -> Result<Option<ObjectRef>, NativeStop>,
) -> Result<Vec<GrantBinding>, NativeStop> {
    crate::native::recipe_grants::refuse_unmatched_grants(
        &entry.to_string(),
        &decl.parameters,
        options,
    )?;
    if !options.require_entry_grants {
        super::recipe_grants::refuse_ungranted_foreign(&decl.parameters, options)?;
    }
    let mut next = [0usize; GRANT_NAMES.len()];
    let mut bound = Vec::new();
    for (ordinal, param) in decl.parameters.iter().enumerate() {
        if let Some(interface) = param.foreign_interface() {
            let granted = options.foreign_grants.contains(interface);
            bound.push(GrantBinding {
                ordinal: ordinal as u32,
                kind: GrantKind::Foreign,
                values: granted.then(|| interface.to_owned()).into_iter().collect(),
                archive: if granted { archive(interface)? } else { None },
                policy: None,
            });
            continue;
        }
        let tag = hirsel_pkg::grant::kind_of_type(&param.ty).ok_or_else(|| {
            NativeStop::Entry(format!("unsupported provider parameter {}", param.ty))
        })?;
        let kind = GrantKind::from_tag(tag).expect("runtime grant kind");
        if kind == GrantKind::Foreign {
            return Err(NativeStop::Entry(
                "Foreign entry grant needs an interface".into(),
            ));
        }
        let index = next[usize::from(tag)];
        next[usize::from(tag)] += 1;
        let mut policy = None;
        let values = match kind {
            GrantKind::Exec => match options.exec_grants.get(index) {
                // A recipe's group starts in its content store or Place directory, which
                // is no installation (launch.md "Installed directories").
                Some(grant) if grant.base == hirsel_pkg::exec_binding::PolicyBase::Installed => {
                    return Err(NativeStop::Entry(format!(
                        "{}: a release recipe's group has no installation",
                        grant.grant()
                    )));
                }
                Some(grant) => {
                    policy = Some(ContentHash(grant.digest().map_err(NativeStop::Entry)?));
                    std::iter::once(grant.request.file.clone())
                        .chain(grant.request.names.iter().cloned())
                        .collect()
                }
                None => Vec::new(),
            },
            GrantKind::Loader => match options.loader_pools.get(index) {
                Some(pool) => vec![pool.clone()],
                None if options.require_entry_grants => Vec::new(),
                None => {
                    return Err(NativeStop::Entry(format!(
                        "not granted: Loader parameter {}",
                        param.name
                    )));
                }
            },
            GrantKind::Dir => options
                .directories
                .get(index)
                .iter()
                .map(|s| (*s).clone())
                .collect(),
            GrantKind::Net if index == 0 => options
                .unix_roots
                .iter()
                .map(|(label, path)| format!("UnixRoot {label} {path}"))
                .chain(options.net_rules.iter().map(net_rule))
                .collect(),
            GrantKind::Env if index == 0 => options
                .env_patterns
                .iter()
                .map(hirsel_core_net::EnvPatterns::text)
                .collect(),
            GrantKind::ChildCall => options
                .child_calls
                .get(&param.name)
                .map_or_else(Vec::new, |(class, entry)| {
                    vec![class.clone(), entry.clone()]
                }),
            GrantKind::Hub => options
                .hub_entries
                .get(&param.name)
                .cloned()
                .into_iter()
                .collect(),
            GrantKind::Places => options
                .delegated_places
                .get(&param.name)
                .cloned()
                .into_iter()
                .collect(),
            GrantKind::Secret => options
                .secret_grants
                .iter()
                .find(|grant| grant.parameter() == param.name)
                .map_or_else(Vec::new, |grant| {
                    vec![grant.source().text(), grant.policy().text()]
                }),
            GrantKind::Cred => options
                .cred_grants
                .iter()
                .find(|grant| grant.parameter() == param.name)
                .map_or_else(Vec::new, |grant| {
                    vec![grant.source().text(), grant.policy().text()]
                }),
            GrantKind::Cores => options
                .cores
                .map(|n| vec![n.to_string()])
                .unwrap_or_default(),
            // The host supplies both to every entry that may declare them.
            GrantKind::Args | GrantKind::TelemetrySource => vec![grant_name(kind).to_owned()],
            _ if index == 0 && options.grant_mask & (1 << tag) != 0 => {
                vec![grant_name(kind).to_owned()]
            }
            _ => Vec::new(),
        };
        bound.push(GrantBinding {
            ordinal: ordinal as u32,
            kind,
            values,
            archive: None,
            policy,
        });
    }
    if options.require_entry_grants {
        super::recipe_grants::refuse_ungranted(&bound, &decl.parameters)?;
    }
    Ok(bound)
}

pub fn display_grants(recipe: &Recipe) -> Vec<String> {
    let mut grants = Vec::new();
    for grant in &recipe.launch.grants {
        match grant.kind {
            GrantKind::Exec => {
                if let [file, names @ ..] = grant.values.as_slice() {
                    grants.push(format!("Exec={file} {}", names.join(",")));
                }
            }
            GrantKind::Dir => grants.extend(grant.values.iter().map(|v| directory_grant(v))),
            GrantKind::Net | GrantKind::Env | GrantKind::Foreign | GrantKind::Loader => grants
                .extend(
                    grant
                        .values
                        .iter()
                        .map(|v| format!("{}={v}", grant_name(grant.kind))),
                ),
            GrantKind::Secret if !grant.values.is_empty() => grants.push("Secret".into()),
            GrantKind::Cred => {
                if let [source, _] = grant.values.as_slice() {
                    grants.push(format!("Cred={source}"));
                }
            }
            GrantKind::Cores => {
                grants.extend(grant.values.iter().map(|v| format!("Cores={v}")));
            }
            GrantKind::Args => {}
            _ => grants.extend(grant.values.iter().cloned()),
        }
    }
    grants.sort();
    grants
}

pub fn foreign_grant_refusal(recipe: &Recipe, approved: &BTreeSet<String>) -> Option<String> {
    let interface = unapproved_foreign(recipe, approved)?;
    Some(format!(
        "the recipe grants Foreign={interface}; pass --grant Foreign={interface}"
    ))
}

/// The first Foreign interface `recipe` binds that `approved` lacks.
pub fn unapproved_foreign<'a>(recipe: &'a Recipe, approved: &BTreeSet<String>) -> Option<&'a str> {
    crate::foreign_archive::native_bindings(recipe)
        .filter_map(|grant| grant.values.first())
        .find(|interface| !approved.contains(*interface))
        .map(String::as_str)
}

pub fn foreign_grant_lines(
    recipe: &Recipe,
    root: ContentHash,
) -> impl Iterator<Item = String> + '_ {
    crate::foreign_archive::native_bindings(recipe).filter_map(move |grant| {
        let interface = grant.values.first()?;
        let target = &recipe.launch.target;
        let Some(archive) = grant.archive else {
            return Some(format!(
                "foreign: {interface}: target {target}, no archive, not linked, recipe {}",
                selection(root),
            ));
        };
        let definition = DefPath::from_full(interface)?.definition_identity();
        let linked = recipe.foreign_modules.iter().find_map(|leaf| {
            let row = leaf
                .targets()
                .iter()
                .find(|row| row.target == *target && row.archive == archive)?;
            let abi = crate::foreign_header::Abi::parse(&leaf.functions.first()?.header)?;
            (abi.interface == definition).then_some((leaf.thread(), &row.system))
        });
        let linked = match linked {
            Some((thread, system)) => {
                let system = if system.is_empty() {
                    "none".into()
                } else {
                    system.join(" ")
                };
                format!("thread {}, system {system}", thread.as_str())
            }
            None => "not linked".into(),
        };
        Some(format!(
            "foreign: {interface}: target {target}, archive sha256 {}, {linked}, recipe {}",
            selection(archive.hash),
            selection(root),
        ))
    })
}
