use super::Opt;
use super::flags::CompilerFlags;
use super::{Meter, Outcome, PathBuf};
use hirsel_core_driver::installation::{Flavour, Observation};
use hirsel_core_driver::prelude::*;
use hirsel_core_ids::launch::TestSweep;
use hirsel_core_layout::OutputKind;

use hirsel_core_driver::request_record::Request as RecordRequest;
use hirsel_core_driver::{BuildProduct, native::Backend};
use serde::Serialize;

pub(super) mod fix;

pub(super) fn build_request_key(
    command: &str,
    variant: (bool, bool, bool),
    recordable: bool,
    is_dev: bool,
    prepared: &mut Option<
        Result<hirsel_core_driver::native::NativeOptions, Box<dyn std::error::Error>>,
    >,
) -> Result<Option<RecordRequest>, Box<dyn std::error::Error>> {
    Ok(match prepared {
        Some(Ok(options)) if is_dev || recordable => {
            hirsel_core_driver::native::record_request(command, variant, Some(options)).ok()
        }
        None if recordable => Some(RecordRequest::new(command, variant, None)?),
        _ => None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finish_assembled(
    assembled: Result<BuildProduct, hirsel_core_driver::NativeStop>,
    bundle: &super::debug_bundle::Beside,
    product: &hirsel_core_driver::CheckProduct,
    entry: &hirsel_core_ids::DefPath,
    options: &hirsel_core_driver::native::NativeOptions,
    module_unsupported: &mut Option<String>,
    stopped: &mut Option<String>,
    undelivered: &mut Option<BuildProduct>,
) -> Result<Option<BuildProduct>, Box<dyn std::error::Error>> {
    match assembled.inspect_err(|_| bundle.clear()) {
        Ok(native) => {
            bundle.finish(bundle.stage(product, entry, options), Some(&native))?;
            Ok(Some(native))
        }
        Err(hirsel_core_driver::NativeStop::Output { product, error }) => {
            *stopped = Some(hirsel_core_driver::executable::output_stop(&error));
            *undelivered = Some(*product);
            Ok(None)
        }
        Err(e) => {
            *stopped = Some(super::launch::handle_native_stop(&e, module_unsupported)?);
            Ok(None)
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn is_recordable(
    dir_rebind_empty: bool,
    sizing_check_none: bool,
    command: &str,
    archive_or_pack_or_module: bool,
    test_command: bool,
    recipe_or_dev_ok: bool,
    foreign_empty: bool,
    inspection_none: bool,
    foreign_replay: bool,
    charge_or_fix: bool,
) -> bool {
    dir_rebind_empty
        && sizing_check_none
        && command != "image"
        && !archive_or_pack_or_module
        && !test_command
        && recipe_or_dev_ok
        && foreign_empty
        && inspection_none
        && !foreign_replay
        && !charge_or_fix
}

#[derive(Serialize)]
pub(super) struct Output<'a> {
    pub(super) accepted: bool,
    pub(super) root: String,
    pub(super) files: usize,
    pub(super) checked_definitions: usize,
    pub(super) rechecked: usize,
    pub(super) source_bytes: usize,
    // Diagnostics live at top-level `Envelope.diagnostics`, never duplicated in `result`.
    #[serde(skip)]
    pub(super) diagnostics: Vec<hirsel_core_driver::Diagnostic>,
    #[serde(skip)]
    pub(super) incomplete: Vec<hirsel_core_driver::Diagnostic>,
    #[serde(skip)]
    pub(super) resources: Vec<hirsel_core_driver::Diagnostic>,
    pub(super) image: Option<String>,
    pub(super) native: Option<BuildProduct>,
    #[serde(skip)]
    pub(super) module_unsupported: Option<String>,
    #[serde(skip)]
    pub(super) fix: Option<&'a hirsel_core_driver::diagnostics::apply::Report>,
    #[serde(skip)]
    pub(super) stopped: Option<String>,
    #[serde(skip)]
    pub(super) sizing: Option<crate::sizing::Evidence>,
    pub(super) reachable: Option<ReachableOutput<'a>>,
}
#[derive(Serialize)]
pub(super) struct ReachableOutput<'a> {
    pub(super) bodies: usize,
    pub(super) declarations: usize,
    pub(super) census: std::collections::BTreeMap<&'a str, usize>,
    pub(super) first_stops: &'a [hirsel_core_driver::GapStop],
}

pub(super) fn meter(
    metrics: bool,
    profile_front: bool,
) -> Result<Meter, Box<dyn std::error::Error>> {
    if profile_front && !hirsel_core_ids::published::FRONT_OBSERVER_AVAILABLE {
        return Err("--profile-front needs the front-observer release compiler".into());
    }
    if profile_front && !metrics {
        return Err("--profile-front requires --metrics".into());
    }
    let mut meter = Meter::new(metrics);
    if profile_front {
        meter.profile_image_index();
    }
    Ok(meter)
}

impl<'a> Output<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn checked(
        product: &'a hirsel_core_driver::CheckProduct,
        reach: Option<&'a hirsel_core_driver::Reachable<'a>>,
        accepted: bool,
        json: bool,
        image: Option<String>,
        native: Option<BuildProduct>,
        module_unsupported: Option<String>,
        fix: Option<&'a fix::Run>,
        stopped: Option<String>,
    ) -> std::io::Result<Self> {
        let mut output = Self {
            accepted,
            root: if json {
                product.root.to_string()
            } else {
                String::new()
            },
            files: product.files.len(),
            checked_definitions: product.checked_definitions(),
            rechecked: product.rechecked.len(),
            source_bytes: product.bytes,
            diagnostics: if let Some(r) = reach {
                product.diagnostics_for(r.diagnostics.iter().copied())?
            } else {
                product.machine_diagnostics()?
            },
            incomplete: if let Some(r) = reach {
                product.incomplete_for(r.incomplete.iter().copied())?
            } else {
                product.machine_incomplete()?
            },
            resources: if let Some(r) = reach {
                product.resources_for(&r.resources)?
            } else {
                product.machine_resources()?
            },
            image,
            native,
            module_unsupported,
            fix: fix.map(|run| &run.report),
            stopped: stopped.or_else(|| {
                reach
                    .and_then(|r| r.instances.as_ref().err())
                    .filter(|e| e.resource_instance().is_none())
                    .map(|e| match e {
                        hirsel_core_driver::InstanceStop::Unsupported(_) => e.to_string(),
                        _ => format!("instances: {e}"),
                    })
            }),
            sizing: None,
            reachable: reach.map(|r| ReachableOutput {
                bodies: r.bodies,
                declarations: r.declarations,
                census: r.census(),
                first_stops: &r.first_stops,
            }),
        };
        if json && let Some(run) = fix {
            run.decorate(&mut output.diagnostics);
        }
        Ok(output)
    }
}

impl Output<'_> {
    pub(super) fn size_for_check(
        &mut self,
        product: &hirsel_core_driver::CheckProduct,
        sizing: Option<&hirsel_core_ids::DefPath>,
        target: &str,
        root_limit: Option<u64>,
    ) {
        let Some(sizing) = sizing.filter(|_| self.accepted) else {
            return;
        };
        match crate::sizing::check(product, sizing, target, root_limit) {
            Ok(evidence) => self.sizing = Some(evidence),
            Err(problem) => {
                self.accepted = false;
                self.stopped = Some(format!("sizing: {problem}"));
            }
        }
    }

    pub(super) fn measure_build(
        &self,
        command: &str,
        undelivered: Option<&BuildProduct>,
        meter: &mut Meter,
    ) {
        if command == "build"
            && let Some(build) = self.native.as_ref().or(undelivered)
        {
            meter.finish(
                if build.compiled == 0 && !build.linked && build.reach.std_lowered == 0 {
                    "build store/hit"
                } else {
                    "build store/miss"
                },
            );
        }
    }

    pub(super) fn publish_record(
        &self,
        key: Option<hirsel_core_ids::ContentHash>,
        record: Option<&hirsel_core_driver::request_record::Request>,
        product: &hirsel_core_driver::CheckProduct,
        reach: Option<&hirsel_core_driver::Reachable<'_>>,
        undelivered: Option<&BuildProduct>,
        meter: &mut Meter,
    ) -> std::io::Result<()> {
        use hirsel_core_driver::request_record::{Answer, Value, publish};
        // A stopped request records only a failed output write after a stored build.
        if let (Some(key), Some(record)) = (key, record)
            && (self.stopped.is_none() || undelivered.is_some())
            && let Some(value) = Value::of(Answer {
                product,
                diagnostics: &self.diagnostics,
                incomplete: &self.incomplete,
                resources: &self.resources,
                reach,
                native: self.native.as_ref().or(undelivered),
            })
        {
            publish(record.cas(), record.remote(), key, value)?;
            meter.finish("request record/publish");
        }
        Ok(())
    }
}

pub(super) fn foreign_header(
    inputs: hirsel_core_resolve::CorpusManifest,
    module: &hirsel_core_ids::DefPath,
    manifested: Option<hirsel_core_driver::foreign_header::Manifested>,
    print: hirsel_core_driver::foreign_header::Print,
    paths: &hirsel_core_driver::diagnostics::DiagnosticPaths,
) -> Result<(), Box<dyn std::error::Error>> {
    let manifested = manifested.ok_or("inspect --foreign-header requires a foreign manifest")?;
    let text =
        hirsel_core_driver::foreign_header::header(inputs, module, &manifested, print, paths)?;
    print!("{text}");
    Ok(())
}

pub(super) fn render_check_diagnostics(
    product: &hirsel_core_driver::CheckProduct,
    sources: &hirsel_core_driver::SourceFiles,
) -> std::io::Result<()> {
    super::launch::render_diagnostics(
        sources,
        &product.machine_diagnostics()?,
        &product.machine_incomplete()?,
        &product.machine_resources()?,
    );
    Ok(())
}

pub(super) fn check_result(
    checked: std::io::Result<hirsel_core_driver::checked::Checked>,
    sources: &hirsel_core_driver::SourceFiles,
    _command: &str,
    json: bool,
) -> std::io::Result<hirsel_core_driver::checked::Checked> {
    // Every command prints the source diagnostics behind a refused check: a build
    // reads only what its program reaches, so the error alone can cite a body
    // whose refusal was never shown.
    if let Err(error) = &checked
        && let Some(refusal) = error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<hirsel_core_driver::checked::RejectedCheck>())
    {
        if !json {
            render_check_diagnostics(&refusal.product, sources)?;
        }
    }
    checked
}

pub(super) fn output_kind(command: &str, emit: Option<&str>) -> Result<OutputKind, String> {
    if command == "sdk swift" && emit.is_some() {
        return Err("sdk swift refuses --emit".into());
    }
    let output = emit.map(str::parse).transpose()?.unwrap_or_default();
    let name = match output {
        OutputKind::Executable => return Ok(output),
        OutputKind::StaticLibrary => "staticlib",
        OutputKind::Module => "module",
    };
    if command != "build" {
        return Err(format!(
            "{command}: --emit {name} is only supported by build"
        ));
    }
    Ok(output)
}

pub(super) fn admit_target(target: &str, output: OutputKind) -> Result<(), String> {
    let target = crate::toolchain::native_target(target)?;
    target
        .admits(output)
        .map_err(|reason| format!("{}: {reason}", target.triple()))
}

pub(super) fn launch_scratch(
    store: &hirsel_store::Store,
    command: &str,
    private: bool,
) -> std::io::Result<Option<hirsel_store::Scratch>> {
    (private && matches!(command, "run" | "test"))
        .then(|| store.scratch())
        .transpose()
}

pub(super) fn default_path(kind: OutputKind) -> std::path::PathBuf {
    match kind {
        OutputKind::Executable => "program",
        OutputKind::StaticLibrary => "libprogram.a",
        OutputKind::Module => "program.hirsel-mod",
    }
    .into()
}

pub(super) fn take_emit(options: &mut Vec<Opt>) -> Result<Option<String>, String> {
    let emit = options
        .extract_if(.., |option| matches!(option, Opt::Emit(_)))
        .filter_map(|option| match option {
            Opt::Emit(value) => Some(value),
            _ => None,
        })
        .last();
    if emit.as_deref() == Some("recipe") && options.iter().any(|o| matches!(o, Opt::OptGoal(_))) {
        return Err("--opt-goal is unavailable for --emit recipe".into());
    }
    Ok(emit)
}

impl CompilerFlags {
    pub(super) fn test_recording(&self) -> bool {
        self.test_replay || self.test_laws || self.test_schedule.debug
    }

    pub(super) fn admit_opt_goal(
        &self,
        specialized: bool,
        output_kind: OutputKind,
    ) -> Result<(), String> {
        if self.opt_goal.is_some()
            && (specialized
                || output_kind != OutputKind::Executable
                || self.recipe_root.is_some()
                || self.release_manifest.is_some()
                || self.coverage.on()
                || self.test_schedule.test_sweep.is_some()
                || self
                    .test_schedule
                    .engines
                    .contains(&hirsel_test_runner::test_run::Engine::Eval)
                || self.test_recording()
                || self.recording_build == Some(true)
                || self.logical_charge_report.is_some())
        {
            return Err("--opt-goal requires an ordinary source native executable".into());
        }
        Ok(())
    }
}

pub(super) fn validate_target_and_flags(
    command: &str,
    output: OutputKind,
    flags: &CompilerFlags,
) -> Result<(), String> {
    if flags.install_root.is_some() && (flags.store.is_some() || flags.image_path.is_some()) {
        return Err("--install cannot be combined with --store or --image".into());
    }
    if flags.install_root.is_none()
        && ((command == "core-product" && (flags.explicit_runtime || flags.explicit_target))
            || (command == "std-product" && flags.explicit_runtime)
            || !flags.additional_runtimes.is_empty())
    {
        return Err("product --runtime, core-product --target and runtime variant options require --install".into());
    }
    if flags.no_debug_bundle && (output != OutputKind::Executable || flags.recipe_root.is_some()) {
        return Err("--no-debug-bundle requires a source executable build".into());
    }
    let kind = if matches!(command, "core-product" | "std-product")
        && !flags.explicit_runtime
        && flags.additional_runtimes.contains_key(&Flavour::EMBEDDED)
    {
        OutputKind::StaticLibrary
    } else {
        output
    };
    admit_target(&flags.target, kind)?;
    if flags.replay_view.telemetry.is_some()
        && (flags.emulator.is_some() || flags.sysroot.is_some())
    {
        return Err("--telemetry requires a native replay process".into());
    }
    if flags.link_kit.is_some() && flags.install_root.is_none() {
        return Err("--link-kit requires --install".into());
    }
    if flags.exec_helper.is_some() && (flags.install_root.is_none() || flags.image_path.is_some()) {
        return Err("--exec-helper requires --install without --image".into());
    }
    let name = match output {
        OutputKind::Executable => return Ok(()),
        OutputKind::StaticLibrary => "staticlib",
        OutputKind::Module => "module",
    };
    for (enabled, flag) in [
        (
            output == OutputKind::StaticLibrary && flags.recording_build.unwrap_or(false),
            "build.recording",
        ),
        (flags.workers.is_some(), "build.workers"),
        (flags.release_manifest.is_some(), "--manifest"),
        (
            flags.logical_charge_report.is_some(),
            "--logical-charge-report",
        ),
        (output == OutputKind::Module && flags.release, "--release"),
    ] {
        if enabled {
            return Err(format!(
                "build: --emit {name} cannot be combined with {flag}"
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn answer_hit(
    hit: &hirsel_core_driver::request_record::Hit,
    command: &str,
    json: bool,
    sources: &hirsel_core_driver::SourceFiles,
    options: Option<&hirsel_core_driver::native::NativeOptions>,
    runner: &hirsel_test_runner::test_run::Runner,
    run_args: Vec<String>,
    record_path: Option<&str>,
    replay_view: &super::launch::ReplayView,
    profile: Option<&crate::prof_command::Run>,
    streams: Option<&[std::fs::File; 2]>,
    run_output: Option<hirsel_store::Scratch>,
    meter: &mut Meter,
    metrics: Option<PathBuf>,
    remote: Option<&hirsel_core_driver::remote::Remote>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let rendered = hit.render();
    let mut stopped = None;
    let native = match options.and_then(|options| hit.deliver(&options.output)) {
        Some(Ok(product)) => Some(product),
        Some(Err(error)) => {
            stopped = Some(hirsel_core_driver::executable::output_stop(&error));
            None
        }
        None => None,
    };
    meter.finish("request record/deliver");
    let reachable = rendered
        .reach
        .as_ref()
        .map(
            |(bodies, declarations, census, first_stops)| ReachableOutput {
                bodies: *bodies,
                declarations: *declarations,
                census: census.clone(),
                first_stops,
            },
        );
    let output = Output {
        accepted: rendered.accepted,
        root: if json {
            rendered.root.to_string()
        } else {
            String::new()
        },
        files: rendered.files,
        checked_definitions: rendered.checked_definitions,
        rechecked: 0,
        source_bytes: rendered.source_bytes,
        diagnostics: rendered.diagnostics,
        incomplete: rendered.incomplete,
        resources: rendered.resources,
        image: None,
        native,
        stopped,
        module_unsupported: None,
        fix: None,
        sizing: None,
        reachable,
    };
    super::finish(
        &output,
        command,
        json,
        sources,
        runner,
        run_args,
        record_path,
        replay_view,
        profile,
        streams,
        run_output,
        None,
        meter,
        metrics,
        remote,
    )
}

pub(super) fn flavour(
    observe: bool,
    charge_observation: bool,
    test_sweep: Option<TestSweep>,
    needs_recording: bool,
    output_kind: OutputKind,
) -> Result<Flavour, String> {
    if let Some(sweep) = test_sweep
        && (needs_recording || output_kind != OutputKind::Executable)
    {
        return Err(format!(
            "test: --fail-each {} requires a non-recording executable",
            sweep.name()
        ));
    }
    Ok(Flavour {
        observation: if observe {
            Observation::Prof
        } else if charge_observation || test_sweep.is_some() {
            Observation::Observed
        } else {
            Observation::None
        },
        record: needs_recording,
        embedded: output_kind == OutputKind::StaticLibrary,
    })
}

pub(super) fn installed_std_image(
    compiler: hirsel_core_ids::CompilerIdentity,
    meter: &mut hirsel_core_driver::Meter,
    source_libraries: bool,
    image_path: Option<&std::path::Path>,
    workspace_app: Option<&hirsel_pkg::package_dir::PackageDir>,
    installed: Option<&hirsel_core_driver::installation::Installed>,
    dev: Option<&mut hirsel_core_driver::dev_build::Build<'_>>,
) -> std::io::Result<Option<std::sync::Arc<hirsel_core_driver::CoreImage>>> {
    let installed_std = if !source_libraries
        && image_path.is_none()
        && workspace_app
            .map(|app| app.needs_std())
            .transpose()?
            .unwrap_or(true)
        && let Some(installed) = installed
    {
        if let Some(build) = dev {
            build.installed_product(installed, compiler, "std")?
        } else {
            installed.product(compiler, "std")?
        }
    } else {
        None
    };
    if image_path.is_some() {
        meter.result.image_selection = Some("image used: explicit image".into());
    } else if installed_std.is_some() {
        meter.result.image_selection = Some("image used: installed std product".into());
    } else if source_libraries {
        meter.result.image_selection = Some("source checked: explicit library source".into());
    } else if installed.is_some() {
        meter.result.image_selection = Some("source checked: no registered std product".into());
    } else {
        meter.result.image_selection = Some("source checked: no installed image".into());
    }
    Ok(installed_std)
}

pub(super) fn emit_product(command: &str, value: serde_json::Value, rebuilt: bool, json: bool) {
    if json {
        use hirsel_cli_output::{ContractMode, Effect, Envelope};
        let mut env = Envelope::read(command.to_owned());
        env.contract = ContractMode::Execute;
        env.set_result(value);
        let effect = if rebuilt {
            Effect::Committed
        } else {
            Effect::None
        };
        env.set_outcome("Published", effect);
        env.render(true);
    } else {
        println!("{value}");
    }
}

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
