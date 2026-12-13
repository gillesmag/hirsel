use super::*;

#[path = "placement.rs"]
pub mod placement;

/// The link-slot key under which an executable's bytes are stored.
/// `build.workers` is absent from the executable's identity, so two builds that
/// differ only in it share one identity and all compiled objects while keeping
/// distinct linked binaries in their slots.
pub(crate) fn image_slot_key(
    identity: ContentHash,
    workers: Option<u32>,
) -> io::Result<ContentHash> {
    match workers {
        None => Ok(identity),
        Some(workers) => key("hirsel.core-executable-workers.v1", &(identity, workers)),
    }
}

/// Where a native link's link editor and its argv come from.
#[derive(Clone, Debug)]
pub enum Link {
    /// Capture the link recipe through this C driver (`--cc`, or the pinned
    /// LLVM's clang for a compiler that is not installed).
    Driver(PathBuf),
    /// The recipe an installation bundled: its own `bin/ld.lld`
    /// and its link kit. No C driver runs.
    Installed(PathBuf),
}
impl Link {
    /// Tests drive the C driver they link through directly.
    #[cfg(any(test, feature = "native-test-fixtures"))]
    pub fn driver(&self) -> &Path {
        match self {
            Link::Driver(driver) => driver,
            Link::Installed(_) => panic!("tests link through a C driver"),
        }
    }
}
/// Replay configuration for the launcher-only `hirsel replay` / `test --replay` path.
#[derive(Clone, Debug, Serialize)]
pub struct ReplayPlan {
    pub path: String,
    pub diagnose: bool,
}

/// What serves one entry provider parameter at launch. A test's options hold
/// one per parameter of its entry, in declaration order, so binding a
/// parameter to a deterministic provider changes a slot's value and never the
/// shape of the entry policy.
#[derive(Clone, Debug, serde::Deserialize, Eq, PartialEq, Serialize)]
pub enum EntryProvider {
    /// The host's provider under the run's grants.
    Host,
    /// A named deterministic provider and its encoded parameters.
    Sim { name: String, parameters: Vec<u8> },
}

impl EntryProvider {
    pub const SIM_CLOCK: &'static str = "SimClock";
    pub const SIM_RANDOM: &'static str = "SimRandom";
    pub const SIM_TELEMETRY: &'static str = "SimTelemetry";
    pub const SIM_DIR: &'static str = "SimDir";
    pub const SIM_NET: &'static str = "SimNet";
    pub const SIM_FS: &'static str = "SimFs";

    pub fn sim_clock(clock: hirsel_pkg::grant::SimClock) -> Self {
        let mut parameters = Vec::with_capacity(16);
        parameters.extend_from_slice(&clock.start_mono_ns.to_le_bytes());
        parameters.extend_from_slice(&clock.start_wall_ms.to_le_bytes());
        Self::Sim {
            name: Self::SIM_CLOCK.into(),
            parameters,
        }
    }

    pub fn sim_random() -> Self {
        Self::Sim {
            name: Self::SIM_RANDOM.into(),
            parameters: Vec::new(),
        }
    }

    pub fn sim_telemetry() -> Self {
        Self::Sim {
            name: Self::SIM_TELEMETRY.into(),
            parameters: Vec::new(),
        }
    }

    pub fn sim_dir() -> Self {
        Self::Sim {
            name: Self::SIM_DIR.into(),
            parameters: Vec::new(),
        }
    }

    pub fn sim_net() -> Self {
        Self::Sim {
            name: Self::SIM_NET.into(),
            parameters: Vec::new(),
        }
    }

    pub fn sim_fs() -> Self {
        Self::Sim {
            name: Self::SIM_FS.into(),
            parameters: Vec::new(),
        }
    }

    pub fn as_sim_clock(&self) -> Option<hirsel_pkg::grant::SimClock> {
        let Self::Sim { name, parameters } = self else {
            return None;
        };
        if name != Self::SIM_CLOCK || parameters.len() != 16 {
            return None;
        }
        Some(hirsel_pkg::grant::SimClock {
            start_mono_ns: u64::from_le_bytes(parameters[0..8].try_into().ok()?),
            start_wall_ms: u64::from_le_bytes(parameters[8..16].try_into().ok()?),
        })
    }

    pub fn is_sim_random(&self) -> bool {
        matches!(
            self,
            Self::Sim { name, parameters } if name == Self::SIM_RANDOM && parameters.is_empty()
        )
    }

    pub fn is_sim_telemetry(&self) -> bool {
        matches!(
            self,
            Self::Sim { name, parameters } if name == Self::SIM_TELEMETRY && parameters.is_empty()
        )
    }

    pub fn is_sim_dir(&self) -> bool {
        matches!(
            self,
            Self::Sim { name, parameters } if name == Self::SIM_DIR && parameters.is_empty()
        )
    }

    pub fn is_sim_net(&self) -> bool {
        matches!(
            self,
            Self::Sim { name, parameters } if name == Self::SIM_NET && parameters.is_empty()
        )
    }

    pub fn is_sim_fs(&self) -> bool {
        matches!(
            self,
            Self::Sim { name, parameters } if name == Self::SIM_FS && parameters.is_empty()
        )
    }
}

/// Runtime and linker inputs are explicit, independently produced artifacts.
#[derive(Clone)]
pub struct NativeOptions {
    pub compiler: hirsel_core_ids::CompilerIdentity,
    /// Recording runtime (`build --set build.recording=true`, `run --record`, `replay`, `test --replay`).
    pub recording: bool,
    pub store_teardown: bool,
    /// Capture build (`docs/capture-build.md`): the capture rewrite runs and
    /// the entry calls the capture runtime. Only `hirsel debug` sets it.
    pub capture: bool,
    /// A test worker: its entry installs the law board's worker timing.
    pub law_timing: bool,
    /// Render startup grant hints for tests configured in hirsel.hcfg.
    pub manifest_test_grants: bool,
    /// Keep the linked image in a link slot for the next request of the same
    /// link key (`build`, `run`). A test's image is never kept: it is linked
    /// into its session's scratch directory, which the session removes.
    pub keep_image: bool,
    /// Coverage build (`docs/coverage.md`) scope, or none.
    pub coverage: Option<hirsel_core_ir::coverage::Scope>,
    pub replay: Option<ReplayPlan>,
    pub backend: Backend,
    pub codegen: hirsel_core_ids::CodegenProfile,
    pub debug_lines: bool,
    pub target: String,
    pub runtime: PathBuf,
    /// Required content digest when `runtime` came from the installation.
    pub registered_runtime_digest: Option<ContentHash>,
    pub link: Link,
    pub cas: PathBuf,
    pub output: PathBuf,
    pub output_kind: OutputKind,
    /// Standalone executable builds refuse entries with missing grants (R3).
    pub require_entry_grants: bool,
    /// Link a whole executable for delivery outside this store or for a
    /// reader that needs the native image's symbols or source sections.
    pub standalone: bool,
    /// Optional explicit list of closed function exports for `OutputKind::Module` (PACK-14/15).
    pub module_exports: Vec<crate::ExportSelection>,
    pub root_limit: u64,
    /// The package's checked pure sizing entry for recipe publication.
    pub sizing: Option<hirsel_core_ids::DefPath>,
    /// When the development launcher supplied the root default, the entry's
    /// reach selects the Place profile. Explicit and recorded roots are fixed.
    pub default_place_root: Option<u64>,
    /// `build.stack.reserve_bytes`: the bytes each task stack maps above its guard.
    pub stack_reserve: u64,
    /// `build.workers`: standalone executable unit pool worker count, or `None` to derive `max(1, C - P)`.
    pub workers: Option<u32>,
    pub place_allowance: Option<u64>,
    /// The release recipe's `accepts_place_links`: the closure reaches `places.accept`
    /// (host operation 228), so the launch plan takes the `places` stream for the links
    /// offered to the run. A development build's plan decides it from its reached
    /// instances (`native_entry::reached_launch_plan`).
    pub accepts_place_links: bool,
    pub instance_limit: usize,
    pub directories: Vec<String>,
    pub grant_mask: u64,
    /// `Cores=<N>` entry grant budget (CAP-4, CONC-15).
    pub cores: Option<u32>,
    pub net_rules: Vec<hirsel_core_net::GrantRule>,
    pub unix_roots: std::collections::BTreeMap<String, String>,
    pub hub_entries: std::collections::BTreeMap<String, String>,
    pub child_calls: std::collections::BTreeMap<String, (String, String)>,
    pub delegated_places: std::collections::BTreeMap<String, String>,
    pub secret_grants: Vec<hirsel_core_net::SecretGrant>,
    /// `Cred` grants, one per named `main` parameter (TLS-7).
    pub cred_grants: Vec<hirsel_core_net::CredGrant>,
    pub foreign_grants: BTreeSet<String>,
    pub(crate) loader_pools: Vec<String>,
    pub(crate) exec_grants: Vec<hirsel_pkg::exec_binding::ExecBinding>,
    pub env_patterns: Option<hirsel_core_net::EnvPatterns>,
    /// One provider binding per entry parameter (empty outside a test).
    pub entry_providers: Vec<EntryProvider>,
    /// Deterministic test-entry provider bindings (`SimClock`, `SimRandom`, `SimTelemetry`, `SimNet`, `SimFs`).
    pub sim_providers: hirsel_pkg::grant::SimProviders,
    /// Cross-Unit `--sim` execution configuration (skew, strategy, minimization, replay, host-grant opt-out).
    pub sim_config: Option<hirsel_core_ids::sim_token::SimRunConfig>,
    /// Diagnostic build: exact root reservation peak, unsuitable for timing samples.
    pub logical_charge_report: Option<PathBuf>,
    /// The refusal mode of this test request. Only admission adds emitted probes.
    pub test_sweep: Option<hirsel_core_ids::launch::TestSweep>,
    /// The compiler installation's selected fixed machine code for this target.
    pub platform: Option<crate::installation::PlatformPack>,
    /// The remote cache authorized for this request.
    pub remote: Option<Arc<crate::remote::Remote>>,
    /// Configured `verdict_epochs` from user config, preserved even when an
    /// offline or frozen request skips an HTTP remote session.
    pub verdict_epochs: std::collections::BTreeMap<String, u64>,
    /// The toolchain this request already observed for its request record's
    /// key: the build links with it rather than observing again, so the
    /// executable is the one the key names.
    pub(crate) observed: Option<
        Arc<(
            crate::tool_inputs::Toolchain,
            crate::tool_inputs::LinkRecipe,
        )>,
    >,
}

impl NativeOptions {
    /// The instance limit `build.native.instance_limit` chose for this build.
    pub fn instances(&self) -> crate::InstanceLimit {
        crate::InstanceLimit::native(self.instance_limit)
    }

    pub fn for_test(&self, runs: &hirsel_pkg::package_dir::TestRuns, test: &DefPath) -> Self {
        let (limit, grants) = runs.for_test(test);
        let mut options = self.clone();
        options.root_limit = limit;
        options.default_place_root = None;
        options.manifest_test_grants = runs.from_manifest();
        options.apply_grants(grants);
        options
    }

    pub fn exec_grants(&self) -> &[hirsel_pkg::exec_binding::ExecBinding] {
        &self.exec_grants
    }

    pub fn exec_grants_mut(&mut self) -> &mut [hirsel_pkg::exec_binding::ExecBinding] {
        &mut self.exec_grants
    }

    pub fn limit_entry_grants(&mut self, exec: usize, loaders: usize) {
        self.exec_grants.truncate(exec);
        self.loader_pools.truncate(loaders);
    }

    pub fn apply_grants(&mut self, grants: &hirsel_pkg::package_dir::Grants) {
        self.directories.clone_from(&grants.directories);
        self.grant_mask = grants.mask();
        self.cores = grants.cores;
        self.net_rules.clone_from(&grants.net_rules);
        self.unix_roots.clone_from(&grants.unix_roots);
        self.hub_entries.clone_from(&grants.hub_entries);
        self.child_calls.clone_from(&grants.child_calls);
        self.delegated_places.clone_from(&grants.delegated_places);
        self.secret_grants.clone_from(&grants.secrets);
        self.cred_grants.clone_from(&grants.creds);
        self.foreign_grants.clone_from(&grants.foreign);
        self.loader_pools.clone_from(&grants.loader_pools);
        self.exec_grants.clone_from(&grants.exec);
        self.env_patterns.clone_from(&grants.env);
        let sim_world = self.sim_providers.sim_world || grants.sim_providers.sim_world;
        self.sim_providers = grants.sim_providers;
        self.sim_providers.sim_world = sim_world;
    }

    /// The content store whose link slots keep this build's image; none for
    /// a test's, which is never kept.
    pub(crate) fn link_slots(&self) -> Option<&Path> {
        self.keep_image.then_some(&*self.cas)
    }

    pub fn launch_root(&self, place: bool) -> u64 {
        if place {
            self.default_place_root.unwrap_or(self.root_limit)
        } else {
            self.root_limit
        }
    }

    pub fn llvm_release(&self) -> bool {
        matches!(self.backend, Backend::Llvm) && self.codegen.optimized()
    }

    /// The link-slot key under which this build's executable bytes are stored.
    pub(crate) fn slot_key(&self, identity: ContentHash) -> io::Result<ContentHash> {
        image_slot_key(identity, self.workers)
    }

    /// Refuse a `build.workers` outside its range or on an image that is not a
    /// standalone executable.
    pub(crate) fn check_workers(&self) -> Result<(), NativeStop> {
        let Some(workers) = self.workers else {
            return Ok(());
        };
        hirsel_config_schema::launch::BUILD_WORKERS
            .check(u64::from(workers))
            .map_err(NativeStop::Entry)?;
        if self.output_kind != OutputKind::Executable {
            return Err(NativeStop::Entry(
                "build.workers is unavailable for embedded images".into(),
            ));
        }
        Ok(())
    }

    pub fn bind_exec(&mut self) -> Result<(), NativeStop> {
        self.exec_grants
            .iter_mut()
            .try_for_each(hirsel_pkg::exec_binding::ExecBinding::seal_policy)
            .map_err(NativeStop::Entry)
    }

    /// Development defaults use Cranelift without optimizations, line tables,
    /// or a charge report. An installation prebuilds with these options.
    pub fn development(
        compiler: hirsel_core_ids::CompilerIdentity,
        target: String,
        runtime: PathBuf,
        link: Link,
        output: PathBuf,
        cas: PathBuf,
    ) -> Self {
        Self {
            compiler,
            backend: Backend::Cranelift,
            codegen: hirsel_core_ids::CodegenProfile::Dev,
            debug_lines: false,
            target,
            runtime,
            registered_runtime_digest: None,
            link,
            cas,
            output,
            output_kind: OutputKind::Executable,
            require_entry_grants: false,
            standalone: false,
            module_exports: vec![],
            root_limit: hirsel_config_schema::launch::DEVELOPMENT_ROOT,
            default_place_root: None,
            stack_reserve: hirsel_core_layout::stack::RESERVATION,
            workers: None,
            place_allowance: None,
            accepts_place_links: false,
            instance_limit: DEFAULT_INSTANCE_LIMIT,
            recording: false,
            store_teardown: false,
            capture: false,
            law_timing: false,
            manifest_test_grants: false,
            keep_image: true,
            coverage: None,
            replay: None,
            directories: vec![],
            grant_mask: 0,
            cores: None,
            net_rules: vec![],
            unix_roots: Default::default(),
            delegated_places: Default::default(),
            hub_entries: Default::default(),
            child_calls: Default::default(),
            secret_grants: vec![],
            cred_grants: vec![],
            foreign_grants: BTreeSet::new(),
            loader_pools: vec![],
            exec_grants: vec![],
            env_patterns: None,
            entry_providers: vec![],
            sim_providers: hirsel_pkg::grant::SimProviders::default(),
            sim_config: None,
            logical_charge_report: None,
            sizing: None,
            test_sweep: None,
            observed: None,
            remote: None,
            platform: None,
            verdict_epochs: Default::default(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct BuildProduct {
    /// Native implementation copies, never semantic type instances.
    pub private_variants: usize,
    pub executable: PathBuf,
    /// The detached symbols delivered by this native link, if any.
    #[serde(skip)]
    pub debug_file: Option<PathBuf>,
    /// The executable's key: its objects' identities, the entry plan, the
    /// sources digest and the link inputs. Its record is stored under it.
    pub identity: ContentHash,
    /// The entry's PROG-10 code address.
    pub address: ContentHash,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipe: Option<ContentHash>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assembly: Option<recipe_build::AssemblyRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<placement::ModulePlacement>,
    /// The entry's PROG-9 revision.
    pub revision: ContentHash,
    pub compiled: usize,
    pub linked: bool,
    /// True means diagnostic instrumentation; timings are not performance samples.
    pub observation_mode: bool,
    pub debug_lines: bool,
    /// The walk's and the link's work counters.
    pub reach: crate::reach::ReachCounters,
    /// A coverage build's site map: the fragments of its linked objects,
    /// one record per id (`docs/coverage.md`, "The site map").
    #[serde(skip)]
    pub(crate) coverage: Option<Arc<hirsel_core_ir::coverage::Fragment>>,
}

impl BuildProduct {
    pub fn coverage(&self) -> Option<&hirsel_core_ir::coverage::Fragment> {
        self.coverage.as_deref()
    }
}

pub fn optimized(options: &NativeOptions, _instance: &Identity) -> bool {
    options.codegen.optimized()
}

fn cranelift_hooks(options: &NativeOptions) -> hirsel_cranelift::core::TestHooks {
    let admission = options.test_sweep == Some(hirsel_core_ids::launch::TestSweep::Admission)
        || admission_hooks();
    if admission {
        hirsel_cranelift::core::TestHooks::Admission
    } else {
        hirsel_cranelift::core::TestHooks::None
    }
}

fn emit_cranelift_with_layouts(
    module: &Module,
    symbols: &[String],
    layouts: &[hirsel_core_layout::RecipeRow],
    options: &NativeOptions,
    object_key: ContentHash,
    cache: &mut dyn hirsel_cranelift::core::CleanupObjects,
) -> Result<hirsel_core_ir::source::NativeObject, String> {
    let emission = hirsel_cranelift::core::Options {
        target: &options.target,
        codegen: options.codegen,
        debug_lines: true,
    };
    hirsel_cranelift::core::emit_instance(
        module,
        symbols,
        layouts,
        &emission,
        object_key,
        options.logical_charge_report.is_some(),
        cranelift_hooks(options),
        cache,
    )
    .map_err(|error| error.to_string())
}

pub(super) fn emit_cranelift_batch(
    emitter: &mut hirsel_cranelift::core::BatchEmitter,
    module: Module,
    (mut symbols, imported): (Vec<String>, &hirsel_core_ir::extent::ViewImports),
    options: &NativeOptions,
    object_key: ContentHash,
    cache: &mut dyn hirsel_cranelift::core::CleanupObjects,
    reach: Option<&std::sync::Arc<hirsel_core_ir::law::Tripwires>>,
) -> Result<hirsel_core_ir::source::NativeObject, String> {
    let _timing = crate::meter::law_report::span("codegen");
    let (shared, recipes) = prepare_bound(module, &mut symbols, imported, options, reach)?;
    emitter
        .emit_instance(
            std::borrow::Cow::Owned(shared),
            &symbols,
            &recipes,
            true,
            object_key,
            options.logical_charge_report.is_some(),
            cranelift_hooks(options),
            cache,
        )
        .map_err(|error| error.to_string())
}

fn prepare_bound(
    mut shared: Module,
    symbols: &mut Vec<String>,
    imported: &hirsel_core_ir::extent::ViewImports,
    options: &NativeOptions,
    reach: Option<&std::sync::Arc<hirsel_core_ir::law::Tripwires>>,
) -> Result<(Module, Vec<hirsel_core_layout::RecipeRow>), String> {
    // The compiler identity in the cache key covers slot sharing and verification.
    shared.law_observation = options.recording;
    shared.law_reach = reach.cloned();
    shared.store_teardown = options.store_teardown;
    shared.track_pack_owners = options.output_kind != OutputKind::Executable;
    shared.pack_module = options.output_kind == OutputKind::Module;
    shared.coverage = options.coverage.clone();
    shared.external_call_sites = !options.foreign_grants.is_empty();
    let recipes = {
        let _ice = hirsel_core_ids::ice::enter(hirsel_core_ids::ice::Phase::Layout, None);
        hirsel_core_layout::compute(&shared.types).map_err(|e| format!("{e:?}"))?
    };
    hirsel_core_ir::extent::specialize_view_unit(&mut shared, &recipes, imported, Some(symbols));
    let Module {
        functions,
        signatures,
        ..
    } = &mut shared;
    for body in functions.iter_mut().filter_map(|f| f.body.as_mut()) {
        hirsel_core_ir::extent::share_slots(body, signatures);
    }
    hirsel_core_ir::residue::specialize_unit(&mut shared, imported);
    hirsel_core_ir::residue::version_unit(&mut shared, imported);
    Ok((shared, recipes))
}

fn admission_hooks() -> bool {
    cfg!(test) && std::env::var_os("HIRSEL_TEST_ADMISSION_EMISSION").is_some()
}

/// The environment every development object key starts with, encoded: the
/// object schema, the compiler, the runtime ABI, the engine library, the
/// target, the backend and the emission settings.
pub fn environment(options: &NativeOptions, runtime: ContentHash) -> io::Result<Vec<u8>> {
    let mut environment = encode(&(
        crate::native_object::SCHEMA,
        options.compiler.0,
        runtime,
        engine_library(options.backend)?,
        &options.target,
        options.backend,
        ("hirsel.native-codegen.v1", options.codegen),
        options.recording,
        options.logical_charge_report.is_some(),
        !options.foreign_grants.is_empty(),
        matches!(options.backend, Backend::Llvm) && !hirsel_llvm_lazy::core::facts_enabled(),
    ))?;
    // Coverage, store-teardown and capture switches append their tags only
    // when set.
    if let Some(scope) = &options.coverage {
        environment.extend(encode(&(hirsel_core_ir::coverage::KEY_TAG, scope))?);
    }
    if options.test_sweep == Some(hirsel_core_ids::launch::TestSweep::Admission)
        || admission_hooks()
    {
        environment.extend(encode(&"hirsel.test-admission.v1")?);
    }
    if options.store_teardown {
        environment.extend(encode(&"hirsel.store-teardown.v1")?);
    }
    if options.capture {
        environment.extend(encode(&hirsel_core_ir::capture::KEY_TAG)?);
    }
    if options.sim_providers.sim_world {
        environment.extend(encode(&"hirsel.sim-world.v1")?);
    }
    if options.output_kind == OutputKind::Module {
        environment.extend(encode(&"hirsel.pack-module.v1")?);
    } else if options.output_kind == OutputKind::StaticLibrary {
        environment.extend(encode(&"hirsel.pack-host.v1")?);
    }
    Ok(environment)
}

// A unit is the producer's complete module, including type shapes and finalizers.
// The cache chooses its granularity; this boundary never strips type/drop inputs.
pub fn emit_unit(
    module: &Module,
    symbols: impl FnOnce() -> Vec<String>,
    options: &NativeOptions,
    object_key: ContentHash,
    instance: &Identity,
    cache: &mut dyn hirsel_cranelift::core::CleanupObjects,
) -> Result<hirsel_core_ir::source::NativeObject, String> {
    emit_bound(
        Cow::Borrowed(module),
        (symbols(), &Default::default()),
        options,
        object_key,
        instance,
        cache,
        None,
    )
}

pub(super) fn emit_bound(
    module: Cow<'_, Module>,
    (mut symbols, imported): (Vec<String>, &hirsel_core_ir::extent::ViewImports),
    options: &NativeOptions,
    object_key: ContentHash,
    instance: &Identity,
    cache: &mut dyn hirsel_cranelift::core::CleanupObjects,
    reach: Option<&std::sync::Arc<hirsel_core_ir::law::Tripwires>>,
) -> Result<hirsel_core_ir::source::NativeObject, String> {
    let _timing = crate::meter::law_report::span("codegen");
    let (shared, recipes) =
        prepare_bound(module.into_owned(), &mut symbols, imported, options, reach)?;
    let module = &shared;
    match options.backend {
        Backend::Cranelift => {
            emit_cranelift_with_layouts(module, &symbols, &recipes, options, object_key, cache)
        }
        Backend::Llvm => {
            if options.codegen.optimized() && options.output_kind == OutputKind::Module {
                return Err(
                    "optimised LLVM modules assemble through partitioned release emission".into(),
                );
            }
            let target = hirsel_core_layout::Target::from_triple(&options.target)
                .ok_or_else(|| format!("unsupported LLVM target {}", options.target))?;
            let emitted = hirsel_llvm_lazy::core::emit_instance(
                module,
                &symbols,
                target,
                options.codegen,
                options.logical_charge_report.is_some(),
                options.output_kind == OutputKind::Module,
                options.test_sweep == Some(hirsel_core_ids::launch::TestSweep::Admission),
                cache,
            );
            emitted.map_err(|e| e.to_string()).and_then(|bytes| {
                let coverage =
                    hirsel_core_ir::coverage::fragment(module).map_err(|m| m.to_string())?;
                // The object key names the libLLVM file; the alias a link keeps
                // for the rows derives from the instance instead.
                let alias = debug_alias(&encode(instance).map_err(|e| e.to_string())?);
                hirsel_llvm_lazy::core::finish_native_object(bytes, alias, true, coverage)
            })
        }
    }
}

/// `domain` over the encoded `(environment, rest)`: a tuple encodes as its
/// fields in order.
pub(super) fn environment_key(
    domain: &str,
    environment: &[u8],
    rest: &impl Serialize,
) -> io::Result<ContentHash> {
    let mut bytes = environment.to_vec();
    bytes.extend(encode(rest)?);
    Ok(ContentHash::of_parts(domain, [&bytes[..]]))
}

impl CheckProduct {
    /// The tripwires an observed executable of development units reports
    /// reach for: its units call the reach hook and its entry unit links
    /// their site words. No other build has either half.
    pub(super) fn reach(
        &self,
        options: &NativeOptions,
    ) -> Result<Option<&Arc<hirsel_core_ir::law::Tripwires>>, NativeStop> {
        (options.recording && options.output_kind == OutputKind::Executable)
            .then(|| self.tripwires())
            .transpose()
            .map_err(Into::into)
    }
}
