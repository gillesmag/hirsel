//! The fresh link object: C-ABI startup, entry binding and current source data.
//! Both program engines use this one Object/Cranelift writer on both targets.
use crate::native::{Backend, EntryAbi, NativeOptions, NativeStop};
use cranelift_codegen::{
    ir,
    settings::{self, Configurable},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module as _};
use cranelift_object::{ObjectBuilder, ObjectModule};
use hirsel_core_ir::source::SourceMap;
use hirsel_core_layout::{Fixed, Layout, Target};
use hirsel_cranelift::unwind::Unwind;
use serde::Serialize;
use std::os::unix::ffi::OsStrExt;

mod adapter;
mod code;
mod data;
mod embed;
pub use embed::APPLE_MANIFEST_SECTION;
mod foreign;
pub mod launch_config;
mod policy;
pub(crate) mod release_points;
mod report;
pub mod resolver;
pub use policy::{Policy, policy};
mod sites;
#[cfg(feature = "native-test-fixtures")]
pub(crate) mod testing {
    pub use super::sites::{RuntimeUses, check_linked_sites};
}
#[cfg(test)]
mod child_call_class_law;
#[cfg(test)]
mod recording_slots_law;
pub(crate) mod slab_host;
mod start;
use code::{Code, I8, I32, I64};
pub(crate) use data::encode_module_sources;
pub use data::source_site;
pub(crate) use sites::{
    Referenced, RuntimeUses, check_linked_sites, emit_site_symbols, runtime_sources,
    runtime_sources_checked, runtime_sources_planned,
};
type Result<T> = std::result::Result<T, String>;
/// The link's members and their keys (`runtime_sources`).
type Inputs<'a> = (
    &'a [crate::native::link_input::Member],
    &'a [(hirsel_core_ids::ContentHash, u64)],
);
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// runner@1/runner hosts Describe/Preview and the Store-backed serving lifecycle.
// launch_server and launch_factory share describe_launch. A Place's factory
// serves through serve_registration. The operate variants and the embedded host,
// which start a Place from a Program, share operate_with_report_body.
const PLACE_HOST_ROOTS: &[&str] = &[
    "describe_launch",
    "serve_registration",
    "operate_with_report_body",
];

/// Whether the entry reaches a host of the place-only launch protocol.
pub(crate) fn reaches_place<'d>(
    definitions: impl IntoIterator<Item = &'d hirsel_core_ids::DefPath>,
    supplied_by_toolchain: impl Fn(&hirsel_core_ids::PackageId) -> bool,
) -> bool {
    definitions.into_iter().any(|d| {
        let item = &d.0;
        item.modules == ["runner"]
            && PLACE_HOST_ROOTS.contains(&item.name.as_str())
            && item
                .package
                .is_toolchain_runner(supplied_by_toolchain(&item.package))
    })
}

/// Whether the closure accepts same-host links: it reaches `places.accept`, the only
/// caller of host operation 228 (`PLACE_LINK_ACCEPT`).
pub(crate) fn accepts_place_links<'d>(
    definitions: impl IntoIterator<Item = &'d hirsel_core_ids::DefPath>,
) -> bool {
    definitions.into_iter().any(|d| d.is_core("places.accept"))
}

impl crate::CheckProduct {
    pub(crate) fn reaches_place<'i>(
        &self,
        instances: impl IntoIterator<Item = &'i hirsel_core_ir::Identity>,
    ) -> bool {
        reaches_place(instances.into_iter().map(|i| &i.definition), |package| {
            self.index.supplied_by_toolchain(package)
        })
    }
}

/// The private activation of a `Place(binding)` executable and the factory its
/// entry enters once the registration is installed (PACK-17).
#[derive(Clone, Serialize)]
pub(crate) struct Activation {
    symbol: String,
    factory: String,
    /// The layout of the activation's `BoundTable`, and where that table keeps
    /// the descriptors of its `fact` and `release` adapters.
    size: u64,
    align: u64,
    fact: u64,
    release: u64,
}

impl Activation {
    /// `function` is the activation in `module`; its result is the table.
    pub(crate) fn of(
        module: &hirsel_core_ir::Module,
        function: hirsel_core_ir::FuncId,
        symbol: String,
        factory: String,
    ) -> Result<Self> {
        let table = module.signatures[module.functions[function.index()].signature.index()]
            .dest
            .ok_or("a Place activation has no table")?;
        let recipes = hirsel_core_layout::compute(&module.types)
            .map_err(|e| format!("Place activation layout: {e:?}"))?;
        let (hirsel_core_layout::Body::Record(fields), Layout::Fixed(fixed)) = (
            &module.types[table.index()].body,
            &recipes[table.index()].layout,
        ) else {
            return Err("a Place activation's table is not a fixed record".into());
        };
        let word = |name: &str| {
            fields
                .iter()
                .position(|field| field.name == name)
                .and_then(|at| fixed.offsets.first()?.get(at).copied())
                .ok_or_else(|| format!("a Place activation's table has no `{name}` word"))
        };
        Ok(Self {
            symbol,
            factory,
            size: fixed.size,
            align: fixed.align,
            fact: word("fact")?,
            release: word("release")?,
        })
    }

    pub(crate) fn symbols(&self) -> [&str; 2] {
        [&self.symbol, &self.factory]
    }
}

/// A cheap link-key input. Machine code is emitted only after a link-cache miss.
#[derive(Serialize)]
pub struct Plan<'a> {
    symbol: String,
    identity: String,
    #[serde(skip)]
    manifest: Option<Vec<u8>>,
    layout: &'a Fixed,
    exit_offset: Option<u64>,
    /// PROG-3: the encoded text program of a non-`Exit` error.
    error_text: Option<Vec<u8>>,
    parameters: &'a [hirsel_core_net::LaunchParameter],
    cleanup: Option<String>,
    launch_digest_unused: bool,
    /// The linked image is closed and self-contained over its release std, so
    /// linked object relocations cover every executable call site.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    closed_image: bool,
    release_sites: &'a [hirsel_core_ir::source::ReleaseSite],
    pub(crate) release_debug_sites: &'a [hirsel_core_ir::source::ReleaseSite],
    pub(crate) remarks: &'a [hirsel_core_ir::source::CodegenRemark],
    root_limit: u64,
    /// `build.stack.reserve_bytes`. Absent from a plan at the default, which
    /// keeps every other program's link key.
    #[serde(skip_serializing_if = "default_stack_reserve")]
    stack_reserve: u64,
    /// `build.workers`: absent from the executable's identity, recipe and pass keys.
    #[serde(skip)]
    pub(super) workers: Option<u32>,
    /// The private Linux Front service reserves its Stdin grant for HUP.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    front_reload_stdin: bool,
    net_rules: &'a [hirsel_core_net::GrantRule],
    unix_roots: &'a std::collections::BTreeMap<String, String>,
    env_patterns: Option<String>,
    charge_report: Option<Vec<u8>>,
    recording: bool,
    /// A coverage executable's entry maps its flags onto the raw file
    /// (`docs/coverage.md`, "The raw file"). Absent from a plain plan's
    /// encoding, which is the encoding it had before coverage.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    coverage: bool,
    /// A test worker's entry installs the law board's worker timing. Absent
    /// from every other plan's encoding.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    law_timing: bool,
    /// A capture build's entry hands its replay to the capture runtime
    /// (`docs/capture-build.md`). Absent from every other plan's encoding.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    capture: bool,
    /// The program reaches a Runner host root, so the entry reads the
    /// place-only launch words (launch.md, "Private prefix"). Absent from a
    /// plain plan's encoding, which keeps every other program's link key.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    place: bool,
    /// The registration a `Place(binding)` executable's entry activates before
    /// its factory (PACK-17). Absent from every other plan's encoding.
    #[serde(skip_serializing_if = "Option::is_none")]
    activation: Option<Activation>,
    place_allowance: Option<u64>,
    /// The closure accepts same-host links, so the entry links the `places`
    /// operations without a grant that uses the stream. Absent from every other
    /// plan's encoding.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    accepts_place_links: bool,
    #[serde(skip)]
    backend: Backend,
    /// `store@1/store/verify_teardown` symbol registered at `@test` startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    store_teardown_fn: Option<String>,
    /// An observed development executable's tripwires in dense index order:
    /// each site's key and the symbol of its index word
    /// (`hirsel_core_ir::law::Tripwires`). Absent from every other plan's
    /// encoding.
    #[serde(skip_serializing_if = "Option::is_none")]
    reach: Option<(Vec<String>, Vec<String>)>,
    replay: Option<&'a crate::native::ReplayPlan>,
    foreign: Vec<foreign::Function<'a>>,
    /// Descriptor link symbols (`{symbol}$static`) of spawnable helper entries
    /// whose unit-local closure reaches native foreign code (P6b `SPAWN_OPAQUE`).
    #[serde(skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    opaque_spawns: std::collections::BTreeSet<Vec<u8>>,
    /// Thread declarations (`0 = Any`, `1 = Own`, `2 = Initial`) of reached native
    /// foreign leaves, in ascending leaf order (FFI-2, FFI-7). Absent when empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    foreign_pins: Vec<u8>,
    /// The contained modules the foreign functions call into (FFI-15).
    /// Absent from a plan with none, which keeps every native link key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    contained: Vec<foreign::Contained<'a>>,
    exec: Vec<(String, Vec<u8>, [u8; 32])>,
    /// Deterministic test-entry provider bindings (`SimClock`, `SimRandom`, `SimTelemetry`).
    /// Absent when every slot is host-bound, keeping every other program's link key.
    #[serde(skip_serializing_if = "all_host_providers")]
    entry_providers: &'a [crate::native::EntryProvider],
    #[serde(skip_serializing_if = "hirsel_pkg::grant::SimProviders::is_empty")]
    sim_providers: hirsel_pkg::grant::SimProviders,
}

fn all_host_providers(providers: &&[crate::native::EntryProvider]) -> bool {
    providers
        .iter()
        .all(|provider| matches!(provider, crate::native::EntryProvider::Host))
}
/// The launch plan of an entry: its parameters as grant requirements and the
/// grant bindings `options` carries for them. The link step and a host that
/// serves the recipe in its own process both take their grants from this value.
pub fn launch_plan(
    identity: &str,
    parameters: &[hirsel_core_ir::normal::EntryParameter],
    options: &NativeOptions,
) -> std::result::Result<hirsel_core_net::LaunchPlan, NativeStop> {
    use hirsel_core_ids::launch::GrantKind;
    use hirsel_core_net::{LaunchBinding, LaunchParameter, MaskedGrant};
    crate::native::recipe_grants::refuse_unmatched_grants(identity, parameters, options)?;
    crate::native::recipe_grants::refuse_ungranted_foreign(parameters, options)?;
    let mut ordinals = [0u64; hirsel_pkg::grant::GRANT_NAMES.len()];
    let mut matched_secrets = 0usize;
    let mut matched_creds = 0usize;
    let parameters = parameters
        .iter()
        .enumerate()
        .map(|(slot, p)| {
            let kind = if p.foreign_interface().is_some() {
                GrantKind::Foreign
            } else {
                hirsel_pkg::grant::kind_of_type(&p.ty)
                    .and_then(GrantKind::from_tag)
                    .ok_or_else(|| {
                        NativeStop::Entry(format!("unsupported provider parameter {}", p.ty))
                    })?
            };
            let provider = options.entry_providers.get(slot);
            let sim_net = kind == GrantKind::Net
                && (provider.is_some_and(|p| p.is_sim_net())
                    || options.entry_providers.is_empty() && options.sim_providers.net.is_some());
            let sim_fs = kind == GrantKind::Dir
                && (provider.is_some_and(|p| p.is_sim_fs())
                    || options.entry_providers.is_empty() && options.sim_providers.fs.is_some());
            let sim_bound = kind == GrantKind::Clock
                && (provider.and_then(|p| p.as_sim_clock()).is_some()
                    || options.entry_providers.is_empty() && options.sim_providers.clock.is_some())
                || kind == GrantKind::Random
                    && (provider.is_some_and(|p| p.is_sim_random())
                        || options.entry_providers.is_empty()
                            && options.sim_providers.random.is_some())
                || sim_net
                || sim_fs;
            let index = if sim_bound {
                0
            } else {
                let index = ordinals[kind as usize];
                ordinals[kind as usize] += 1;
                index
            };
            let binding = match kind {
                GrantKind::Dir => {
                    if sim_fs {
                        LaunchBinding::Dir(None)
                    } else {
                        LaunchBinding::Dir(options.directories.get(index as usize).cloned())
                    }
                }
                GrantKind::Secret => {
                    let grant = options
                        .secret_grants
                        .iter()
                        .find(|g| g.parameter() == p.name)
                        .cloned();
                    if grant.is_some() {
                        matched_secrets += 1;
                    }
                    LaunchBinding::Secret(grant)
                }
                GrantKind::Cred => {
                    let grant = options
                        .cred_grants
                        .iter()
                        .find(|g| g.parameter() == p.name)
                        .cloned();
                    if grant.is_some() {
                        matched_creds += 1;
                    }
                    LaunchBinding::Cred(grant)
                }
                GrantKind::Loader => {
                    LaunchBinding::Loader(options.loader_pools.get(index as usize).cloned())
                }
                GrantKind::Args => LaunchBinding::Args,
                GrantKind::Foreign => LaunchBinding::Foreign,
                GrantKind::Exec => LaunchBinding::Exec,
                GrantKind::Places => match options.delegated_places.get(&p.name) {
                    Some(target) => LaunchBinding::DelegatedPlaces(target.clone()),
                    None => LaunchBinding::Places,
                },
                GrantKind::Hub => LaunchBinding::Hub(options.hub_entries.get(&p.name).cloned()),
                GrantKind::ChildCall => {
                    LaunchBinding::ChildCall(options.child_calls.get(&p.name).cloned())
                }
                GrantKind::Seed => LaunchBinding::Seed,
                GrantKind::TelemetrySource => LaunchBinding::TelemetrySource,
                GrantKind::Cores => LaunchBinding::Cores(options.cores),
                other => LaunchBinding::Masked {
                    kind: MaskedGrant::from_kind(other).expect("all remaining kinds are masked"),
                    granted: sim_bound || options.grant_mask & other.bit() != 0,
                },
            };
            Ok(LaunchParameter {
                index,
                name: p.name.clone(),
                binding,
            })
        })
        .collect::<std::result::Result<Vec<_>, NativeStop>>()?;
    if matched_secrets != options.secret_grants.len() {
        return Err(NativeStop::Entry(
            "Secret grants must name distinct Secret parameters".into(),
        ));
    }
    if matched_creds != options.cred_grants.len() {
        return Err(NativeStop::Entry(
            "Cred grants must name distinct Cred parameters".into(),
        ));
    }
    Ok(hirsel_core_net::LaunchPlan {
        parameters,
        net_rules: options.net_rules.clone(),
        unix_roots: options.unix_roots.clone(),
        env_patterns: options.env_patterns.clone(),
        root_limit: options.root_limit,
        place_allowance: options.place_allowance,
        accepts_place_links: options.accepts_place_links,
        target: options.target.clone(),
    })
}
/// A development build's launch plan. The build decides from what it reached the
/// facts a release takes from its recipe.
pub(crate) fn reached_launch_plan(
    identity: &str,
    parameters: &[hirsel_core_ir::normal::EntryParameter],
    options: &NativeOptions,
    instances: &[hirsel_core_ir::Identity],
) -> std::result::Result<hirsel_core_net::LaunchPlan, NativeStop> {
    let mut plan = launch_plan(identity, parameters, options)?;
    plan.accepts_place_links = accepts_place_links(instances.iter().map(|i| &i.definition));
    Ok(plan)
}
fn default_stack_reserve(bytes: &u64) -> bool {
    *bytes == hirsel_core_layout::stack::RESERVATION
}
impl<'a> Plan<'a> {
    /// A non-default task stack reserve, which the entry hands the runtime
    /// before any task stack is mapped.
    pub(super) fn stack_reserve(&self) -> Option<u64> {
        (!default_stack_reserve(&self.stack_reserve)).then_some(self.stack_reserve)
    }

    /// A recording or replay entry of a program that can spawn units: it
    /// hands the runtime the link's descriptor index and spawn table.
    pub(crate) fn recording_units(&self, spawns_units: bool) -> bool {
        (self.recording || self.replay.is_some()) && spawns_units
    }

    /// The link's descriptor names and spawn table for
    /// [`Self::recording_units`], else none.
    pub(crate) fn descriptors(
        &self,
        spawns_units: bool,
        members: &[crate::native::link_input::Member],
        keys: &[(hirsel_core_ids::ContentHash, u64)],
    ) -> std::io::Result<sites::Descriptors> {
        sites::descriptors(self.recording_units(spawns_units), members, keys)
    }
    pub fn new(
        symbol: String,
        identity: String,
        binding: &'a EntryAbi,
        cleanup: Option<String>,
        launch_digest_unused: bool,
        launch: &'a hirsel_core_net::LaunchPlan,
        options: &'a NativeOptions,
    ) -> std::result::Result<Self, NativeStop> {
        let Layout::Fixed(layout) = &binding.recipe.layout else {
            return Err(NativeStop::Entry("Result needs fixed layout".into()));
        };
        if !options.cred_grants.is_empty() && options.replay.is_some() {
            return Err(NativeStop::Entry(
                "replay takes Cred grants from its tape".into(),
            ));
        }
        if !options.exec_grants.is_empty() && options.replay.is_some() {
            return Err(NativeStop::Entry(
                "replay takes Exec grants from its tape".into(),
            ));
        }
        if options.capture
            && !(matches!(options.backend, Backend::Llvm) && options.codegen.optimized())
        {
            return Err(NativeStop::Entry(
                "a capture build is an optimized LLVM build".into(),
            ));
        }
        if let Some(workers) = options.workers {
            hirsel_config_schema::launch::BUILD_WORKERS
                .check(u64::from(workers))
                .map_err(NativeStop::Entry)?;
            if options.output_kind != hirsel_core_layout::OutputKind::Executable {
                return Err(NativeStop::Entry(
                    "build.workers is unavailable for embedded images".into(),
                ));
            }
        }
        let exec = options
            .exec_grants
            .iter()
            .map(|grant| {
                Ok((
                    grant.request.text(),
                    grant
                        .workdir
                        .as_ref()
                        .map(|path| path.as_os_str().as_bytes().to_vec())
                        .unwrap_or_default(),
                    grant.digest().map_err(NativeStop::Entry)?,
                ))
            })
            .collect::<std::result::Result<_, NativeStop>>()?;
        Ok(Self {
            manifest: None,
            symbol,
            front_reload_stdin: launch_config::front_reload_stdin(&identity, launch, options),
            identity,
            layout,
            exit_offset: binding.exit_offset,
            error_text: binding.error_text.as_ref().map(|show| show.encode()),
            parameters: &launch.parameters,
            launch_digest_unused: launch_digest_unused && cleanup.is_none(),
            closed_image: false,
            release_sites: &[],
            release_debug_sites: &[],
            remarks: &[],
            cleanup,
            root_limit: launch.root_limit,
            stack_reserve: options.stack_reserve,
            workers: options.workers,
            net_rules: &launch.net_rules,
            unix_roots: &launch.unix_roots,
            env_patterns: launch
                .env_patterns
                .as_ref()
                .map(hirsel_core_net::EnvPatterns::text),
            recording: options.recording,
            coverage: options.coverage.is_some(),
            law_timing: options.law_timing,
            capture: options.capture,
            place: false,
            activation: None,
            place_allowance: launch.place_allowance,
            accepts_place_links: launch.accepts_place_links,
            backend: options.backend,
            store_teardown_fn: None,
            reach: None,
            replay: options.replay.as_ref(),
            foreign: vec![],
            opaque_spawns: std::collections::BTreeSet::new(),
            foreign_pins: vec![],
            contained: vec![],
            exec,
            entry_providers: &options.entry_providers,
            sim_providers: options.sim_providers,
            charge_report: options
                .logical_charge_report
                .as_ref()
                .map(|p| p.as_os_str().as_bytes().to_vec()),
        })
    }

    /// Whether the entry takes the launcher's `places` stream (`LaunchPlan::uses_places_stream`).
    pub(super) fn uses_places_stream(&self) -> bool {
        self.accepts_place_links || self.parameters.iter().any(|r| r.uses_places_stream())
    }

    pub(super) fn is_place(&self) -> bool {
        self.place || self.activation.is_some()
    }

    pub fn with_closed_image(mut self, closed_image: bool) -> Self {
        self.closed_image = closed_image;
        self
    }

    /// Whether the startup stub can omit hashing `/proc/self/exe` at launch:
    /// never for Place images (whose serving startup encodes `Metadata::digest`),
    /// and otherwise when either static Core IR reachability proved no launch
    /// digest reader (`launch_digest_unused`) or post-optimization linked objects
    /// of a closed image contain zero references to digest-reading runtime ops.
    pub(super) fn omit_digest(&self, uses: RuntimeUses) -> bool {
        !self.is_place()
            && (self.launch_digest_unused
                || (self.closed_image && self.cleanup.is_none() && uses.no_launch_digest))
    }

    pub(super) fn sim_world(&self) -> bool {
        self.sim_providers.sim_world
    }

    pub(super) fn slot_is_sim_net(
        &self,
        slot: usize,
        kind: hirsel_core_ids::launch::GrantKind,
    ) -> bool {
        kind == hirsel_core_ids::launch::GrantKind::Net
            && (self
                .entry_providers
                .get(slot)
                .is_some_and(|p| p.is_sim_net())
                || self.entry_providers.is_empty() && self.sim_providers.net.is_some())
    }

    pub(super) fn slot_is_sim_fs(
        &self,
        slot: usize,
        kind: hirsel_core_ids::launch::GrantKind,
    ) -> bool {
        kind == hirsel_core_ids::launch::GrantKind::Dir
            && (self
                .entry_providers
                .get(slot)
                .is_some_and(|p| p.is_sim_fs())
                || self.entry_providers.is_empty() && self.sim_providers.fs.is_some())
    }

    pub(crate) fn runs_in_atom_executable(&self) -> bool {
        self.contained.is_empty() && !self.coverage && !self.is_place() && !self.sim_world()
    }

    /// Whether the program runs in a slab host (Gavel CS-3, part 1): nothing it
    /// links is foreign or contained code, its entry maps no coverage file, and it
    /// hosts no Runner launch protocol, whose launcher checks the running
    /// executable against the image it launched.
    pub(crate) fn runs_in_slab(&self) -> bool {
        self.foreign.is_empty()
            && self.contained.is_empty()
            && !self.coverage
            && !self.place
            && self.activation.is_none()
            && !self.sim_world()
    }

    pub fn with_foreign(
        mut self,
        leaves: impl IntoIterator<Item = &'a hirsel_core_ir::release_recipe::ForeignLeaf>,
        archives: Option<&'a crate::foreign_archive::LinkArchives>,
    ) -> Self {
        (self.foreign, self.foreign_pins, self.contained) =
            foreign::Function::collect(leaves, archives);
        self
    }

    /// Marks spawnable helper identities whose unit-local closure reaches native
    /// foreign code so their spawn-table rows carry `SPAWN_OPAQUE` (P6b).
    pub(crate) fn with_opaque_spawns<'b>(
        mut self,
        spawns: impl IntoIterator<Item = &'b hirsel_core_ir::Identity>,
    ) -> Self {
        self.opaque_spawns = spawns
            .into_iter()
            .map(|id| format!("{}$static", id.symbol()).into_bytes())
            .collect();
        self
    }

    /// Marks a program that hosts the Runner launch protocol. A `Place(binding)`
    /// executable's entry activates its registration.
    pub(crate) fn with_place(
        mut self,
        (place, activation): (bool, Option<Activation>),
        options: &NativeOptions,
    ) -> std::result::Result<Self, NativeStop> {
        self.place = place;
        self.activation = activation;
        self.root_limit = options.launch_root(place);
        if place && options.workers.is_some() {
            return Err(NativeStop::Entry(
                "build.workers is unavailable for Places".into(),
            ));
        }
        if let Some(bytes) = options.place_allowance {
            use hirsel_config_schema::launch::{BUILD_ROOT, PLACE_BYTES, check_bounds};
            check_bounds(&[(PLACE_BYTES, bytes), (BUILD_ROOT, self.root_limit)])
                .map_err(NativeStop::Entry)?;
        }
        Ok(self)
    }

    /// The entry defines each tripwire's index word and names the sites to
    /// the reach table at startup.
    pub(crate) fn with_reach(mut self, sites: Option<&hirsel_core_ir::law::Tripwires>) -> Self {
        self.reach = sites.map(|sites| (sites.keys().collect(), sites.symbols().collect()));
        self
    }

    /// Registers `store@1/store/verify_teardown` in `@test` builds when present.
    pub(crate) fn with_store_teardown<'b>(
        mut self,
        enabled: bool,
        defs: impl IntoIterator<Item = &'b hirsel_core_ir::Identity>,
    ) -> Self {
        self.store_teardown_fn = enabled
            .then(|| {
                defs.into_iter()
                    .find(|i| {
                        i.definition.to_string() == hirsel_core_ir::law::STORE_VERIFY_TEARDOWN
                    })
                    .map(|i| i.symbol())
            })
            .flatten();
        self
    }

    pub(crate) fn with_release_sites(
        mut self,
        sites: &'a [hirsel_core_ir::source::ReleaseSite],
        debug_sites: &'a [hirsel_core_ir::source::ReleaseSite],
        remarks: &'a [hirsel_core_ir::source::CodegenRemark],
    ) -> Self {
        self.release_sites = sites;
        self.release_debug_sites = debug_sites;
        self.remarks = remarks;
        self
    }

    pub(crate) fn with_manifest(mut self, manifest: Option<Vec<u8>>) -> Self {
        self.manifest = manifest;
        self
    }

    /// The entry object of the executable. It also defines
    /// `hirsel_code_revision`, the entry's code revision, which a Run tape's
    /// header carries (REPLAY-SPEC v2.3 R10): a rebuild or another engine keeps
    /// it, a changed reachable body changes it. And it defines each `revisions`
    /// row's carrier, the length 32 then the revision's bytes, under its
    /// symbol: these override the empty carriers the units define (PROG-9).
    /// A recording or replay entry also holds `build`, the digest of the
    /// build without its launch policy: a Run tape records it and a replay
    /// whose own differs writes `replay: build differs`.
    #[allow(clippy::too_many_arguments)]
    pub fn emit(
        &self,
        target: &str,
        sources: &SourceMap,
        source_identity: hirsel_core_ids::ContentHash,
        revision: &[u8; 32],
        build: &[u8; 32],
        revisions: &[(String, [u8; 32])],
        (linked_sites, uses, (members, keys)): (bool, RuntimeUses, Inputs<'_>),
    ) -> Result<Vec<u8>> {
        let _timing = crate::meter::law_report::span("codegen");
        let target = Target::from_triple(target)
            .ok_or_else(|| error(format!("{target} is not a Hirsel target")))?;
        let format = target.object_format();
        let mut object = object(target)?;
        let mut unwind = Unwind::new(object.isa()).map_err(error)?;
        let waits = foreign::emit(
            &mut object,
            &mut unwind,
            target.c_abi(),
            &self.foreign,
            &self.contained,
        )?;
        let data = data::write(&mut object, format, self, sources, linked_sites)?;
        let revision_data = data::bytes(
            &mut object,
            Some("hirsel_code_revision"),
            revision.to_vec(),
            8,
        )?;
        for (symbol, revision) in revisions {
            data::carrier(&mut object, symbol, revision)?;
        }
        let build = if self.recording || self.replay.is_some() {
            Some(data::bytes(&mut object, None, build.to_vec(), 8)?)
        } else {
            None
        };
        let descriptors = if self.recording_units(uses.spawns_units) {
            let link = self
                .descriptors(uses.spawns_units, members, keys)
                .map_err(error)?;
            Some((
                data::descriptors(&mut object, &link.names)?,
                data::spawns(&mut object, &link.spawns, &self.opaque_spawns)?,
            ))
        } else {
            None
        };
        let signature = signature(&object, &[I64, I64, I64], Some(I8));
        let entry = object
            .declare_function("__hirsel_entry", Linkage::Local, &signature)
            .map_err(error)?;
        adapter::emit(&mut object, &mut unwind, self, entry, signature, None)?;
        if let Some(manifest) = &self.manifest {
            embed::emit(
                &mut object,
                &mut unwind,
                target,
                self,
                &data,
                entry,
                revision_data,
                manifest,
                waits,
            )?;
        } else {
            let launch = launch_config::emit(&mut object, format, self)?;
            start::emit(
                &mut object,
                &mut unwind,
                target,
                self,
                &data,
                entry,
                waits,
                uses,
                build,
                descriptors,
                launch,
            )?;
        }
        let mut product = object.finish();
        if self.coverage && self.manifest.is_none() {
            // Bounds have literal linker names. ObjectModule would otherwise
            // give them the C symbol prefix on Mach-O.
            for name in hirsel_core_ir::coverage::bounds(format) {
                let id = product
                    .object
                    .symbol_id(name.as_bytes())
                    .expect("coverage bound");
                product.object.symbol_mut(id).name = name.as_bytes().to_vec();
            }
        }
        unwind.write(&mut product, format).map_err(error)?;
        crate::native_debug::detached::add_source_note(&mut product.object, source_identity);
        if self.law_timing || self.recording || self.replay.is_some() || self.place {
            crate::native_debug::detached::add_revision_note(&mut product.object, revision);
        }
        sites::define(&mut product.object, sources)?;
        sites::define_release(&mut product.object, sources, self.release_sites)?;
        product.object.write().map_err(error)
    }
}

impl Plan<'_> {
    /// The fixed host entry ABI around a packed factory with the Serve entry's
    /// checked grant parameters and result layout.
    pub(crate) fn emit_place_entries(
        &self,
        target: Target,
        install: &Plan<'_>,
        prepare: &Plan<'_>,
        preflight: &str,
    ) -> Result<Vec<u8>> {
        let mut object = object(target)?;
        let mut unwind = Unwind::new(object.isa()).map_err(error)?;
        for (symbol, plan) in [
            (hirsel_mod::SERVING_FACTORY, self),
            (hirsel_mod::CLASS_INSTALL, install),
            (hirsel_mod::PREPARE, prepare),
        ] {
            let signature = signature(&object, &[I64, I64, I64], Some(I8));
            let entry = object
                .declare_function(symbol, Linkage::Export, &signature)
                .map_err(error)?;
            adapter::emit(
                &mut object,
                &mut unwind,
                plan,
                entry,
                signature,
                (symbol == hirsel_mod::PREPARE).then_some(preflight),
            )?;
        }
        let mut product = object.finish();
        unwind
            .write(&mut product, target.object_format())
            .map_err(error)?;
        product.object.write().map_err(error)
    }

    /// The entry function's symbol.
    pub(crate) fn symbol(&self) -> &str {
        &self.symbol
    }

    pub(crate) fn identity(&self) -> &str {
        &self.identity
    }

    /// The digest of the entry's lowered signature: its result's layout, where an
    /// `Exit` status sits in it, and its provider parameters.
    pub(crate) fn signature(&self) -> std::io::Result<hirsel_core_ids::ContentHash> {
        let parameters: Vec<_> = self
            .parameters
            .iter()
            .map(|p| (p.kind() as u8, p.index, p.name.as_str()))
            .collect();
        crate::native::key(
            "hirsel.mod-entry-signature.v1",
            &(self.layout, self.exit_offset, parameters),
        )
    }

    /// What a `.hirsel-mod` link takes in place of an entry object: the site words'
    /// absolute symbols and each `revisions` row's carrier, as [`Plan::emit`] defines
    /// them, and no launch code.
    pub(crate) fn emit_module_support(
        &self,
        target: Target,
        sources: &SourceMap,
        revisions: &[(String, [u8; 32])],
    ) -> Result<Vec<u8>> {
        emit_module_support_with_sites(target, sources, self.release_sites, revisions)
    }
}

pub(crate) fn emit_module_support_with_sites(
    target: Target,
    sources: &SourceMap,
    release_sites: &[hirsel_core_ir::source::ReleaseSite],
    revisions: &[(String, [u8; 32])],
) -> Result<Vec<u8>> {
    emit_support(target, sources, release_sites, revisions, None)
}

/// A Place link's revision carriers alone: one fixed-width row per symbol of
/// `revisions`. No source enters it, so a source edit changes only the rows
/// of the revisions it moves.
pub(crate) fn emit_revision_carriers(
    target: Target,
    revisions: &[(String, [u8; 32])],
) -> Result<Vec<u8>> {
    let mut object = object(target)?;
    for (symbol, revision) in revisions {
        data::carrier(&mut object, symbol, revision)?;
    }
    object.finish().object.write().map_err(error)
}

pub(crate) fn emit_store_retain_support(
    target: Target,
    sources: &SourceMap,
    revisions: &[(String, [u8; 32])],
    layout: crate::store_retain::layout::Layout,
) -> Result<Vec<u8>> {
    emit_support(target, sources, &[], revisions, Some(layout))
}

fn emit_support(
    target: Target,
    sources: &SourceMap,
    release_sites: &[hirsel_core_ir::source::ReleaseSite],
    revisions: &[(String, [u8; 32])],
    retain_layout: Option<crate::store_retain::layout::Layout>,
) -> Result<Vec<u8>> {
    let mut object = object(target)?;
    if let Some(layout) = retain_layout {
        data::bytes(
            &mut object,
            Some("hirsel_store_retain_layout"),
            layout
                .words()
                .into_iter()
                .flat_map(u64::to_le_bytes)
                .collect(),
            8,
        )?;
    }
    for (symbol, revision) in revisions {
        data::carrier(&mut object, symbol, revision)?;
    }
    let mut product = object.finish();
    sites::define(&mut product.object, sources)?;
    sites::define_release(&mut product.object, sources, release_sites)?;
    product.object.write().map_err(error)
}

fn object(target: Target) -> Result<ObjectModule> {
    let page = target.page_log2().to_string();
    let mut flags = settings::builder();
    for (name, value) in [
        ("is_pic", "true"),
        (
            "enable_verifier",
            if cfg!(any(debug_assertions, test)) {
                "true"
            } else {
                "false"
            },
        ),
        ("opt_level", "none"),
        ("regalloc_algorithm", "single_pass"),
        ("enable_probestack", "true"),
        ("probestack_strategy", "inline"),
        ("probestack_size_log2", page.as_str()),
    ] {
        flags.set(name, value).map_err(error)?;
    }
    // The launcher must reach the CPU check even on a pre-v2 x86-64 host.
    let isa = cranelift_codegen::isa::lookup_by_name(target.cranelift_triple())
        .map_err(error)?
        .finish(settings::Flags::new(flags))
        .map_err(error)?;
    let mut builder = ObjectBuilder::new(
        isa,
        b"hirsel-link".to_vec(),
        cranelift_module::default_libcall_names(),
    )
    .map_err(error)?;
    // A revision carrier is live only through a surviving reference.
    builder.per_data_object_section(true);
    Ok(ObjectModule::new(builder))
}

fn signature(
    object: &ObjectModule,
    parameters: &[ir::Type],
    result: Option<ir::Type>,
) -> ir::Signature {
    let mut signature = object.make_signature();
    signature
        .params
        .extend(parameters.iter().map(|&ty| ir::AbiParam::new(ty)));
    signature.returns.extend(result.map(ir::AbiParam::new));
    signature
}

#[cfg(test)]
#[path = "native_entry/omit_digest_tests.rs"]
mod omit_digest_tests;
