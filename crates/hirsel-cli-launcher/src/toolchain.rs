use hirsel_core_driver::{
    Link, NativeStop,
    installation::{self, Flavour, Installed, MissingInstalledLinkInput, Observation},
};
use hirsel_core_ids::launch::TestSweep;
use hirsel_core_layout::Target;
use hirsel_distribution::STANDALONE_INSTALLER;
use hirsel_pkg::installed::PackageRefusal;
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};

enum Refusal<'a> {
    NoRegistration {
        request: &'a str,
        executable: Option<&'a Path>,
        alternative: &'a str,
    },
    MissingInstalledInput {
        input: &'a str,
        path: &'a Path,
    },
    MissingLinkInput(&'a MissingInstalledLinkInput),
    NoInstalledLink {
        target: &'a str,
        root: &'a Path,
    },
    NoLinkDriver(&'a str),
    MissingLinkDriver(&'a Path),
    NoRuntime {
        archive: &'a str,
        target: &'a str,
        shipped: bool,
        allow_override: bool,
    },
    MissingExplicitRuntime {
        archive: &'a str,
        path: &'a Path,
    },
    UnsupportedTarget(&'a str),
}

impl Refusal<'_> {
    fn render(self) -> String {
        let install = || format!("Install the Hirsel toolchain with `{STANDALONE_INSTALLER}`");
        let reinstall = || format!("Reinstall the Hirsel toolchain with `{STANDALONE_INSTALLER}`");
        match self {
            Self::NoRegistration {
                request,
                executable,
                alternative,
            } => {
                let expected = executable
                    .into_iter()
                    .flat_map(installation::registration_paths)
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" or ");
                let location = if expected.is_empty() {
                    " beside the compiler".into()
                } else {
                    format!(" at {expected}")
                };
                format!(
                    "{request} needs the toolchain registration{location}. {}{alternative}.",
                    install()
                )
            }
            Self::MissingInstalledInput { input, path } => format!(
                "the installed {input} is missing at {}. {}.",
                path.display(),
                reinstall(),
            ),
            Self::MissingLinkInput(input) => format!("{input}. {}.", reinstall()),
            Self::NoInstalledLink { target, root } => format!(
                "the toolchain at {} has no link recipe for {target}. {}.",
                root.display(),
                reinstall(),
            ),
            Self::NoLinkDriver(target) => format!(
                "no link driver for {target}. {}, pass --cc /path/to/clang, or set LLVM_SYS_231_PREFIX to an LLVM 23.1 installation with bin/clang.",
                install(),
            ),
            Self::MissingLinkDriver(path) => format!(
                "the selected link driver {} is missing. Pass --cc with the path to an installed clang.",
                path.display(),
            ),
            Self::NoRuntime {
                archive,
                target,
                shipped,
                allow_override,
            } => {
                let cause = format!("no {archive} for {target}");
                match (shipped, allow_override) {
                    (true, true) => format!(
                        "{cause}. {}, or pass --runtime with a {archive}.",
                        install()
                    ),
                    (true, false) => format!("{cause}. {}.", reinstall()),
                    (false, true) => format!("{cause}. Pass --runtime with a {archive}."),
                    (false, false) => cause,
                }
            }
            Self::MissingExplicitRuntime { archive, path } => format!(
                "the requested {archive} is missing at {}. Pass --runtime with an existing archive.",
                path.display(),
            ),
            Self::UnsupportedTarget(target) => format!("unsupported target `{target}`"),
        }
    }
}

use hirsel_cli_package::toolchain::no_supplier;
pub use hirsel_cli_package::toolchain::observe_install;

pub fn diagnostic(error: &(dyn Error + 'static)) -> String {
    let inner = match error.downcast_ref::<NativeStop>() {
        Some(NativeStop::Input(input)) => input.get_ref(),
        _ => error
            .downcast_ref::<io::Error>()
            .and_then(io::Error::get_ref),
    };
    if let Some(input) = inner.and_then(|inner| inner.downcast_ref::<MissingInstalledLinkInput>()) {
        return Refusal::MissingLinkInput(input).render();
    }
    if let Some(refusal) = inner.and_then(|inner| inner.downcast_ref::<PackageRefusal>()) {
        return match refusal {
            PackageRefusal::NoSupplier(package) => no_supplier(package),
            PackageRefusal::NoRegistration(package) => Refusal::NoRegistration {
                request: &package.to_string(),
                executable: hirsel_host_tools::compiler_executable().ok().as_deref(),
                alternative: "",
            }
            .render(),
            PackageRefusal::MissingArchive { .. } => format!(
                "{refusal}. Restore the archive from the build that supplied this toolchain."
            ),
        };
    }
    error.to_string()
}

pub fn require_installation(
    executable: &Path,
    request: &str,
    alternative: &str,
) -> io::Result<Installed> {
    Installed::discover(executable)?.ok_or_else(|| {
        io::Error::other(
            Refusal::NoRegistration {
                request,
                executable: Some(executable),
                alternative,
            }
            .render(),
        )
    })
}

/// The installation this executable belongs to and the options it assembles a release for
/// `target` with: the registered runtime, link inputs and platform pack, and the native
/// codegen profile of `backend`, writing the artifact to `output`. Launcher assembly and the
/// deploy-time template audit assemble with the same options.
pub fn assembly_options(
    identity: hirsel_core_ids::CompilerIdentity,
    request: &str,
    target: &str,
    backend: hirsel_core_ir::release_recipe::Backend,
    recording: bool,
    output: PathBuf,
) -> Result<(Installed, hirsel_core_driver::NativeOptions), String> {
    let text = |e: io::Error| e.to_string();
    let executable = hirsel_host_tools::compiler_executable().map_err(text)?;
    native_target(target)?;
    let installed = require_installation(&executable, request, "").map_err(text)?;
    let flavour = Flavour {
        record: recording,
        ..Flavour::PLAIN
    };
    let runtime = installed_runtime(&installed, target, flavour).map_err(text)?;
    let link = installed_link(&installed, target).map_err(text)?;
    let mut native = hirsel_core_driver::NativeOptions::development(
        identity,
        target.to_owned(),
        runtime,
        link,
        output,
        hirsel_store::collect::user().map_err(text)?,
    );
    native.registered_runtime_digest = installed
        .registered_runtime_digest(target, flavour)
        .map_err(text)?;
    native.platform = installed.platform_pack(identity, target).map_err(text)?;
    native.codegen = hirsel_core_ids::CodegenProfile::native_default(
        backend == hirsel_core_ir::release_recipe::Backend::Llvm,
    );
    native.recording = recording;
    Ok((installed, native))
}

/// PACK-7 for a fixed class template before it reaches a host: assemble the packed module a
/// pack host would serve the stored template `recipe` from, with this installation, and
/// return the refusal the host's class approval would give when its import table leaves the
/// serving pool's mask (`check_serving_pack7`, the single rule both apply). A template the
/// selection rule serves in a dedicated process has no packed module and passes.
///
/// Only that refusal is a verdict. When this installation cannot assemble for the template's
/// target, or assembly fails for any other reason, the host's approval stays the only check
/// and the result is `Ok(false)` (unchecked); `Ok(true)` means the packed module was checked.
pub fn template_pack7(
    identity: hirsel_core_ids::CompilerIdentity,
    store: &hirsel_core_driver::code_store::CodeStore,
    recipe: hirsel_core_ids::ContentHash,
    launch: &hirsel_core_ir::release_recipe::Launch,
    limits: &hirsel_core_driver::code_admission::AdmissionLimits,
) -> Result<bool, String> {
    if launch.target != hirsel_core_driver::host::HOST_TARGET.triple() {
        return Ok(false);
    }
    let Ok(scratch) = tempfile::tempdir() else {
        return Ok(false);
    };
    let Ok((_, options)) = assembly_options(
        identity,
        "template audit",
        &launch.target,
        launch.backend,
        false,
        scratch.path().join("module"),
    ) else {
        return Ok(false);
    };
    match hirsel_core_driver::native::recipe_build::packed_module(store, recipe, limits, &options) {
        Err(stop @ NativeStop::Pack7 { .. }) => Err(stop.to_string()),
        Err(_) => Ok(false),
        Ok(_) => Ok(true),
    }
}

pub fn native_target(target: &str) -> Result<Target, String> {
    Target::from_triple(target).ok_or_else(|| Refusal::UnsupportedTarget(target).render())
}

pub fn installed_input(path: PathBuf, input: &str) -> io::Result<PathBuf> {
    present(&path, || {
        Refusal::MissingInstalledInput { input, path: &path }.render()
    })?;
    Ok(path)
}

fn present(path: &Path, missing: impl FnOnce() -> String) -> io::Result<()> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io::Error::new(
            error.kind(),
            format!("{}: {error}", path.display()),
        )),
        _ => Err(io::Error::new(io::ErrorKind::NotFound, missing())),
    }
}

pub fn installed_link(installed: &Installed, target: &str) -> io::Result<Link> {
    let recipe = installed.link(target).ok_or_else(|| {
        io::Error::other(
            Refusal::NoInstalledLink {
                target,
                root: &installed.root,
            }
            .render(),
        )
    })?;
    installed_input(recipe, &format!("link recipe for {target}")).map(Link::Installed)
}

pub fn link(cc: Option<PathBuf>, installed: Option<&Installed>, target: &str) -> io::Result<Link> {
    match (cc, installed) {
        (Some(cc), _) => link_driver(&cc),
        (None, Some(installed)) => installed_link(installed, target),
        (None, None) => {
            let pinned = std::env::var_os("LLVM_SYS_231_PREFIX")
                .map(|prefix| PathBuf::from(prefix).join("bin/clang"))
                .ok_or_else(|| io::Error::other(Refusal::NoLinkDriver(target).render()))?;
            link_driver(&pinned)
        }
    }
}

fn link_driver(path: &Path) -> io::Result<Link> {
    hirsel_core_driver::link_driver(path)
        .map(Link::Driver)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                io::Error::new(error.kind(), Refusal::MissingLinkDriver(path).render())
            } else {
                error
            }
        })
}

/// Before any recipe is admitted, hold this launcher's registered host
/// runtime archive to the digest its registration recorded.
pub(crate) fn check_registered_runtime(recording: bool) -> io::Result<()> {
    let executable = hirsel_host_tools::compiler_executable()?;
    let Some(installed) = Installed::discover(&executable)? else {
        return Ok(());
    };
    installed.check_registered_runtime(
        hirsel_core_driver::host::HOST_TARGET.triple(),
        Flavour {
            record: recording,
            ..Flavour::PLAIN
        },
    )
}

pub fn installed_runtime(
    installed: &Installed,
    target: &str,
    flavour: Flavour,
) -> io::Result<PathBuf> {
    runtime(
        installed.runtime(target, flavour).as_deref(),
        target,
        flavour,
        false,
        None,
        false,
        false,
    )
}

pub fn runtime(
    runtime: Option<&Path>,
    target: &str,
    flavour: Flavour,
    charge_observation: bool,
    test_sweep: Option<TestSweep>,
    explicit_runtime: bool,
    allow_override: bool,
) -> io::Result<PathBuf> {
    let archive = match test_sweep {
        Some(TestSweep::Admission) => "admission sweep runtime archive",
        Some(TestSweep::Io) => "I/O sweep runtime archive",
        None => match (
            flavour.observation,
            charge_observation,
            flavour.record,
            flavour.embedded,
        ) {
            (Observation::Prof, true, _, _) => {
                "combined profiling and charge observation runtime archive"
            }
            (_, true, true, _) => "charge observation runtime archive with recording",
            (_, true, false, _) => "charge observation runtime archive",
            (Observation::Prof, false, true, _) => "profiling runtime archive with recording",
            (Observation::Prof, false, false, _) => "profiling runtime archive",
            (_, false, true, _) => "recording runtime archive",
            (_, false, false, true) => "embed runtime archive",
            (_, false, false, false) => "core runtime archive",
        },
    };
    let observe = flavour.observation == Observation::Prof;
    let runtime = runtime.ok_or_else(|| {
        io::Error::other(
            Refusal::NoRuntime {
                archive,
                target,
                shipped: !(observe && charge_observation)
                    && installation::check_runtime_slot(target, flavour).is_ok(),
                allow_override,
            }
            .render(),
        )
    })?;
    if explicit_runtime {
        present(runtime, || {
            Refusal::MissingExplicitRuntime {
                archive,
                path: runtime,
            }
            .render()
        })?;
        let bytes = installation::read_runtime_archive(runtime)?;
        installation::check_runtime(runtime, &bytes, flavour.record)?;
        if let Some(sweep) = test_sweep {
            let symbol: &[u8] = match sweep {
                TestSweep::Admission => b"hirsel_core_test_inline_admission",
                TestSweep::Io => b"hirsel_core_test_io_sweep",
            };
            if !installation::archive_defines_symbol(&bytes, symbol) {
                return Err(io::Error::other(format!(
                    "--fail-each {} requires a runtime with {} probes: {}",
                    sweep.name(),
                    sweep.name(),
                    runtime.display()
                )));
            }
        }
        if observe && !installation::archive_defines_symbol(&bytes, b"hirsel_core_prof_runtime") {
            return Err(io::Error::other(format!(
                "this profile requires a profiling runtime archive: {}",
                runtime.display()
            )));
        }
        if charge_observation
            && !installation::archive_defines_symbol(&bytes, b"hirsel_core_observe_charge")
        {
            return Err(io::Error::other(format!(
                "--logical-charge-report requires a charge observation runtime archive: {}",
                runtime.display()
            )));
        }
        Ok(runtime.to_owned())
    } else {
        installed_input(runtime.to_owned(), &format!("{archive} for {target}"))
    }
}
