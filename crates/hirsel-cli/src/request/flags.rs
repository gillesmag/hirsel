//! Decode native and checking arguments before opening inputs or running a tool.
use super::launch::ReplayView;
use hirsel_cli_args::{CompilerOption as Opt, ReplayExport};
use hirsel_core_driver::Backend;
use hirsel_core_driver::installation::Flavour;
use hirsel_core_ids::{ContentHash, launch::TestSweep};
use hirsel_core_layout::OutputKind;
use hirsel_test_runner::test_run::Engine;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Default)]
pub(super) struct CompilerFlags {
    pub(super) compiler_args: Vec<String>,
    pub(super) libraries: Option<PathBuf>,
    pub(super) store: Option<PathBuf>,
    pub(super) manifest: Option<PathBuf>,
    pub(super) metrics: Option<PathBuf>,
    pub(super) profile_front: bool,
    pub(super) image_path: Option<PathBuf>,
    pub(super) install_root: Option<PathBuf>,
    pub(super) exec_helper: Option<PathBuf>,
    pub(super) link_kit: Option<PathBuf>,
    pub(super) consumer_llvm: Option<PathBuf>,
    pub(super) core_product: Option<PathBuf>,
    pub(super) source_core: bool,
    pub(super) source_std: bool,
    pub(super) product_name: Option<String>,
    pub(super) entry: Option<String>,
    pub(super) recipe_root: Option<ContentHash>,
    pub(super) code_store: Option<PathBuf>,
    pub(super) release_manifest: Option<PathBuf>,
    pub(super) n_place: Option<u64>,
    pub(super) place_timeout: Duration,
    pub(super) test_fixtures: std::collections::BTreeMap<String, String>,
    pub(super) test_filter: Vec<String>,
    pub(super) test_exact: Vec<String>,
    pub(super) test_jobs: Option<std::num::NonZeroUsize>,
    pub(super) test_timeout: Option<Duration>,
    pub(super) test_sim: bool,
    pub(super) corpus_path: Option<PathBuf>,
    pub(super) test_seeds: Option<u64>,
    pub(super) test_seed: Option<u64>,
    pub(super) backend: Option<Backend>,
    pub(super) release: bool,
    pub(super) debug_lines: Option<bool>,
    pub(super) no_debug_bundle: bool,
    pub(super) runtime: Option<PathBuf>,
    pub(super) explicit_runtime: bool,
    pub(super) explicit_target: bool,
    pub(super) logical_charge_report: Option<PathBuf>,
    pub(super) output_path: Option<PathBuf>,
    pub(super) root_limit: Option<u64>,
    pub(super) schema_limits: Option<hirsel_data::SchemaLimits>,
    pub(super) stack_reserve: Option<u64>,
    pub(super) workers: Option<u32>,
    pub(super) instance_limit: usize,
    pub(super) emulator: Option<PathBuf>,
    pub(super) sysroot: Option<PathBuf>,
    pub(super) target: String,
    pub(super) cc: Option<PathBuf>,
    pub(super) recording_build: Option<bool>,
    pub(super) additional_runtimes: BTreeMap<Flavour, PathBuf>,
    pub(super) record_path: Option<String>,
    pub(super) replay_view: ReplayView,
    pub(super) replay_tape: Option<String>,
    pub(super) test_replay: bool,
    pub(super) test_laws: bool,
    pub(super) test_rerun: bool,
    pub(super) test_schedule: super::test_command::Schedule,
    pub(super) test_explain: bool,
    pub(super) test_since: Option<String>,
    pub(super) test_cache: super::test_command::PassStore,
    pub(super) coverage: hirsel_test_runner::test_run::Flags,
    pub(super) seed_base: Option<u64>,
    pub(super) expect_verdict: Option<String>,
    pub(super) diagnose: bool,
    pub(super) grants: hirsel_pkg::package_dir::Grants,
    pub(super) json: bool,
}

impl CompilerFlags {
    pub(super) fn read(
        mut options: Vec<Opt>,
        command: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        use crate::launch_settings as settings;
        let mut settings = settings::Assignments::default();
        let mut flags = Self {
            place_timeout: Duration::from_millis(settings::PLACE_TIMEOUT_MS),
            instance_limit: hirsel_core_driver::native::DEFAULT_INSTANCE_LIMIT,
            target: hirsel_core_driver::host::HOST_TARGET.triple().to_owned(),
            ..Self::default()
        };
        flags.replay_view.output = ReplayExport::take(&mut options)?;
        let mut replay_telemetry = false;
        for option in options {
            match option {
                Opt::Emit(_) => unreachable!("request validates and removes --emit"),
                Opt::Json => flags.json = true,
                Opt::Recipe(value) => {
                    flags.recipe_root = Some(hirsel_core_driver::native::recipe_build::parse_root(
                        &value,
                    )?)
                }
                Opt::CodeStore(value) => flags.code_store = Some(PathBuf::from(value)),
                Opt::ReleaseManifest(value) => flags.release_manifest = Some(PathBuf::from(value)),
                Opt::SettingsFile(path) => {
                    let path = std::fs::canonicalize(path)?;
                    flags
                        .compiler_args
                        .push(format!("--hirsel-compiler-settings={}", path.display()));
                }
                Opt::Setting(value)
                    if command == "run"
                        && (value.starts_with("host.registry.check.")
                            || value.starts_with("host.compiler.workers=")
                            || value.starts_with("host.compiler.queue=")) =>
                {
                    flags
                        .compiler_args
                        .push(format!("--hirsel-compiler-set={value}"));
                }
                Opt::Setting(value) => settings.insert(&value)?,
                Opt::EmbedRuntime(value) => {
                    flags
                        .additional_runtimes
                        .insert(Flavour::EMBEDDED, PathBuf::from(value));
                }
                Opt::ExecHelper(value) => flags.exec_helper = Some(PathBuf::from(value)),
                Opt::RecordingRuntime(value) => {
                    flags
                        .additional_runtimes
                        .insert(Flavour::RECORDING, PathBuf::from(value));
                }
                Opt::ProfRuntime(value) => {
                    flags
                        .additional_runtimes
                        .insert(Flavour::PROF, PathBuf::from(value));
                }
                Opt::ProfRecordingRuntime(value) => {
                    flags
                        .additional_runtimes
                        .insert(Flavour::PROF_RECORDING, PathBuf::from(value));
                }
                Opt::ObservedRuntime(value) => {
                    flags
                        .additional_runtimes
                        .insert(Flavour::OBSERVED, PathBuf::from(value));
                }
                Opt::ObservedRecordingRuntime(value) => {
                    flags
                        .additional_runtimes
                        .insert(Flavour::OBSERVED_RECORDING, PathBuf::from(value));
                }
                Opt::Record(value) => flags.record_path = Some(value),
                Opt::Candidate(_) => return Err("--candidate requires tape replay FILE".into()),
                Opt::ReplayOutputs(_)
                | Opt::ReplayOutputsMaxBytes(_)
                | Opt::ReplayOutputsMaxFiles(_) => {
                    unreachable!("export options were extracted")
                }
                Opt::ReplayTelemetry => replay_telemetry = true,
                Opt::Tape(value) => flags.replay_tape = Some(value),
                Opt::ReplayUnit(_) => {
                    return Err("replay --unit needs --state DIR with --tape".into());
                }
                Opt::Replay => flags.test_replay = true,
                Opt::Laws => flags.test_laws = true,
                Opt::TestDebug => flags.test_schedule.debug = true,
                Opt::Rerun => flags.test_rerun = true,
                Opt::TestFailed => flags.test_schedule.failed = true,
                Opt::FailFast => flags.test_schedule.fail_fast = true,
                Opt::FailEach(mode) => {
                    flags.test_schedule.test_sweep = Some(match mode.as_str() {
                        "admission" => TestSweep::Admission,
                        "io" => TestSweep::Io,
                        _ => return Err("test: --fail-each expects admission or io".into()),
                    });
                }
                Opt::ListTests => flags.test_schedule.list = true,
                Opt::TestOutputs(value) => flags.test_schedule.outputs = Some(PathBuf::from(value)),
                Opt::LinkOnly => {}
                Opt::CheckAgainst(_) => {}
                Opt::ExplainTests => flags.test_explain = true,
                Opt::TestSince(value) => flags.test_since = Some(value),
                Opt::TestCache(value) => flags.test_cache.dir = Some(PathBuf::from(value)),
                Opt::NoCacheWrite => flags.test_cache.no_write = true,
                Opt::Coverage => flags.coverage.on = true,
                Opt::CoverageOut(value) => flags.coverage.out = Some(PathBuf::from(value)),
                Opt::CoverageBase(value) => flags.coverage.base = Some(PathBuf::from(value)),
                Opt::CoverageTargets(value) => flags.coverage.targets = Some(PathBuf::from(value)),
                Opt::CoverageRuns => flags.coverage.runs = true,
                Opt::SeedBase(value) => {
                    flags.seed_base = Some(
                        value
                            .parse::<u64>()
                            .map_err(|_| "--seed-base expects a u64")?,
                    );
                }
                Opt::Sim => flags.test_sim = true,
                Opt::PropertyCorpus(value) => flags.corpus_path = Some(PathBuf::from(value)),
                Opt::SimSeeds(value) => {
                    flags.test_seeds = Some(
                        value
                            .parse::<std::num::NonZeroU64>()
                            .map_err(|_| "--seeds expects a positive count")?
                            .get(),
                    );
                }
                Opt::SimSeed(value) => {
                    flags.test_seed =
                        Some(value.parse::<u64>().map_err(|_| "--seed expects a u64")?);
                }
                Opt::ExpectVerdict(value) => flags.expect_verdict = Some(value),
                Opt::Diagnose => flags.diagnose = true,
                Opt::Install(value) => flags.install_root = Some(PathBuf::from(value)),
                Opt::LinkKit(value) => flags.link_kit = Some(PathBuf::from(value)),
                Opt::ConsumerLlvm(value) => flags.consumer_llvm = Some(PathBuf::from(value)),
                Opt::SourceCore => flags.source_core = true,
                Opt::SourceStd => flags.source_std = true,
                Opt::Name(value) => flags.product_name = Some(value),
                Opt::CoreProduct(value) => flags.core_product = Some(PathBuf::from(value)),
                Opt::Dir(value) => {
                    let slot = hirsel_core_ids::launch::dir_slot(&value)?;
                    flags.grants.directories.push(slot);
                }
                Opt::Grant(value) => flags.grants.grant(&value)?,
                Opt::TestFixture(value) => {
                    let (name, path) =
                        value.split_once('=').ok_or("--fixture requires NAME=DIR")?;
                    if name.is_empty()
                        || matches!(name, "." | "..")
                        || name.contains(['/', '\\', '\0'])
                    {
                        return Err("test fixture name must be one path component".into());
                    }
                    if path.is_empty() {
                        return Err("--fixture requires NAME=DIR".into());
                    }
                    let directory = std::fs::canonicalize(path)?;
                    if !directory.is_dir() {
                        return Err(
                            format!("test fixture {name}: {path} is not a directory").into()
                        );
                    }
                    let slot = hirsel_core_ids::launch::read_only_dir_slot(
                        directory.to_str().ok_or("fixture path is not UTF-8")?,
                    )?;
                    if flags.test_fixtures.insert(name.to_owned(), slot).is_some() {
                        return Err(format!("duplicate test fixture {name}").into());
                    }
                }
                Opt::Filter(value) => flags.test_filter.push(value),
                Opt::TestExact(value) => flags.test_exact.push(value),
                Opt::TestJobs(value) => {
                    flags.test_jobs = Some(
                        value
                            .parse()
                            .map_err(|_| "-j expects a positive job count")?,
                    );
                }
                Opt::TestTimeout(value) => {
                    let seconds: u64 = value.parse()?;
                    if seconds == 0 {
                        return Err("test timeout must be positive".into());
                    }
                    flags.test_timeout = Some(std::time::Duration::from_secs(seconds));
                }
                Opt::Release => flags.release = true,
                Opt::NoDebugBundle => flags.no_debug_bundle = true,
                Opt::DebugLines(value) => {
                    flags.debug_lines = Some(match value.as_str() {
                        "on" => true,
                        "off" => false,
                        _ => return Err("--debug-lines expects on or off".into()),
                    })
                }
                Opt::Backend(value) => flags.backend = Some(value.parse::<Backend>()?),
                Opt::TestBackend(value) => {
                    let engines = Engine::list(&value)?;
                    flags.backend = engines.iter().find_map(|engine| match engine {
                        Engine::Native(backend) => Some(*backend),
                        Engine::Eval => None,
                    });
                    flags.test_schedule.engines = engines;
                }
                Opt::Runtime(value) => {
                    flags.explicit_runtime = true;
                    flags.runtime = Some(PathBuf::from(value));
                }
                Opt::LogicalChargeReport(value) => {
                    flags.logical_charge_report = Some(PathBuf::from(value));
                }
                Opt::Cc(value) => flags.cc = Some(PathBuf::from(value)),
                Opt::Target(value) => {
                    flags.explicit_target = true;
                    flags.target = value;
                }
                Opt::Emulator(value) => flags.emulator = Some(PathBuf::from(value)),
                Opt::Sysroot(value) => flags.sysroot = Some(PathBuf::from(value)),
                Opt::Output(value) => flags.output_path = Some(PathBuf::from(value)),
                Opt::Entry(value) if command == "test" => flags.test_exact.push(value),
                Opt::Entry(value) => flags.entry = Some(value),
                Opt::Libraries(value) => flags.libraries = Some(PathBuf::from(value)),
                Opt::Store(value) => flags.store = Some(PathBuf::from(value)),
                Opt::Inputs(value) => flags.manifest = Some(PathBuf::from(value)),
                Opt::Metrics(value) => flags.metrics = Some(PathBuf::from(value)),
                Opt::ProfileFront => flags.profile_front = true,
                Opt::Image(value) => flags.image_path = Some(PathBuf::from(value)),
                Opt::ComputeState(_) => {
                    return Err("--state requires --target wasm32-unknown-unknown".into());
                }
                Opt::DebugOut(_)
                | Opt::Dependents(_)
                | Opt::FixMaybe
                | Opt::FixPlaceholder
                | Opt::FleetHosts(_)
                | Opt::FleetPartitions(_)
                | Opt::FleetPlacement
                | Opt::FleetPlaces(_)
                | Opt::FleetRounds(_)
                | Opt::FleetScript(_)
                | Opt::ForeignAbi(_)
                | Opt::ForeignHeader(_)
                | Opt::Frozen
                | Opt::HostState(_)
                | Opt::InspectCore
                | Opt::InspectFilter(_)
                | Opt::InspectLibrary
                | Opt::InspectModule(_)
                | Opt::InspectStd
                | Opt::Interface
                | Opt::Locked
                | Opt::Offline
                | Opt::PackageStore(_)
                | Opt::ProfKernel
                | Opt::ProfMem(_)
                | Opt::ProfOut(_)
                | Opt::ProfPmu(_)
                | Opt::ProfTasks
                | Opt::ReplayAt(_)
                | Opt::ReplayEntry(_)
                | Opt::ReplayRelease(_)
                | Opt::ReplayCandidate(_)
                | Opt::ShowSettings
                | Opt::Transitive
                | Opt::Unused
                | Opt::TestRemote(_)
                | Opt::Workspace => unreachable!("CLI early command option"),
            }
        }
        if flags.consumer_llvm.is_some()
            && (!flags.explicit_target
                || flags.store.is_none()
                || flags.image_path.is_some()
                || flags.install_root.is_some())
        {
            return Err(
                "--consumer-llvm requires --target and --store, without --image or --install"
                    .into(),
            );
        }
        if command == "test" {
            use hirsel_core_ids::launch::{read_only_dir_path, read_only_dir_slot, xdg_slot};
            for slot in &mut flags.grants.directories {
                let read_only = read_only_dir_path(slot);
                if read_only.is_none() && xdg_slot(slot.as_bytes()).is_some() {
                    continue;
                }
                let path = std::path::absolute(read_only.unwrap_or(slot))?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| "directory path is not UTF-8")?;
                *slot = if read_only.is_some() {
                    read_only_dir_slot(&path)?
                } else {
                    path
                };
            }
        }
        if flags.test_since.is_some() && !flags.test_explain {
            return Err("test: --since requires --explain".into());
        }
        if command == "test" {
            flags.test_schedule.tape = flags.replay_tape.take().map(PathBuf::from);
            if flags.test_schedule.tape.is_some() && !flags.test_replay {
                return Err("test: --tape requires --replay".into());
            }
            // A kept tape replays the run of one seed; a recording replay records unseeded.
            let seeded = flags.test_seed.is_some() && flags.test_schedule.tape.is_some();
            if flags.test_replay && (flags.test_sim || flags.test_seed.is_some()) && !seeded {
                return Err("choose one of --sim and --replay".into());
            }
        }
        if flags.test_schedule.debug && (flags.test_replay || flags.corpus_path.is_some()) {
            return Err("test: --debug refuses --replay and --property-corpus".into());
        }
        if !flags.test_filter.is_empty() && !flags.test_exact.is_empty() {
            return Err("test: --filter and --exact cannot be combined".into());
        }
        if flags.expect_verdict.is_some() && !flags.test_replay {
            return Err("--expect-verdict requires --replay".into());
        }
        if flags.corpus_path.is_some() && (flags.test_replay || flags.test_seeds.is_some()) {
            return Err(
                "--property-corpus requires ordinary tests or a single simulation seed".into(),
            );
        }
        if flags.test_schedule.failed {
            let conflict = [
                (!flags.test_filter.is_empty(), "--filter"),
                (!flags.test_exact.is_empty(), "--exact"),
                (flags.test_sim, "--sim"),
                (flags.test_seed.is_some(), "--seed"),
                (flags.test_seeds.is_some(), "--seeds"),
                (flags.seed_base.is_some(), "--seed-base"),
                (flags.test_explain, "--explain"),
            ]
            .into_iter()
            .find_map(|(given, flag)| given.then_some(flag));
            if let Some(flag) = conflict {
                return Err(format!("test: --failed cannot be combined with {flag}").into());
            }
        }
        if flags.test_explain && (flags.test_schedule.list || flags.test_schedule.fail_fast) {
            return Err("test: --explain cannot take --list or --fail-fast".into());
        }
        if let Some(sweep) = flags.test_schedule.test_sweep {
            let conflict = [
                (flags.test_replay, "--replay"),
                (flags.test_schedule.debug, "--debug"),
                (flags.test_laws, "--laws"),
                (flags.coverage.on(), "--coverage"),
                (flags.corpus_path.is_some(), "--property-corpus"),
                (flags.test_explain, "--explain"),
                (flags.test_schedule.list, "--list"),
                (flags.release, "--release"),
                (
                    flags.test_schedule.engines.contains(&Engine::Eval),
                    "--backend eval",
                ),
                (
                    flags.logical_charge_report.is_some(),
                    "--logical-charge-report",
                ),
            ]
            .into_iter()
            .find_map(|(given, flag)| given.then_some(flag));
            if let Some(flag) = conflict {
                return Err(
                    format!("test: --fail-each {} cannot take {flag}", sweep.name()).into(),
                );
            }
        }
        flags.refuse_for_engines()?;
        if matches!(command, "check" | "build" | "run") {
            let nodes = settings.number(settings::SCHEMA_NODES)?;
            let depth = settings.number(settings::SCHEMA_DEPTH)?;
            if nodes.is_some() || depth.is_some() {
                if flags.recipe_root.is_some() {
                    return Err("host.data settings require source declarations".into());
                }
                flags.schema_limits = Some(hirsel_data::SchemaLimits::new(
                    nodes.unwrap_or(hirsel_data::SchemaLimits::MAX_NODES),
                    depth.unwrap_or(hirsel_data::SchemaLimits::MAX_DEPTH),
                )?);
            }
        }
        flags.root_limit = settings.number(if command == "test" {
            settings::TEST_ROOT
        } else {
            settings::BUILD_ROOT
        })?;
        let native = matches!(command, "build" | "run" | "tape replay" | "test");
        if native {
            flags.workers = settings
                .number(settings::BUILD_WORKERS)?
                .map(|workers| workers as u32);
        }
        let eval_only = flags.test_schedule.engines == [Engine::Eval];
        if (native || command == "debug bundle") && !eval_only && flags.recipe_root.is_none() {
            flags.instance_limit = settings::native_instance_limit(&mut settings)?;
        }
        if matches!(command, "build" | "run") {
            flags.n_place = settings.number(settings::PLACE_BYTES)?;
            flags.stack_reserve = settings
                .number(settings::STACK_RESERVE)?
                .map(|bytes| stack_reserve(bytes, &flags.target, flags.recipe_root.is_some()))
                .transpose()?;
            if command == "build"
                && let Some(ms) = settings.number(settings::PLACE_TIMEOUT)?
            {
                flags.place_timeout = settings::duration(settings::PLACE_TIMEOUT, ms)?;
            }
            flags.recording_build = settings.recording()?;
        }
        if replay_telemetry {
            flags.replay_view.telemetry = flags.replay_tape.as_deref().map(PathBuf::from);
        }
        settings.finish()?;
        Ok(flags)
    }
}

impl CompilerFlags {
    /// Modes whose record, replay or report is one engine's: refused when a run
    /// names several engines, or the evaluator, which runs in this process.
    fn refuse_for_engines(&self) -> Result<(), String> {
        let engines = &self.test_schedule.engines;
        let several = engines.len() > 1;
        let eval = engines.contains(&Engine::Eval);
        if !several && !eval {
            return Ok(());
        }
        let conflict = [
            (self.test_replay, "--replay"),
            (self.test_schedule.debug, "--debug"),
            (self.test_laws, "--laws"),
            (self.coverage.on(), "--coverage"),
            (self.corpus_path.is_some(), "--property-corpus"),
            (self.test_explain, "--explain"),
            (self.emulator.is_some(), "--emulator"),
            (eval && self.test_sim, "--sim"),
            (eval && self.test_seeds.is_some(), "--seeds"),
            (eval && self.test_seed.is_some(), "--seed"),
        ]
        .into_iter()
        .find_map(|(given, flag)| given.then_some(flag));
        match conflict {
            Some(flag) if eval => Err(format!("test: --backend eval cannot take {flag}")),
            Some(flag) => Err(format!("test: several engines cannot take {flag}")),
            None => Ok(()),
        }
    }
}

/// `build.stack.reserve_bytes` for the target: whole target pages above FAIL-17's floor.
/// A request's remote cache settings: under `--no-cache-write` without the
/// signing key, so a run that writes no cache uploads nothing either.
pub(super) fn remote_cache(
    cache: Option<hirsel_config_schema::user_v1::Remote>,
    options: &[Opt],
) -> Option<hirsel_config_schema::user_v1::Remote> {
    let unsigned = options.contains(&Opt::NoCacheWrite);
    cache.map(|cache| hirsel_config_schema::user_v1::Remote {
        signing_key: cache.signing_key.filter(|_| !unsigned),
        write_auth: cache.write_auth.filter(|_| !unsigned),
        ..cache
    })
}

pub(super) fn remote_session(
    transport: &hirsel_pkg::package_store::Transport,
    cache: Option<hirsel_config_schema::user_v1::Remote>,
    options: &[Opt],
    settings: hirsel_config_schema::launch::Assignments,
    compiler: hirsel_core_ids::CompilerIdentity,
) -> Result<
    (
        Option<std::sync::Arc<hirsel_core_driver::remote::Remote>>,
        std::sync::Arc<std::collections::BTreeMap<String, u64>>,
    ),
    String,
> {
    let no_write = options.contains(&Opt::NoCacheWrite);
    let cache = remote_cache(cache, options);
    let epochs = std::sync::Arc::new(hirsel_core_driver::remote::verdict_epochs(cache.as_ref())?);
    let store = options.iter().find_map(|opt| match opt {
        Opt::Store(path) => Some(std::path::Path::new(path)),
        _ => None,
    });
    let remote = hirsel_core_driver::remote::for_request(
        transport, cache, settings, compiler, store,
    )?
    .map(|remote| match no_write {
        true => std::sync::Arc::new(remote.without_cache_writes()),
        false => remote,
    });
    Ok((remote, epochs))
}

pub(super) fn bind_native_request(
    options: &mut hirsel_core_driver::NativeOptions,
    remote: &Option<std::sync::Arc<hirsel_core_driver::remote::Remote>>,
    verdict_epochs: &std::collections::BTreeMap<String, u64>,
    instance_limit: usize,
) {
    options.remote = remote.clone();
    options.verdict_epochs = verdict_epochs.clone();
    options.instance_limit = instance_limit;
}

fn stack_reserve(bytes: u64, target: &str, recipe: bool) -> Result<u64, String> {
    if recipe {
        return Err("--recipe supplies source, target, limits and grants".into());
    }
    let page = crate::toolchain::native_target(target)?.page_log2();
    crate::launch_settings::stack_reserve(Some(bytes), 1 << page)
}

/// Settings a recipe or static library cannot carry.
pub(super) fn refuse_for_recipes(
    emit_recipe: bool,
    output_kind: OutputKind,
    recording_build: Option<bool>,
    stack_reserve: Option<u64>,
) -> Result<(), String> {
    if recording_build == Some(true) && (emit_recipe || output_kind == OutputKind::StaticLibrary) {
        return Err("build.recording is unavailable for recipes and static libraries".into());
    }
    if emit_recipe && stack_reserve.is_some() {
        return Err("build.stack.reserve_bytes is unavailable for recipes".into());
    }
    Ok(())
}

/// `build.workers` from the flags or the workspace app's launch settings, for
/// the commands that start a unit pool. Other products refuse explicit settings.
pub(super) fn workers(
    command: &str,
    app: &Option<hirsel_pkg::package_dir::PackageDir>,
    workers: Option<u32>,
    emit_recipe: bool,
    output_kind: OutputKind,
) -> Result<Option<u32>, String> {
    use crate::launch_settings as settings;
    if emit_recipe || output_kind != OutputKind::Executable {
        return match workers {
            None => Ok(None),
            Some(_) if emit_recipe => Err("build.workers is unavailable for recipes".into()),
            Some(_) => Err("build.workers is unavailable for embedded images".into()),
        };
    }
    match app {
        Some(app) if matches!(command, "build" | "run" | "tape replay" | "test") => {
            settings::merge(settings::BUILD_WORKERS.key, workers, app.launch.workers)
        }
        _ => Ok(workers),
    }
}

/// The recipe's backend, refusing a `--backend` that differs from it.
pub(super) fn recipe_backend(
    recipe: hirsel_core_ir::release_recipe::Backend,
    flag: Option<Backend>,
) -> Result<Backend, String> {
    use hirsel_core_ir::release_recipe::Backend as RecipeBackend;
    let backend = match recipe {
        RecipeBackend::Cranelift => Backend::Cranelift,
        RecipeBackend::Llvm => Backend::Llvm,
    };
    if flag.is_some_and(|flag| flag != backend) {
        return Err("--backend differs from the recipe".into());
    }
    Ok(backend)
}

pub(super) fn foreign_arguments(
    request: &mut hirsel_cli_args::Request<Opt>,
    file: Option<&hirsel_config_schema::user_v1::ForeignSettings>,
) -> Result<(), String> {
    use crate::launch_settings::{Assignments, merge};
    use hirsel_core_ids::foreign_settings::{HELPER_STACK, WASM_STACK, WIDTH};
    let mut assignments = Assignments::default();
    for option in request.options.extract_if(
        ..,
        |o| matches!(o, Opt::Setting(s) if s.starts_with("host.foreign.")),
    ) {
        if let Opt::Setting(s) = option {
            assignments.insert(&s)?;
        }
    }
    let mut prefix = Vec::new();
    for (field, file) in [
        (WIDTH, file.and_then(|s| s.helper_width)),
        (HELPER_STACK, file.and_then(|s| s.helper_stack)),
        (WASM_STACK, file.and_then(|s| s.wasm_stack)),
    ] {
        let cli = assignments
            .take(field.key)
            .map(|s| {
                s.parse::<u64>()
                    .map_err(|_| format!("{} requires a u64", field.key))
            })
            .transpose()?;
        if let Some(n) = merge(field.key, cli, file)? {
            prefix.push(format!("--hirsel-set={}={}", field.key, field.check(n)?));
        }
    }
    assignments.finish()?;
    request.arguments.splice(..0, prefix);
    Ok(())
}

pub(super) fn tape_path(path: String) -> Result<String, Box<dyn std::error::Error>> {
    if std::path::Path::new(&path).is_absolute() {
        return Ok(path);
    }
    std::env::current_dir()?
        .join(path)
        .into_os_string()
        .into_string()
        .map_err(|_| "tape path is not UTF-8".into())
}

pub(super) fn replay_plan(
    tape: Option<String>,
    diagnose: bool,
    grants: &hirsel_pkg::package_dir::Grants,
    args: &[String],
) -> Result<hirsel_core_driver::ReplayPlan, Box<dyn std::error::Error>> {
    if !grants.is_empty() {
        return Err("replay takes no host grants".into());
    }
    let path = tape_path(tape.ok_or("replay requires --tape TAPE")?)?;
    if !args.is_empty() {
        return Err("replay takes its arguments from the tape".into());
    }
    Ok(hirsel_core_driver::ReplayPlan { path, diagnose })
}

pub(super) fn run_grants(
    command: &str,
    grants: &hirsel_pkg::package_dir::Grants,
    compiler_args: Vec<String>,
    run_args: &mut Vec<String>,
) -> Result<(), String> {
    if command == "run" {
        run_args.splice(
            ..0,
            grants
                .exec
                .iter()
                .map(hirsel_pkg::exec_binding::ExecBinding::argument),
        );
    }
    if !compiler_args.is_empty() {
        if grants.mask() & hirsel_core_ids::launch::GrantKind::Compiler.bit() == 0 {
            return Err("compiler settings require an existing Compiler grant".into());
        }
        run_args.splice(..0, compiler_args);
    }
    Ok(())
}

pub(super) fn runner(
    emulator: Option<PathBuf>,
    sysroot: Option<PathBuf>,
    target: &str,
    profiling: bool,
) -> Result<hirsel_test_runner::test_run::Runner, Box<dyn std::error::Error>> {
    if profiling && (emulator.is_some() || sysroot.is_some()) {
        return Err("profiling requires a native executable and cannot use an emulator".into());
    }
    Ok(match (emulator, sysroot) {
        (None, None) => hirsel_test_runner::test_run::Runner::Native,
        (Some(emulator), Some(sysroot)) => {
            hirsel_test_runner::test_run::Runner::qemu(&emulator, &sysroot, target)?
        }
        _ => return Err("--emulator and --sysroot must be supplied together".into()),
    })
}

pub(super) fn package_launch<'a>(
    command: &str,
    check_sizing: bool,
    app: Option<&'a hirsel_pkg::package_dir::PackageDir>,
    (root_limit, n_place, recording): (&mut Option<u64>, &mut Option<u64>, &mut Option<bool>),
) -> Result<
    (
        Option<hirsel_core_ids::DefPath>,
        Option<&'a std::path::Path>,
    ),
    String,
> {
    use crate::launch_settings as settings;
    let Some(app) = app else {
        return Ok((None, None));
    };
    let root_manifest = root_limit_manifest(*root_limit, app);
    let build = matches!(command, "build" | "run");
    let sizing_check = command == "check" && check_sizing && app.launch.sizing.is_some();
    if build || sizing_check {
        *root_limit =
            settings::merge(settings::BUILD_ROOT.key, *root_limit, app.launch.root_limit)?;
    }
    if build {
        *n_place = settings::merge(settings::PLACE_BYTES.key, *n_place, app.launch.n_place)?;
        *recording = settings::merge(settings::RECORDING, *recording, app.launch.recording)?;
    }
    let sizing = (build || sizing_check)
        .then(|| app.launch.sizing.clone())
        .flatten();
    Ok((sizing, root_manifest))
}

fn root_limit_manifest(
    explicit: Option<u64>,
    package: &hirsel_pkg::package_dir::PackageDir,
) -> Option<&std::path::Path> {
    if explicit.is_none() && package.launch.root_limit.is_some() {
        package.manifest.as_deref()
    } else {
        None
    }
}

pub(super) fn place_root(
    command: &str,
    release: bool,
    root_limit: Option<u64>,
    n_place: Option<u64>,
    root_manifest: Option<&std::path::Path>,
) -> Result<Option<u64>, hirsel_cli_output::Failure> {
    use crate::launch_settings as settings;
    let default_place_root =
        (!release && root_limit.is_none() && matches!(command, "run" | "build"))
            .then_some(settings::DEV_PLACE_ROOT);
    if let Some(bytes) = n_place {
        let limit = root_limit
            .or(default_place_root)
            .unwrap_or(settings::DEVELOPMENT_ROOT);
        settings::check_bounds(&[
            (settings::PLACE_BYTES, bytes),
            (settings::BUILD_ROOT, limit),
        ])
        .map_err(|message| root_budget_failure(message, bytes, limit, root_manifest))?;
    }
    Ok(default_place_root)
}

fn root_budget_failure(
    message: String,
    amount: u64,
    limit: u64,
    manifest: Option<&std::path::Path>,
) -> hirsel_cli_output::Failure {
    use crate::launch_settings::BUILD_ROOT;
    use hirsel_cli_output::Failure;

    let knob = BUILD_ROOT.key;
    let message = if let Some(directory) = manifest {
        let path = directory.join(hirsel_pkg::package_dir::MANIFEST);
        format!(
            "{message}. Set {knob} to at least {amount} in {}",
            path.display()
        )
    } else {
        format!("{message}. Pass --set {knob}={amount}")
    };
    let mut failure = Failure::budget(knob, message, Some(knob), amount.into(), limit, "bytes");
    if let Some((site, edit)) =
        manifest.and_then(|directory| root_budget_edit(directory, amount, limit))
    {
        let diagnostic = &mut failure.diagnostics[0];
        diagnostic.primary = Some(site);
        diagnostic.fixes.push(edit.clone());
        failure.next.push(hirsel_cli_output::NextAction::Edit {
            fix: edit,
            summary: Some(format!("Raise {knob} to {amount}")),
        });
    }
    failure
}

fn root_budget_edit(
    directory: &std::path::Path,
    amount: u64,
    limit: u64,
) -> Option<(hirsel_envelope::SourceSite, hirsel_envelope::Fix)> {
    use hirsel_config_schema::{Config, Limits, pkg_v1};
    use hirsel_data::PathPart::{Field, Index};
    use hirsel_envelope::{Applicability, Edit, Fix};
    let path = directory.join(hirsel_pkg::package_dir::MANIFEST);
    let bytes = hirsel_config_schema::read_bounded(std::fs::File::open(&path).ok()?).ok()?;
    let limits = Limits::default();
    let document = hirsel_data::decode(&bytes, &[pkg_v1::Package::schema()], limits).ok()?;
    let field = [
        Field("build".into()),
        Index(0),
        Field("root_limit".into()),
        Index(0),
    ];
    let old = document.literal(&field)?;
    if document.at(&field)?.as_str()?.parse::<u64>().ok()? != limit {
        return None;
    }
    let edit = document
        .replace(&field, &amount.to_string(), limits)
        .ok()??;
    let site =
        hirsel_core_driver::new_source_site(path.display().to_string(), edit.span, Some(&bytes));
    let fix = Fix {
        applicability: Applicability::Maybe,
        signature: None,
        edits: vec![Edit {
            module: site.module.clone(),
            span: site.span,
            line: site.line,
            column: site.column,
            end_line: site.end_line,
            end_column: site.end_column,
            old: old.into(),
            text: edit.replacement,
        }],
    };
    Some((site, fix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_root_budget_refusal_has_a_checked_manifest_edit() {
        use hirsel_envelope::{Applicability, BudgetAmount, RepairFact};
        hirsel_core_eval::validate::install();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(hirsel_pkg::package_dir::MANIFEST);
        let source = r#"pkg_v1.Package(
    name: "local/test",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("main.hirsel", "main")],
    dependencies: [],
    build: Some(Build(root_limit: Some(33554432))),
    place: Some(Place(n_place: Some(67108864))),
)
"#;
        std::fs::write(&path, source).unwrap();
        let failure = place_root(
            "build",
            true,
            Some(33554432),
            Some(67108864),
            Some(directory.path()),
        )
        .unwrap_err();
        let diagnostic = &failure.diagnostics[0];
        assert_eq!(
            diagnostic.repair,
            Some(RepairFact::BudgetExceeded {
                knob: Some("build.root_limit".into()),
                amount: Some(BudgetAmount::Number(67108864)),
                limit: 33554432,
                unit: "bytes".into(),
            })
        );
        let [fix] = diagnostic.fixes.as_slice() else {
            panic!("{diagnostic:?}")
        };
        assert_eq!(fix.applicability, Applicability::Maybe);
        let [edit] = fix.edits.as_slice() else {
            panic!("{fix:?}")
        };
        assert_eq!(edit.module, path.display().to_string());
        assert_eq!(edit.old, "33554432");
        assert_eq!(edit.text, "67108864");
        assert_eq!((edit.line, edit.column), (Some(8), Some(40)));
        let resolved =
            hirsel_core_driver::diagnostics::apply::resolve(fix, |_| Ok(((), source.as_bytes())))
                .unwrap();
        let repaired =
            hirsel_core_driver::diagnostics::apply::splice(source.as_bytes(), &resolved[&()]);
        use hirsel_config_schema::{Config, Limits, pkg_v1};
        let package = pkg_v1::Package::read(&repaired, Limits::default()).unwrap();
        assert!(
            place_root(
                "build",
                true,
                package.build.unwrap().root_limit,
                package.place.unwrap().n_place,
                Some(directory.path())
            )
            .is_ok()
        );
    }

    #[test]
    fn test_timeout_is_accepted_with_eval_and_mixed_backends() {
        for backend in ["eval", "eval,cranelift", "cranelift,eval"] {
            let flags = CompilerFlags::read(
                vec![
                    Opt::TestBackend(backend.into()),
                    Opt::TestTimeout("300".into()),
                ],
                "test",
            )
            .unwrap_or_else(|e| panic!("backend {backend} rejected --test-timeout: {e}"));
            assert_eq!(flags.test_timeout, Some(Duration::from_secs(300)));
        }
        let err = CompilerFlags::read(vec![Opt::TestBackend("eval".into()), Opt::Sim], "test")
            .err()
            .expect("eval must still refuse --sim");
        assert!(err.to_string().contains("--sim"), "{err}");
    }
}
