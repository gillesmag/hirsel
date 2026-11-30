use super::flags::CompilerFlags;
use super::{Meter, Outcome, PathBuf};
use hirsel_core_driver::installation::{Flavour, Observation};
use hirsel_core_layout::OutputKind;

use hirsel_core_driver::{BuildProduct, CheckRequest, LibraryInput};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Output<'a> {
    pub(super) accepted: bool,
    pub(super) root: String,
    pub(super) files: usize,
    pub(super) checked_definitions: usize,
    pub(super) rechecked: usize,
    pub(super) source_bytes: usize,
    pub(super) diagnostics: Vec<hirsel_core_driver::Diagnostic<'a>>,
    pub(super) incomplete: Vec<hirsel_core_driver::IncompleteDiagnostic<'a>>,
    pub(super) resources: Vec<hirsel_core_driver::ResourceDiagnostic<'a>>,
    pub(super) image: Option<String>,
    pub(super) native: Option<BuildProduct>,
    #[serde(skip)]
    pub(super) module_unsupported: Option<String>,
    pub(super) stopped: Option<String>,
    pub(super) reachable: Option<ReachableOutput<'a>>,
}
#[derive(Serialize)]
pub(super) struct ReachableOutput<'a> {
    pub(super) bodies: usize,
    pub(super) declarations: usize,
    pub(super) census: std::collections::BTreeMap<&'a str, usize>,
    pub(super) first_stops: &'a [hirsel_core_driver::GapStop],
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
    command: &str,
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
        } else if command == "check" {
            super::launch::report_request_error(error);
            return Ok(hirsel_core_driver::checked::Checked::Product(
                refusal.product.clone(),
                None,
            ));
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

pub(super) fn default_path(kind: OutputKind) -> std::path::PathBuf {
    match kind {
        OutputKind::Executable => "program",
        OutputKind::StaticLibrary => "libprogram.a",
        OutputKind::Module => "program.hirsel-mod",
    }
    .into()
}

pub(super) fn validate_target_and_flags(
    command: &str,
    output: OutputKind,
    flags: &CompilerFlags,
) -> Result<(), String> {
    let kind = if matches!(command, "core-product" | "std-product")
        && !flags.explicit_runtime
        && flags.additional_runtimes.contains_key(&Flavour::EMBEDDED)
    {
        OutputKind::StaticLibrary
    } else {
        output
    };
    admit_target(&flags.target, kind)?;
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
        (flags.release_manifest.is_some(), "--manifest"),
        (
            flags.logical_charge_report.is_some(),
            "--logical-charge-report",
        ),
        // A module is its development units; the release recipe is not one yet.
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

/// Answer a request from its record: render the value for this request,
/// write a build's stored executable to its output, and finish as a checked
/// request does.
#[allow(clippy::too_many_arguments)]
pub(super) fn answer_hit(
    hit: &hirsel_core_driver::request_record::Hit,
    command: &str,
    json: bool,
    sources: &hirsel_core_driver::SourceFiles,
    options: Option<&hirsel_core_driver::NativeOptions>,
    runner: &hirsel_test_runner::test_run::Runner,
    run_args: Vec<String>,
    record_path: Option<&str>,
    replay_outputs: Option<&str>,
    profile: Option<&crate::prof_command::Run>,
    streams: Option<&[std::fs::File; 2]>,
    run_output: Option<hirsel_core_driver::store::Scratch>,
    meter: &mut Meter,
    metrics: Option<PathBuf>,
    remote: Option<&hirsel_core_driver::store::remote::Remote>,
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
        reachable,
    };
    super::finish(
        &output,
        command,
        json,
        sources,
        runner,
        options.and_then(hirsel_core_driver::NativeOptions::compiler_worker),
        run_args,
        record_path,
        replay_outputs,
        profile,
        streams,
        run_output,
        meter,
        metrics,
        remote,
    )
}

pub(super) fn flavour(
    observe: bool,
    charge_observation: bool,
    needs_recording: bool,
    output_kind: OutputKind,
) -> Flavour {
    Flavour {
        observation: if observe {
            Observation::Prof
        } else if charge_observation {
            Observation::Observed
        } else {
            Observation::None
        },
        record: needs_recording,
        embedded: output_kind == OutputKind::StaticLibrary,
    }
}

pub(super) fn library_request(
    mut request: CheckRequest,
    product_root: Option<PathBuf>,
    selection: (bool, super::ProductLibraries),
    meter: &mut Meter,
    installed: Option<&hirsel_core_driver::installation::Installed>,
    dev: Option<&mut hirsel_core_driver::dev_build::Build<'_>>,
) -> std::io::Result<CheckRequest> {
    if let Some(root) = product_root {
        return super::Driver::prepare_package_product(
            hirsel_compiler_id::IDENTITY,
            request,
            &root,
            meter,
            selection,
        );
    }
    if let Some(install) = installed
        && matches!(request.library, LibraryInput::Sources)
    {
        let image = match dev {
            Some(build) => build.installed_product(install, hirsel_compiler_id::IDENTITY, "std")?,
            None => install.product(hirsel_compiler_id::IDENTITY, "std")?,
        };
        if let Some(image) = image {
            request.library = LibraryInput::SourcesWithInstallation(image);
        }
    }
    Ok(request)
}

pub(super) fn installed_std_image(
    meter: &mut hirsel_core_driver::Meter,
    source_libraries: bool,
    image_path: Option<&std::path::Path>,
    workspace_app: Option<&hirsel_pkg::package_dir::PackageDir>,
    installed: Option<&hirsel_core_driver::installation::Installed>,
    dev: Option<&mut hirsel_core_driver::dev_build::Build<'_>>,
) -> std::io::Result<Option<std::sync::Arc<hirsel_core_driver::CoreImage>>> {
    let installed_std = if !source_libraries
        && image_path.is_none()
        && workspace_app.as_ref().is_none_or(|app| app.needs_std())
        && let Some(installed) = installed
    {
        if let Some(build) = dev {
            build.installed_product(installed, hirsel_compiler_id::IDENTITY, "std")?
        } else {
            installed.product(hirsel_compiler_id::IDENTITY, "std")?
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
