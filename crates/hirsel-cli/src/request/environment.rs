use hirsel_core_driver::installation::{
    DOCS_URL, Environment, Flavour, Installed, Observation, version,
};
use hirsel_host_tools::compiler_executable;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) fn libraries(
    explicit: Option<&Path>,
    checkout_sources: bool,
    bundled: bool,
) -> Option<&Path> {
    // Only `--source-core`/`--source-std` take sources from a checkout under
    // the working directory. Installed compilers and `inspect --core`/`--std`
    // use the bundled libraries: a checkout of another revision would feed
    // core declarations this compiler's lowering was not built for.
    explicit.or_else(|| {
        ((checkout_sources || !bundled) && Path::new("core/std").is_dir())
            .then_some(Path::new("core"))
    })
}

pub(super) fn store(explicit: Option<PathBuf>, install: Option<&Path>, dir: &Path) -> PathBuf {
    explicit
        .or_else(|| install.map(|root| root.join("core-packages")))
        .unwrap_or_else(|| hirsel_core_driver::store::default_path(dir))
}

pub(super) fn core_product(explicit: Option<PathBuf>) -> io::Result<PathBuf> {
    match explicit {
        Some(path) => Ok(path),
        None => Ok(hirsel_pkg::user_config::cache_root()?.join("core-packages")),
    }
}

fn label(flavour: Flavour) -> &'static str {
    if flavour.embedded {
        return "embed runtime";
    }
    match (flavour.observation, flavour.record) {
        (Observation::None, false) => "runtime",
        (Observation::None, true) => "recording runtime",
        (Observation::Prof, false) => "profiling runtime",
        (Observation::Prof, true) => "profiling recording runtime",
        (Observation::Observed, false) => "charge observation runtime",
        (Observation::Observed, true) => "charge observation recording runtime",
    }
}

pub(super) fn print_version(compiler: hirsel_core_ids::CompilerIdentity) -> io::Result<()> {
    let executable = compiler_executable()?;
    let installed = Installed::discover(&executable)?;
    let compiler = compiler.0;
    println!("hirsel {}", version()?);
    println!("compiler {compiler}");
    println!("docs {DOCS_URL}");
    if let Some(installed) = installed {
        for (flavour, target, archive) in installed.runtimes() {
            let identity = archive
                .parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .ok_or_else(|| io::Error::other("installed runtime path has no identity"))?;
            println!("{} {target} {identity}", label(flavour));
        }
    }
    Ok(())
}
pub(super) fn report(
    compiler: hirsel_core_ids::CompilerIdentity,
    executable: &Path,
    installed: Option<&Installed>,
    cache: Option<PathBuf>,
    target: &str,
    runtime: Option<&Path>,
    json: bool,
) -> io::Result<()> {
    let recording_runtime =
        installed.and_then(|installed| installed.runtime(target, Flavour::RECORDING));
    let report = hirsel_core_driver::installation::environment(
        compiler,
        executable,
        installed,
        &core_product(cache)?,
        target,
        runtime,
        recording_runtime.as_deref(),
    )?;
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print_environment(&report);
    }
    Ok(())
}

fn print_environment(report: &Environment) {
    println!("version: {}", report.version);
    println!("docs: {}", report.docs);
    println!("compiler: {}", report.executable.display());
    println!(
        "installed root: {}",
        report
            .installed_root
            .as_ref()
            .map_or_else(|| "none".to_owned(), |p| p.display().to_string())
    );
    println!("package cache: {}", report.package_cache.display());
    println!("target: {}", report.target);
    println!(
        "runtime: {}",
        report.runtime.as_ref().map_or_else(
            || "none; select --runtime".to_owned(),
            |p| p.display().to_string()
        )
    );
    println!(
        "recording runtime: {}",
        report.recording_runtime.as_ref().map_or_else(
            || "none; select --runtime".to_owned(),
            |p| p.display().to_string()
        )
    );
    for (label, archive) in [
        ("profiling runtime", &report.prof_runtime),
        (
            "profiling recording runtime",
            &report.prof_recording_runtime,
        ),
        ("charge observation runtime", &report.observed_runtime),
        (
            "charge observation recording runtime",
            &report.observed_recording_runtime,
        ),
    ] {
        println!(
            "{label}: {}",
            archive
                .as_ref()
                .map_or_else(|| "none".to_owned(), |p| p.display().to_string())
        );
    }
}
