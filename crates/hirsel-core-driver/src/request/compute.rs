//! Parse the freestanding product before opening source, output or toolchain inputs.
use super::*;
use crate::compute::{ComputeKit, ComputeProfile};
use hirsel_core_ids::DefPath;
use hirsel_pkg::package_dir::{Grants, PackageDir};
use hirsel_pkg::package_lock::{Lock, Mode};
use hirsel_pkg::package_resolve::Resolution;
use hirsel_pkg::package_store::PackageStore;
use hirsel_pkg::package_workspace::Workspace;
use sha2::{Digest, Sha256};
use std::fs;

pub(super) const TARGET: &str = "wasm32-unknown-unknown";
type Error = Box<dyn std::error::Error>;

pub(super) fn sdk(request: Request<crate::cli::SdkOption>) -> Result<(), Error> {
    use crate::cli::SdkOption as S;
    let mut options = Vec::new();
    for opt in request.options {
        options.push(match opt {
            S::Output(v) => Opt::Output(v),
            S::Entry(v) => Opt::Entry(v),
            S::Target(v) => Opt::Target(v),
            S::Backend(v) => Opt::Backend(v),
            S::Libraries(v) => Opt::Libraries(v),
            S::Store(v) => Opt::Store(v),
            S::PackageStore(v) => Opt::PackageStore(v),
            S::Locked => Opt::Locked,
            S::Frozen => Opt::Frozen,
            S::Release => Opt::Release,
            S::SourceStd => Opt::SourceStd,
            S::SourceCore => Opt::SourceCore,
            other => return Err(format!("sdk ts: unsupported compute option {other:?}").into()),
        });
    }
    build(request.positional, options, true)
}

pub(super) fn build(directory: Option<String>, options: Vec<Opt>, sdk: bool) -> Result<(), Error> {
    let mut roots = Vec::new();
    let (mut output, mut libraries, mut store, mut packages) = (None, None, None, None);
    let mut mode = Mode::Update;
    let mut source = false;
    for opt in options {
        match opt {
            Opt::Target(v) if v == TARGET => {}
            Opt::Emit(v) if !sdk && v == "wasm" => {}
            Opt::Backend(v) if v == "llvm" => {}
            Opt::Release => {}
            Opt::SourceStd | Opt::SourceCore => source = true,
            Opt::Output(v) => output = Some(PathBuf::from(v)),
            Opt::Libraries(v) => libraries = Some(PathBuf::from(v)),
            Opt::Store(v) => store = Some(PathBuf::from(v)),
            Opt::PackageStore(v) => packages = Some(PathBuf::from(v)),
            Opt::Locked if mode != Mode::Frozen => mode = Mode::Locked,
            Opt::Locked => {}
            Opt::Frozen => mode = Mode::Frozen,
            Opt::Entry(v) => {
                let root = DefPath::from_full(&v)
                    .ok_or("compute --entry requires a full definition path")?;
                if roots.contains(&root) {
                    return Err(format!("duplicate compute entry {root}").into());
                }
                roots.push(root);
            }
            other => return Err(format!("unsupported compute build option {other:?}").into()),
        }
    }
    if roots.is_empty() {
        return Err("compute requires at least one --entry".into());
    }
    let output = match output {
        Some(path) => path,
        None if sdk => return Err("sdk ts requires --output DIR".into()),
        None => "program.wasm".into(),
    };
    let dir = Path::new(directory.as_deref().unwrap_or("."));
    let mut app = if let Some(workspace) = Workspace::discover(dir)? {
        let member = workspace.selected()?.clone();
        let resolution = Resolution::resolve(
            workspace,
            PackageStore::with_transport(packages, mode.transport()),
            mode == Mode::Frozen,
        )?;
        Lock::compare(&resolution, mode)?.commit(&resolution.workspace)?;
        resolution.package_dir(&member, false, crate::installation::installed_packages)?
    } else {
        mode.require_workspace("the directory convention")?;
        PackageDir::convention(dir)?
    };
    let mut grants = Grants::default();
    app.program_grants("build", &mut grants)?;
    if !grants.is_empty() || app.launch.recording == Some(true) {
        return Err("compute forbids launch grants and recording".into());
    }
    if source && libraries.is_none() {
        libraries = Some("core".into());
    }
    let package = app.package.package.clone();
    let store = store.unwrap_or_else(|| crate::store::default_path(dir));
    let mut request = CheckRequest::from_app(app, libraries.as_deref(), &store)?;
    if !request
        .inputs
        .packages
        .iter()
        .any(|p| p.package == crate::package("std"))
    {
        request.inputs.packages.push(match &libraries {
            Some(root) => CheckRequest::source_std(&root.join("std"))?,
            None => crate::PackageProduct::bundled_std_manifest(Path::new("core/std")),
        });
    }
    request.entry = None;
    let kit = kit()?;
    let profile = ComputeProfile {
        memory_pages: 128,
        stack_bytes: 64 * 1024,
        cleanup_bytes: 16 * 1024,
    };
    let (_, wasm) = Driver::default().compile_compute_abi(
        request,
        &package,
        &roots,
        &kit,
        profile,
        1024 * 1024,
        &mut Meter::new(false),
    )?;
    if sdk {
        write_sdk(&output, &wasm)
    } else {
        Ok(hirsel_pkg::fs::atomic_write(&output, &wasm)?)
    }
}

fn kit() -> Result<ComputeKit, Error> {
    let executable = hirsel_host_tools::compiler_executable()?;
    let installed = crate::installation::Installed::discover(&executable)?;
    let (clang, directory) = if let Some(i) = installed {
        let directory = i
            .root
            .join("compute")
            .join(crate::host::HOST_TARGET.triple());
        (directory.join("clang"), directory)
    } else {
        let llvm = std::env::var_os("LLVM_SYS_231_PREFIX")
            .map(PathBuf::from)
            .ok_or("missing LLVM_SYS_231_PREFIX for checkout compute build")?;
        let directory = std::env::var_os("HIRSEL_COMPUTE_KIT")
            .map(PathBuf::from)
            .ok_or("missing HIRSEL_COMPUTE_KIT for checkout compute build")?;
        (llvm.join("bin/clang"), directory)
    };
    Ok(ComputeKit {
        clang: clang.canonicalize()?,
        directory: directory.canonicalize()?,
    })
}

fn write_sdk(out: &Path, wasm: &[u8]) -> Result<(), Error> {
    let section = hirsel_core_contained::compile::compute_descriptor(wasm)?;
    let digest = hirsel_core_ids::hex::encode(&Sha256::digest(wasm));
    let files = hirsel_sdk::compute::files(section, &digest)?;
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
    match fs::rename(stage.path(), out) {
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
            renameat_with(CWD, stage.path(), CWD, out, RenameFlags::EXCHANGE)?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}
