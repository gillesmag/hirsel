//! Select and build the freestanding product for both the CLI and SDK.
use super::*;
use crate::definition_path;
use hirsel_config_schema::install_layout;
use hirsel_core_driver::compute::{ComputeKit, ComputeProfile};
use hirsel_core_ids::DefPath;
use hirsel_core_layout::BuildTarget;
use hirsel_pkg::package_dir::{Grants, PackageDir};
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_lock::Lock;
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
use sha2::{Digest, Sha256};
use std::fs;

type Error = Box<dyn std::error::Error>;

pub(super) fn is_target(target: &str) -> bool {
    BuildTarget::from_cli(target) == Some(BuildTarget::Wasm32)
}

pub(super) fn requested(options: &[Opt]) -> bool {
    options.iter().any(|opt| match opt {
        Opt::Target(target) => is_target(target),
        Opt::Emit(kind) => kind == "wasm",
        _ => false,
    })
}

pub(super) fn sdk(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: Request<hirsel_cli_args::SdkOption>,
) -> Result<(), Error> {
    use hirsel_cli_args::SdkOption as S;
    let mut options = Vec::new();
    let mut package_name = None;
    for opt in request.options {
        options.push(match opt {
            S::Output(v) => Opt::Output(v),
            S::Entry(v) => Opt::Entry(v),
            S::ComputeState(v) => Opt::ComputeState(v),
            S::Target(v) => Opt::Target(v),
            S::Backend(v) => Opt::Backend(v),
            S::Libraries(v) => Opt::Libraries(v),
            S::Store(v) => Opt::Store(v),
            S::BrowserOnly => {
                return Err("sdk ts --browser-only applies only to native Places".into());
            }
            S::Package(v) => {
                package_name = Some(v);
                continue;
            }
            S::PackageStore(v) => Opt::PackageStore(v),
            S::Locked => Opt::Locked,
            S::Offline => Opt::Offline,
            S::Frozen => Opt::Frozen,
            S::Release => Opt::Release,
            S::OptGoal(v) => Opt::OptGoal(v),
            S::SourceStd => Opt::SourceStd,
            S::SourceCore => Opt::SourceCore,
            other => return Err(format!("sdk ts: unsupported compute option {other:?}").into()),
        });
    }
    build_selected(
        compiler,
        request.positional,
        options,
        ComputeOutput::Sdk {
            package: package_name.as_deref(),
        },
    )
}

pub(super) fn build(
    compiler: hirsel_core_ids::CompilerIdentity,
    directory: Option<String>,
    options: Vec<Opt>,
    sdk: bool,
) -> Result<(), Error> {
    let output = if sdk {
        ComputeOutput::Sdk { package: None }
    } else {
        ComputeOutput::Wasm
    };
    build_selected(compiler, directory, options, output)
}

enum ComputeOutput<'a> {
    Wasm,
    Sdk { package: Option<&'a str> },
}

fn build_selected(
    compiler: hirsel_core_ids::CompilerIdentity,
    directory: Option<String>,
    options: Vec<Opt>,
    output_kind: ComputeOutput<'_>,
) -> Result<(), Error> {
    let sdk = matches!(output_kind, ComputeOutput::Sdk { .. });
    let diagnostic_paths = DiagnosticPaths::from_env(false)?;
    let (mut roots, mut state) = (Vec::new(), None);
    let (mut output, mut libraries, mut store, mut packages) = (None, None, None, None);
    let (mut locked, mut offline, mut frozen) = (false, false, false);
    let mut goal = hirsel_core_ids::CodegenProfile::Speed;
    let mut source = false;
    let mut json = false;
    for opt in options {
        match opt {
            Opt::Target(v) if is_target(&v) => {}
            Opt::Emit(v) if !sdk && v == "wasm" => {}
            Opt::Json if !sdk => json = true,
            Opt::Backend(v) if v == "llvm" => {}
            Opt::Release => return Err("--release is unavailable for compute: omit for the default speed goal or use --opt-goal size".into()),
            Opt::OptGoal(v) => goal = v.parse()?,
            Opt::SourceStd | Opt::SourceCore => source = true,
            Opt::Output(v) => output = Some(PathBuf::from(v)),
            Opt::Libraries(v) => libraries = Some(PathBuf::from(v)),
            Opt::Store(v) => store = Some(PathBuf::from(v)),
            Opt::PackageStore(v) => packages = Some(PathBuf::from(v)),
            Opt::Locked => locked = true,
            Opt::Offline => offline = true,
            Opt::Frozen => frozen = true,
            Opt::Entry(value) => roots.push(value),
            Opt::ComputeState(value) => state = Some(value),
            other => return Err(format!("unsupported compute build option {other:?}").into()),
        }
    }
    let mode = Mode::of_flags(locked, offline, frozen);
    let output = match output {
        Some(path) => path,
        None if sdk => "sdk/compute".into(),
        None => "program.wasm".into(),
    };
    let dir = Path::new(directory.as_deref().unwrap_or("."));
    let workspace = Workspace::discover(dir)?;
    if roots.is_empty()
        && let Some(workspace) = &workspace
    {
        roots.extend(
            workspace.members[workspace.selected()?]
                .package
                .compute_exports
                .iter()
                .map(ToString::to_string),
        );
    }
    if roots.is_empty() {
        return Err(
            "compute requires at least one --entry or manifest compute_exports entry".into(),
        );
    }
    let state = declared_state(state, workspace.as_ref())?;
    let (mut request, package, profile, pending_lock) =
        prepare(dir, workspace, libraries, store, packages, mode, source)?;
    request.capture_sources()?;
    let resolved = roots
        .iter()
        .map(|written| definition_path::resolve(written, &request))
        .collect::<std::io::Result<Vec<_>>>()?;
    let state = resolve_state(state, &request)?;
    let kit = kit(&installed()?)?;
    if let Some((lock, workspace)) = pending_lock {
        lock.commit(&workspace)?;
    }
    let mut driver = Driver::new(compiler).with_diagnostic_paths(diagnostic_paths);
    let mut meter = Meter::new(false);
    if json {
        let (wasm, symbols) = driver.measure_compute_abi(
            request,
            &package,
            &resolved,
            state.as_ref(),
            &kit,
            profile,
            goal,
            WIRE_BYTES,
            &mut meter,
        )?;
        let level = 9;
        let size = hirsel_zstd::encode(&wasm, level)?.len();
        let mut roots: Vec<_> = resolved.iter().map(ToString::to_string).collect();
        roots.sort_unstable();
        let report = serde_json::json!({
            "exports": roots,
            "state": state.map(|definition| definition.to_string()),
            "sha256": hirsel_core_ids::hex::encode(&Sha256::digest(&wasm)),
            "raw_bytes": wasm.len(),
            "compressed": {"format": "zstd", "level": level, "bytes": size},
            "retained_symbols": symbols,
        });
        hirsel_pkg::fs::atomic_write(&output, &wasm)?;
        let mut env = hirsel_cli_output::Envelope::read("build");
        env.contract = hirsel_cli_output::ContractMode::Execute;
        env.set_result(report);
        env.set_outcome("Built", hirsel_cli_output::Effect::Committed);
        env.render(true);
        return Ok(());
    }
    let (_, wasm) = build_wasm(
        &mut driver,
        request,
        &package,
        &resolved,
        state.as_ref(),
        &kit,
        profile,
        goal,
        &mut meter,
    )?;
    if let ComputeOutput::Sdk { package } = output_kind {
        write_sdk(&output, &wasm, package)
    } else {
        Ok(hirsel_pkg::fs::atomic_write(&output, &wasm)?)
    }
}

/// The state type a request names: `--state`, else the selected member's
/// manifest `compute_state`.
fn declared_state(
    written: Option<String>,
    workspace: Option<&Workspace>,
) -> Result<Option<String>, Error> {
    if written.is_some() {
        return Ok(written);
    }
    let Some(workspace) = workspace else {
        return Ok(None);
    };
    let package = &workspace.members[workspace.selected()?].package;
    Ok(package.compute_state.as_ref().map(ToString::to_string))
}

/// A state that names no definition is refused as the admission refuses a
/// definition that is no type, under the manifest field's name.
fn resolve_state(
    written: Option<String>,
    request: &CheckRequest,
) -> Result<Option<DefPath>, Error> {
    written
        .map(|written| {
            definition_path::resolve(&written, request)
                .map_err(|_| "compute_state: expected a closed owned type".into())
        })
        .transpose()
}

type Installation = hirsel_core_driver::installation::Installed;
const COMPUTE_KIT_PROVIDER: &str = "install a Hirsel toolchain with the wasm32 compute kit";

fn installed() -> Result<Installation, Error> {
    let executable = hirsel_host_tools::compiler_executable()?;
    Installation::discover(&executable)?.ok_or_else(|| {
        let expected = executable.with_file_name(install_layout::COMPUTE);
        format!(
            "wasm32 compute kit unavailable at {}; {COMPUTE_KIT_PROVIDER}",
            expected.display()
        )
        .into()
    })
}

fn kit(installed: &Installation) -> Result<ComputeKit, Error> {
    let path = installed.root.join(install_layout::COMPUTE);
    ComputeKit::open(&path).map_err(|error| {
        format!(
            "wasm32 compute kit at {}: {error}; {COMPUTE_KIT_PROVIDER}",
            path.display()
        )
        .into()
    })
}

type PendingLock = Option<(Lock, Workspace)>;

fn prepare(
    dir: &Path,
    workspace: Option<Workspace>,
    mut libraries: Option<PathBuf>,
    store: Option<PathBuf>,
    packages: Option<PathBuf>,
    mode: Mode,
    source: bool,
) -> Result<
    (
        CheckRequest,
        hirsel_core_ids::PackageId,
        ComputeProfile,
        PendingLock,
    ),
    Error,
> {
    if source && libraries.is_none() {
        libraries = Some("core".into());
    }
    let (mut app, pending_lock) = if let Some(workspace) = workspace {
        let member = workspace.selected()?.clone();
        let resolution = Resolution::resolve(
            workspace.with_library_root(libraries.as_deref()),
            PackageSources::with_transport(packages, mode.transport())?,
            mode.offline,
        )?;
        let lock = Lock::compare(&resolution, mode)?;
        let app = resolution.package_dir(
            &member,
            false,
            hirsel_core_driver::installation::installed_packages,
        )?;
        (app, Some((lock, resolution.workspace)))
    } else {
        mode.require_workspace("the directory convention")?;
        (PackageDir::convention(dir)?, None)
    };
    let mut grants = Grants::default();
    app.program_grants("build", &mut grants)?;
    if !grants.is_empty() || app.launch.recording == Some(true) {
        return Err("compute forbids launch grants and recording".into());
    }
    let package = app.package.package.clone();
    // The package declares the profile. An omitted field takes its schema default.
    let declared =
        (app.launch.compute.clone()).unwrap_or_else(hirsel_config_schema::pkg_v1::Compute::omitted);
    let profile = ComputeProfile {
        memory_pages: declared.memory_pages,
        stack_bytes: declared.stack_bytes,
        cleanup_bytes: declared.cleanup_bytes,
    };
    let store = store.map_or_else(hirsel_config_schema::user_config::compiler_store, Ok)?;
    let mut request = CheckRequest::from_app(app, libraries.as_deref(), &store)?;
    if !request
        .inputs
        .packages
        .iter()
        .any(|p| p.package == hirsel_core_driver::package("std"))
    {
        request.inputs.packages.push(match &libraries {
            Some(root) => CheckRequest::source_std(&root.join("std"))?,
            None => hirsel_core_driver::PackageProduct::bundled_std_manifest(Path::new("core/std")),
        });
    }
    request.entry = None;
    Ok((request, package, profile, pending_lock))
}

fn build_wasm(
    driver: &mut Driver,
    request: CheckRequest,
    package: &hirsel_core_ids::PackageId,
    roots: &[DefPath],
    state: Option<&DefPath>,
    kit: &ComputeKit,
    profile: ComputeProfile,
    goal: hirsel_core_ids::CodegenProfile,
    meter: &mut Meter,
) -> Result<(hirsel_core_driver::compute::ComputeDescriptor, Vec<u8>), Error> {
    Ok(driver.compile_compute_abi(
        request, package, roots, state, kit, profile, goal, WIRE_BYTES, meter,
    )?)
}

/// The compute ABI's limit on one encoded input.
const WIRE_BYTES: u32 = 1024 * 1024;

#[path = "compute_parity.rs"]
mod parity;
pub(super) use parity::parity;

fn write_sdk(out: &Path, wasm: &[u8], package_name: Option<&str>) -> Result<(), Error> {
    let section = hirsel_core_contained::compile::compute_descriptor(wasm)?;
    let digest = hirsel_core_ids::hex::encode(&Sha256::digest(wasm));
    let files = hirsel_sdk::compute::files(section, &digest, package_name)?;
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    fs::write(stage.path().join("compute.wasm"), wasm)?;
    for (name, content) in &files {
        fs::write(stage.path().join(name), content)?;
    }
    match hirsel_durable_publish::durable_publish(stage.path(), out) {
        Ok(()) => Ok(()),
        Err(e)
            if e.kind() == std::io::ErrorKind::DirectoryNotEmpty
                || e.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            // Preserve unrelated caller files in an existing output directory.
            for entry in fs::read_dir(out)? {
                let entry = entry?;
                let name = entry.file_name();
                if !entry.file_type()?.is_file()
                    || (name != "compute.wasm"
                        && name != "package.json"
                        && !name.to_str().is_some_and(|n| files.contains_key(n)))
                {
                    return Err(format!(
                        "SDK output contains another file: {}",
                        entry.path().display()
                    )
                    .into());
                }
            }
            use rustix::fs::{CWD, RenameFlags, renameat_with};
            #[expect(
                clippy::disallowed_methods,
                reason = "durable exchange by hand: the refused durable_publish synced the stage, parent synced below"
            )]
            renameat_with(CWD, stage.path(), CWD, out, RenameFlags::EXCHANGE)?;
            hirsel_durable_publish::sync_dir(parent)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}
