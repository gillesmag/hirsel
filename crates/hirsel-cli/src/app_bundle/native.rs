//! The toolchain's own compiler behind [`Builder`].
use super::{Builder, Unit};
use hirsel_cli_args::{Action, CompilerOption, Invocation, Request};
use std::path::{Path, PathBuf};
use std::process::Command;

const IMAGE_WORKER: &str = "--build-app-image";
const IMAGE_CHILD: &str = "HIRSEL_APP_IMAGE_CHILD";
const ASSET: &str = "--asset";
const CEILING: &str = "--ceiling";
const PACKAGE_STORE: &str = "--package-store";
/// The package source flags an image build takes from the bundling command, in this order.
const PACKAGE_MODES: [&str; 3] = ["--locked", "--offline", "--frozen"];

/// Builds each image with the running toolchain's package compiler, and ships the running
/// `hirsel` as the launcher of a host-target bundle.
pub struct Native {
    hirsel: PathBuf,
    /// The bundling command's package source flags, with an absolute `--package-store`.
    packages: Vec<String>,
    scratch: tempfile::TempDir,
    count: usize,
}

impl Native {
    pub fn current(packages: Vec<String>) -> std::io::Result<Self> {
        // Fail closed even if an image child is ever routed through App discovery again.
        if std::env::var_os(IMAGE_CHILD).is_some() {
            return Err(std::io::Error::other(
                "an App image cannot build another bundle",
            ));
        }
        Ok(Self {
            hirsel: std::env::current_exe()?,
            packages,
            scratch: tempfile::tempdir()?,
            count: 0,
        })
    }
}

impl Builder for Native {
    fn image(&mut self, unit: &Unit<'_>) -> Result<Vec<u8>, String> {
        self.count += 1;
        let output = self.scratch.path().join(format!("image-{}", self.count));
        let mut command = build_command(&self.hirsel, &self.packages, unit, &output)?;
        let status = command
            .status()
            .map_err(|e| format!("{}: hirsel build: {e}", unit.key))?;
        if !status.success() {
            return Err(format!("{}: hirsel build failed: {status}", unit.key));
        }
        std::fs::read(&output).map_err(|e| format!("{}: {e}", unit.key))
    }

    fn launcher(&mut self, target: &str) -> Result<Vec<u8>, String> {
        if target != hirsel_core_driver::host::HOST_TARGET.triple() {
            return Err(format!(
                "a bundle for {target} needs that target's hirsel-launcher release asset"
            ));
        }
        std::fs::read(&self.hirsel).map_err(|e| format!("launcher: {e}"))
    }
}

/// A selected package may be the App root itself. Compile it exactly once, without
/// discovering app.hirsel or making another member selection.
pub(crate) fn image_request(args: &[String]) -> Result<Option<Request<CompilerOption>>, String> {
    let Some((worker, args)) = args.split_first() else {
        return Ok(None);
    };
    if worker != IMAGE_WORKER {
        return Ok(None);
    }
    let invalid = "invalid App image build request";
    let [package, target_flag, _, out_flag, _, rest @ ..] = args else {
        return Err(invalid.into());
    };
    // The one shape `build_command` writes: an optional absolute `--package-store`, the
    // package modes in order, an optional `--entry`, any `--asset` slots, an optional
    // `--ceiling`, then an optional `--grant`. The slots and the ceiling are the worker's own
    // and no flag spells them.
    let mut build = std::iter::once("build".to_owned())
        .chain(args[..5].iter().cloned())
        .collect::<Vec<_>>();
    let mut rest = rest;
    if let [flag, store, tail @ ..] = rest
        && flag == PACKAGE_STORE
    {
        if !Path::new(store).is_absolute() {
            return Err(invalid.into());
        }
        build.extend([flag.clone(), store.clone()]);
        rest = tail;
    }
    for mode in PACKAGE_MODES {
        if let [flag, tail @ ..] = rest
            && flag == mode
        {
            build.push(flag.clone());
            rest = tail;
        }
    }
    if let [flag, entry, tail @ ..] = rest
        && flag == "--entry"
    {
        build.extend([flag.clone(), entry.clone()]);
        rest = tail;
    }
    let mut private = Vec::new();
    while let [flag, slot, tail @ ..] = rest
        && flag == ASSET
    {
        private.push(CompilerOption::AppImageAsset(slot.clone()));
        rest = tail;
    }
    if let [flag, ceiling, tail @ ..] = rest
        && flag == CEILING
    {
        private.push(CompilerOption::AppImageCeiling(ceiling.clone()));
        rest = tail;
    }
    if !Path::new(package).is_absolute()
        || target_flag != "--target"
        || out_flag != "-o"
        || !(rest.is_empty() || matches!(rest, [flag, _] if flag == "--grant"))
    {
        return Err(invalid.into());
    }
    build.extend(rest.iter().cloned());
    match hirsel_cli_args::parse(build)? {
        Action::Invoke(Invocation::Compiler(mut request)) => {
            request.options.extend(private);
            Ok(Some(request))
        }
        _ => Err(invalid.into()),
    }
}

/// The bundling command's package source flags as an image build takes them: the store made
/// absolute, since an image build may run from its staged installation root.
pub fn package_flags(
    store: Option<&Path>,
    (locked, offline, frozen): (bool, bool, bool),
) -> std::io::Result<Vec<String>> {
    let mut flags = Vec::new();
    if let Some(store) = store {
        flags.push(PACKAGE_STORE.to_owned());
        flags.push(std::path::absolute(store)?.to_string_lossy().into_owned());
    }
    for (mode, set) in PACKAGE_MODES.into_iter().zip([locked, offline, frozen]) {
        if set {
            flags.push(mode.to_owned());
        }
    }
    Ok(flags)
}

/// The one-shot package compiler for a selected member or helper.
pub(super) fn build_command(
    hirsel: &Path,
    packages: &[String],
    unit: &Unit<'_>,
    output: &Path,
) -> Result<Command, String> {
    let mut command = hirsel_cli_launcher::compiler_command(hirsel);
    // The bundling command may itself be a resident compiler's request: a nested build
    // routed back to that resident would wait behind its own parent. The child's report
    // goes to stderr so the command's stdout carries only its own result.
    command
        .env(crate::resident::NO_RESIDENT_VARIABLE, "1")
        .env(IMAGE_CHILD, "1")
        .stdout(std::io::stderr())
        .arg(IMAGE_WORKER)
        .arg(&unit.package)
        .args(["--target", unit.target, "-o"])
        .arg(output)
        .args(packages);
    if let Some(entry) = unit.entry {
        command.args(["--entry", entry]);
    }
    for slot in unit.assets {
        command.args([ASSET, slot]);
    }
    if let Some(ceiling) = unit.ceiling {
        // `app.grants` rows never hold a newline: the plan splits its ceiling on them.
        command.args([CEILING, &ceiling.join("\n")]);
    }
    if let Some(exec) = unit.exec {
        // The build seals the policy digest from its working directory, the staged
        // installation root, and binds no root: every launch reads the policy beneath the
        // root of the running image instead.
        command
            .current_dir(exec.root)
            .arg("--grant")
            .arg(exec.grant().map_err(|e| format!("{}: {e}", unit.key))?);
    }
    Ok(command)
}
