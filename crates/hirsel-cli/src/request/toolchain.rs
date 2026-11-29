use hirsel_core_driver::{
    Link,
    installation::{self, Flavour, Installed, Observation},
};
use std::path::{Path, PathBuf};

pub(super) fn link(
    cc: Option<PathBuf>,
    installed: Option<&Installed>,
    target: &str,
    directory: &Path,
) -> Result<Link, Box<dyn std::error::Error>> {
    let pinned =
        || std::env::var_os("LLVM_SYS_231_PREFIX").map(|p| PathBuf::from(p).join("bin/clang"));
    match (cc, installed) {
        (Some(cc), _) => Ok(Link::Driver(hirsel_core_driver::link_driver(&cc)?)),
        (None, Some(installed)) => Ok(Link::Installed(installed.link(target).ok_or_else(
            || format!("this installation has no {target} runtime; install one with std-product --install --runtime --target {target} --link-kit, or pass --cc"),
        )?)),
        (None, None) => Ok(Link::Driver(hirsel_core_driver::link_driver(&pinned().ok_or_else(|| format!(
            "{}: no link driver for {target}. Install the Hirsel toolchain for this target, pass --cc /path/to/clang, or set LLVM_SYS_231_PREFIX to an LLVM 23.1 installation with bin/clang",
            directory.display()
        ))?)?)),
    }
}

pub(super) fn runtime(
    runtime: Option<&Path>,
    target: &str,
    flavour: Flavour,
    charge_observation: bool,
    explicit_runtime: bool,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let observe = flavour.observation == Observation::Prof;
    let needs_recording = flavour.record;
    let archive = runtime.ok_or_else(|| {
        if observe && charge_observation {
            format!("no combined profiling and charge observation runtime archive for {target}; pass --runtime with a combined archive")
        } else if charge_observation {
            let mode = if needs_recording { " with recording" } else { "" };
            format!("no charge observation runtime archive{mode} for {target}; pass --runtime with a charge observation archive{mode}")
        } else if observe {
            format!("no profiling runtime archive for {target}; pass --runtime with a profiling archive")
        } else if needs_recording {
            format!("no recording runtime archive for {target}; pass --runtime with a recording archive")
        } else if flavour.embedded {
            "build --emit staticlib requires an embed runtime slot or --runtime <embed runtime archive>".into()
        } else {
            "build/run/test requires --runtime <core runtime archive>".into()
        }
    })?;
    if explicit_runtime {
        let bytes = installation::read_runtime_archive(archive)?;
        installation::check_runtime(archive, &bytes, needs_recording)?;
        if observe && !installation::archive_defines_symbol(&bytes, b"hirsel_core_prof_runtime") {
            return Err(format!(
                "this profile requires a profiling runtime archive: {}",
                archive.display()
            )
            .into());
        }
        if charge_observation
            && !installation::archive_defines_symbol(&bytes, b"hirsel_core_observe_charge")
        {
            return Err(format!(
                "--logical-charge-report requires a charge observation runtime archive: {}",
                archive.display()
            )
            .into());
        }
    }
    Ok(archive.to_owned())
}
