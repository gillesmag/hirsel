//! Installation evidence included in package supplier refusals.
use hirsel_core_driver::installation::{self, Installed};
use hirsel_distribution::{Identity, Install, STANDALONE_INSTALLER};
use std::{io, path::Path};

pub fn observe_install(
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

pub fn no_supplier(package: &hirsel_pkg::package_content::Id) -> String {
    let executable = hirsel_host_tools::compiler_executable().ok();
    let executable = executable.as_deref();
    let installed = executable.and_then(|path| Installed::discover(path).ok().flatten());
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
        format_args!("Install the Hirsel toolchain with `{STANDALONE_INSTALLER}`")
    )
}
