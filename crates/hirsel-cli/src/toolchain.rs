use hirsel_core_driver::{
    Link, NativeStop,
    installation::{self, Flavour, Installed, MissingInstalledLinkInput, Observation},
};
use hirsel_core_ids::launch::TestSweep;
use hirsel_core_layout::Target;
use hirsel_distribution::{Identity, Install, STANDALONE_INSTALLER};
use hirsel_pkg::installed::PackageRefusal;
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};

enum Refusal<'a> {
    NoSupplier {
        package: &'a hirsel_pkg::package_content::Id,
        executable: Option<&'a Path>,
    },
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
            Self::NoSupplier {
                package,
                executable,
            } => {
                let installed =
                    executable.and_then(|path| Installed::discover(path).ok().flatten());
                let mut searched = installed.as_ref().map_or_else(
                    || searched_prefixes(executable),
                    |installed| installed.root.display().to_string(),
                );
                if let Some(executable) = executable
                    && let Ok(install) = observe_install(executable, installed.as_ref(), false)
                    && let Some((_, receipt)) = install.receipt
                {
                    use std::fmt::Write;
                    let _ = write!(searched, " (toolchain_sha256 {})", receipt.archive_sha256);
                }
                format!(
                    "no toolchain supplier for {package} in {searched}. {}.",
                    install()
                )
            }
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

pub(crate) fn observe_install(
    executable: &Path,
    installed: Option<&Installed>,
    query_managers: bool,
) -> io::Result<Install> {
    let metadata = hirsel_host_tools::compiler_executable_metadata(executable)?;
    Ok(Install::observe(
        &Identity {
            executable,
            executable_metadata: &metadata,
            registered_root: installed.map(|installed| installed.root.as_path()),
            version: installation::version()?,
            target: hirsel_core_driver::host::HOST_TARGET.triple(),
        },
        query_managers,
    ))
}

fn searched_prefixes(executable: Option<&Path>) -> String {
    let prefixes = executable
        .into_iter()
        .flat_map(installation::registration_paths)
        .filter_map(|path| path.parent().map(|prefix| prefix.display().to_string()))
        .collect::<Vec<_>>();
    if prefixes.is_empty() {
        "the installed prefix (compiler path unavailable)".into()
    } else {
        prefixes.join(" or ")
    }
}

pub(crate) fn no_supplier(package: &hirsel_pkg::package_content::Id) -> String {
    Refusal::NoSupplier {
        package,
        executable: hirsel_host_tools::compiler_executable().ok().as_deref(),
    }
    .render()
}

pub(crate) fn diagnostic(error: &(dyn Error + 'static)) -> String {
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
            PackageRefusal::MissingArchive { package, path } => Refusal::MissingInstalledInput {
                input: &format!("archive for {package}"),
                path,
            }
            .render(),
        };
    }
    error.to_string()
}

pub(crate) fn require_installation(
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

pub(crate) fn native_target(target: &str) -> Result<Target, String> {
    Target::from_triple(target).ok_or_else(|| Refusal::UnsupportedTarget(target).render())
}

pub(crate) fn installed_input(path: PathBuf, input: &str) -> io::Result<PathBuf> {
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

pub(crate) fn installed_link(installed: &Installed, target: &str) -> io::Result<Link> {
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

pub(crate) fn link(
    cc: Option<PathBuf>,
    installed: Option<&Installed>,
    target: &str,
) -> io::Result<Link> {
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

pub(crate) fn installed_runtime(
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

pub(crate) fn runtime(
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
