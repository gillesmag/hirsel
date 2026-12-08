use hirsel_config_schema::install_layout;
use hirsel_core_driver::installation::{
    DOCS_URL, Environment, Flavour, Installed, Observation, version,
};
use hirsel_host_tools::compiler_executable;
use std::{
    io,
    path::{Path, PathBuf},
};

// The unbundled fallback can find core and std in the working directory. Workspace
// provenance uses this with the invoker's explicit library or checkout selection.
pub(super) fn libraries(explicit: Option<&Path>, checkout_sources: bool) -> Option<&Path> {
    explicit.or_else(|| {
        (checkout_sources && Path::new("core/std").is_dir()).then_some(Path::new("core"))
    })
}

pub(super) fn store(
    command: &str,
    explicit: Option<PathBuf>,
    install: Option<&Path>,
) -> io::Result<(PathBuf, hirsel_core_driver::Store)> {
    use hirsel_core_driver::Store;
    let product = matches!(command, "image" | "core-product" | "std-product");
    let default_store = explicit.is_none() && install.is_none();
    let path = store_path(explicit, install)?;
    if product && default_store {
        // The products live in the content store's root, so they hold
        // its lock for `cache clean`.
        let store = Store::cas(&path)?;
        let path = path.join(if command == "image" {
            "products/image"
        } else {
            "products"
        });
        let products = store.product_within(&path)?;
        return Ok((path, products));
    }
    let store = if install.is_some() || product {
        Store::new(&path)?
    } else {
        Store::cas(&path)?
    };
    Ok((path, store))
}

pub(super) fn configure_source(
    invocation: &mut hirsel_cli_args::Request<super::Opt>,
    command: &str,
    config: &hirsel_config_schema::user_v1::Config,
) {
    use super::Opt;
    use crate::launch_settings::{SCHEMA_DEPTH, SCHEMA_NODES};
    if matches!(command, "check" | "build" | "run")
        && let Some(data) = config.host.as_ref().and_then(|host| host.data.as_ref())
    {
        for (field, value) in [
            (SCHEMA_NODES, data.schema_nodes),
            (SCHEMA_DEPTH, data.schema_depth),
        ] {
            if let Some(value) = value {
                invocation
                    .options
                    .push(Opt::Setting(format!("{}={value}", field.key)));
            }
        }
    }
}

pub(super) fn store_path(explicit: Option<PathBuf>, install: Option<&Path>) -> io::Result<PathBuf> {
    match (explicit, install) {
        (Some(path), _) => Ok(path),
        (_, Some(install)) => Ok(install.join(install_layout::PACKAGES)),
        _ => hirsel_config_schema::user_config::compiler_store(),
    }
}

pub(super) fn core_product(explicit: Option<PathBuf>) -> io::Result<PathBuf> {
    match explicit {
        Some(path) => Ok(path),
        None => Ok(hirsel_config_schema::user_config::compiler_store()?.join("products")),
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
        let mut env = hirsel_cli_output::Envelope::read("env");
        env.set_result(serde_json::to_value(&report)?);
        env.render(true);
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
