#[path = "minimums.rs"]
mod minimums;
use super::{Opt, Outcome, Remote, Request, launch, run_compiler_request};
use hirsel_cli_args::PrepareClosureOption;
use hirsel_core_layout::OutputKind;
use hirsel_meter::Stage;
use hirsel_pkg::package_content::{ARCHIVE_LIMIT, PACKAGE_LIMIT, PackageArchive};
use hirsel_pkg::package_dir::PackageDir;
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_workspace::Workspace;
use hirsel_pkg_registry::package_lock::{Lock, PackOutput};
use hirsel_pkg_registry::package_resolve::Resolution;
use hirsel_pkg_registry::package_sources::PackageSources;
pub(super) use minimums::Minimums;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn foreign_prefix(
    resolution: &Resolution,
    path: &hirsel_core_ids::DefPath,
) -> std::io::Result<hirsel_core_driver::foreign_header::Manifested> {
    hirsel_core_driver::foreign_header::symbol_prefix(
        resolution
            .workspace
            .members
            .values()
            .map(|member| &member.content)
            .chain(
                resolution
                    .libraries
                    .values()
                    .map(|library| &library.content),
            ),
        path,
    )
}

pub(super) fn archive_path(
    path: Option<&Path>,
    inspecting: bool,
) -> std::io::Result<Option<&Path>> {
    use hirsel_pkg::publication_closure::MAGIC;
    use std::io::{ErrorKind, Read};
    use std::os::unix::fs::OpenOptionsExt;

    let Some(path) = path.filter(|_| inspecting) else {
        return Ok(None);
    };
    let named_archive = path.extension().is_some_and(|ext| ext == "hpkg");
    match path.metadata() {
        Ok(metadata) if !metadata.is_file() => return Ok(None),
        Ok(_) if named_archive => return Ok(Some(path)),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(named_archive.then_some(path));
        }
        Err(error) => return Err(error),
    }
    let mut magic = [0; MAGIC.len()];
    let mut input = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    if !input.metadata()?.is_file() {
        return Ok(None);
    }
    match input.read_exact(&mut magic) {
        Ok(()) => Ok((&magic == MAGIC).then_some(path)),
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn input_paths<'a>(
    path: Option<&'a Path>,
    command: &str,
    inspecting: bool,
) -> std::io::Result<(Option<&'a Path>, Option<&'a str>)> {
    let archive = archive_path(path, inspecting || command == "check")?;
    let dependency = path
        .filter(|_| inspecting)
        .and_then(Path::to_str)
        .filter(|name| {
            hirsel_pkg::package_manifest::name::alias(name) && !Path::new(name).exists()
        });
    Ok((archive, dependency))
}

pub(super) fn app_directory(
    dir: Option<&Path>,
    archive: Option<&Path>,
    vector: Option<&Path>,
    dependency: Option<&str>,
    default_directory: bool,
) -> Option<PathBuf> {
    if let Some(archive) = archive {
        archive
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .map(Path::to_owned)
    } else if let Some(vector) = vector {
        vector.parent().map(Path::to_owned)
    } else if dependency.is_some() {
        Some(PathBuf::from("."))
    } else {
        dir.map(Path::to_owned)
    }
    .or_else(|| default_directory.then(|| PathBuf::from(".")))
}

pub(super) fn prepare_closure(
    request: Request<PrepareClosureOption>,
) -> Result<(), Box<dyn std::error::Error>> {
    let archive = request
        .positional
        .as_deref()
        .ok_or("prepare-closure requires an archive path")?;
    let mut output = None;
    let mut bytes = None;
    let mut packages = None;
    let limit = |value: &str, flag: &str, maximum: usize| {
        value
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=maximum).contains(n))
            .ok_or_else(|| format!("prepare-closure: {flag} must be in 1..={maximum}"))
    };
    for option in request.options {
        match option {
            PrepareClosureOption::Output(path) => output = Some(path),
            PrepareClosureOption::MaxBytes(value) => {
                bytes = Some(limit(&value, "--max-bytes", ARCHIVE_LIMIT)?);
            }
            PrepareClosureOption::ClosureMaxPackages(value) => {
                packages = Some(limit(&value, "--max-packages", PACKAGE_LIMIT)?);
            }
        }
    }
    let output = output.ok_or("prepare-closure requires --output FILE")?;
    let bytes = bytes.ok_or("prepare-closure requires --max-bytes N")?;
    let packages = packages.ok_or("prepare-closure requires --max-packages N")?;
    PackageArchive::prepare_closure(Path::new(archive), Path::new(&output), bytes, packages)?;
    Ok(())
}

pub(super) enum PackageInput {
    Discover(Mode, Result<PackageSources, &'static str>),
    Captured(PackageDir),
    RemoteTest {
        mode: Mode,
        store: PackageSources,
        workspace: Option<Box<Workspace>>,
        test: super::remote_test::TargetRequest,
    },
}

/// `hirsel build NAME@MAJOR` builds the installation's own toolchain package, from `.`.
pub(super) fn toolchain_subject(
    dir: Option<PathBuf>,
    command: &str,
    input: PackageInput,
) -> Result<(Option<PathBuf>, PackageInput), Box<dyn std::error::Error>> {
    let name = dir
        .as_deref()
        .filter(|path| command == "build" && !path.exists())
        .and_then(Path::to_str);
    let Some(app) = name
        .map(|name| {
            PackageDir::toolchain_program(
                name,
                hirsel_core_driver::installation::installed_packages,
            )
        })
        .transpose()?
        .flatten()
    else {
        return Ok((dir, input));
    };
    if let PackageInput::Discover(mode, _) = &input {
        mode.require_workspace("a toolchain package")?;
    }
    Ok((Some(PathBuf::from(".")), PackageInput::Captured(app)))
}

pub(super) fn inspect_archive(
    archive: &PackageArchive,
) -> Result<PackageDir, Box<dyn std::error::Error>> {
    use hirsel_core_driver::installation::installed_packages;
    use hirsel_pkg::{installed::InstalledPackages, package_content::toolchain_major};

    let mut app = PackageDir::from_archive(archive, installed_packages)?;
    let head = &archive.entries[&archive.head].content.id;
    // A name alone cannot authorize toolchain-only intrinsics such as Runner's bound_adapter.
    if toolchain_major(&head.name) == Some(head.major)
        && let Ok(content) = InstalledPackages::read(head, installed_packages)
    {
        let (installed, _) = content.inventory()?.encode()?;
        app.package.toolchain = installed == archive.head;
    }
    Ok(app)
}

pub(super) fn options(
    invocation: &mut Request<Opt>,
    command: &str,
) -> (Mode, Option<PathBuf>, Option<PathBuf>) {
    let (mut locked, mut offline, mut frozen) = (false, false, false);
    let mut package_store = None;
    let mut package_out = None;
    for option in invocation.options.extract_if(.., |option| {
        matches!(
            option,
            Opt::Locked | Opt::Offline | Opt::Frozen | Opt::PackageStore(_)
        ) || (command == "pack" && matches!(option, Opt::Output(_)))
    }) {
        match option {
            Opt::Locked => locked = true,
            Opt::Offline => offline = true,
            Opt::Frozen => frozen = true,
            Opt::PackageStore(value) => package_store = Some(PathBuf::from(value)),
            Opt::Output(value) => package_out = Some(PathBuf::from(value)),
            _ => {}
        }
    }
    (
        Mode::of_flags(locked, offline, frozen),
        package_store,
        package_out,
    )
}

pub(super) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
    store: PackageSources,
    mode: Mode,
    output: Option<PathBuf>,
    remote: Option<Arc<Remote>>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let dir = Path::new(invocation.positional.as_deref().unwrap_or("."));
    let offline = mode.offline;
    let libraries = invocation.options.iter().find_map(|option| match option {
        Opt::Libraries(root) => Some(Path::new(root)),
        _ => None,
    });
    if invocation.command.name == "pack" {
        let output = output.ok_or("pack requires --output FILE")?;
        let workspace = Workspace::discover_pack(dir)?
            .ok_or_else(|| format!("{} has no workspace manifest", dir.display()))?
            .with_library_root(libraries);
        let selected = workspace.selected()?.clone();
        let mut resolution = Resolution::resolve_pack(workspace, store, offline, &selected)?;
        let lock = Lock::compare(&resolution, mode)?;
        let check = hirsel_cli_args::COMMANDS
            .iter()
            .find(|spec| spec.name == "check")
            .unwrap();
        for member in resolution.pack_checks(&selected) {
            let manifest = &resolution.workspace.members[member].manifest_path;
            let checked = (|| {
                let app = resolution.package_dir(
                    member,
                    false,
                    hirsel_core_driver::installation::installed_packages,
                )?;
                let invocation = Request {
                    command: check,
                    options: invocation.options.clone(),
                    positional: Some(manifest.parent().unwrap().to_str().unwrap().to_owned()),
                    arguments: Vec::new(),
                    typed: Vec::new(),
                };
                run_compiler_request(
                    compiler,
                    invocation,
                    check.name,
                    OutputKind::Executable,
                    false,
                    None,
                    None,
                    PackageInput::Captured(app),
                    remote.clone(),
                    Default::default(),
                    None,
                    None,
                    None,
                )
            })();
            match checked {
                Ok(Outcome::Exit(0)) => (),
                other => {
                    if let Err(error) = other {
                        launch::report_request_error(error.as_ref());
                    }
                    return Err(format!(
                        "pack: {} does not check; nothing was written",
                        manifest.display()
                    )
                    .into());
                }
            }
        }
        let (bytes, archive) = resolution.make_archive(&selected)?;
        let output = PackOutput::stage(&resolution, &archive, &lock, &output)?;
        lock.commit(&resolution.workspace)?;
        resolution.store.cache.install(&archive)?;
        output.write(&bytes)?;
        let head = &archive.entries[&archive.head].content;
        println!("{} {} {}", head.id, head.version, archive.head);
        for (root, library) in &archive.entries {
            if *root != archive.head {
                println!("{} {} {root}", library.content.id, library.content.version);
            }
        }
    } else {
        let workspace = Workspace::discover_for(dir, false)?
            .ok_or_else(|| format!("{} has no workspace manifest", dir.display()))?
            .with_library_root(libraries);
        let resolution = Resolution::resolve(workspace, store, offline)?;
        Lock::compare(&resolution, mode)?.commit(&resolution.workspace)?;
        if invocation.command.name == "fetch" {
            resolution.fetch_workspace_dependencies(offline)?;
        }
    }
    launch::conclude_with_remote(Outcome::Exit(0), remote.as_deref())
}

pub(super) fn answer_check(
    product: &hirsel_core_driver::CheckProduct,
    sources: &hirsel_core_driver::SourceFiles,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if product.accepted() {
        return Ok(Outcome::Exit(0));
    }
    super::output::render_check_diagnostics(product, sources)?;
    Ok(Outcome::Exit(2))
}

pub(super) struct PackageStages(Option<Vec<Stage>>);

impl PackageStages {
    pub(super) fn new(enabled: bool) -> Self {
        Self(enabled.then(Vec::new))
    }

    pub(super) fn resolve(
        &mut self,
        workspace: Workspace,
        store: PackageSources,
        offline: bool,
        include_tests: bool,
    ) -> Result<Resolution, Box<dyn std::error::Error>> {
        self.measure("resolution", || {
            if include_tests {
                Resolution::resolve_tests(workspace, store, offline)
            } else {
                Resolution::resolve(workspace, store, offline)
            }
        })
    }

    pub(super) fn lock(
        &mut self,
        resolution: &Resolution,
        mode: Mode,
        defer: bool,
    ) -> Result<Option<Lock>, Box<dyn std::error::Error>> {
        self.measure("lock", || {
            let lock = Lock::compare(resolution, mode)?;
            if defer {
                return Ok(Some(lock));
            }
            lock.commit(&resolution.workspace)?;
            Ok(None)
        })
    }

    pub(super) fn measure<T>(&mut self, name: &'static str, work: impl FnOnce() -> T) -> T {
        let Some(stages) = &mut self.0 else {
            return work();
        };
        let start = Instant::now();
        let value = work();
        stages.push(Stage {
            name,
            nanoseconds: start.elapsed().as_nanos(),
            instructions: None,
        });
        value
    }

    pub(super) fn into_stages(self) -> Vec<Stage> {
        self.0.unwrap_or_default()
    }
}

pub(super) fn discover(
    directory: &std::path::Path,
    vector: Option<&std::path::Path>,
    dev: Option<&mut hirsel_core_driver::dev_build::Build<'_>>,
) -> Result<Option<hirsel_pkg::package_workspace::Workspace>, Box<dyn std::error::Error>> {
    use hirsel_pkg::package_workspace::Workspace;
    match (vector, dev) {
        (Some(vector), _) => Workspace::discover_vector(directory, vector),
        (_, Some(build)) => build.discover_workspace(directory),
        _ => Workspace::discover(directory),
    }
}

pub(super) fn selected(
    workspace: &Workspace,
    dependency: Option<&str>,
) -> Result<hirsel_pkg::package_content::Id, Box<dyn std::error::Error>> {
    let member = workspace.selected()?;
    let selected = match dependency {
        Some(name) => workspace.members[member]
            .aliases
            .get(name)
            .ok_or_else(|| format!("{member} has no dependency named {name}"))?,
        None => member,
    };
    Ok(selected.clone())
}

/// The remote a `command` request may receive package images from: a build,
/// run or test request's own. Every other request, as every platform host,
/// reads no received image (PKG L50).
pub(super) fn image_remote<'a>(command: &str, remote: Option<&'a Remote>) -> Option<&'a Remote> {
    remote.filter(|_| matches!(command, "build" | "run" | "test"))
}

/// Put `request` over its base image (an explicit `--image` or the installed
/// std product) and compose its imaged packages on top (PKG §10). The images
/// the installed toolchain shipped are opened before the user's. `remote`, a
/// build, run or test request's, may supply received images.
#[allow(clippy::too_many_arguments)]
pub(super) fn images(
    compiler: hirsel_core_ids::CompilerIdentity,
    request: &mut hirsel_core_driver::CheckRequest,
    explicit: Option<Arc<hirsel_core_driver::CoreImage>>,
    explicit_path: Option<&Path>,
    installed_std: Option<Arc<hirsel_core_driver::CoreImage>>,
    owner: Option<&hirsel_core_ids::PackageId>,
    allow_package_images: bool,
    product: &Path,
    libraries: hirsel_core_driver::product::ProductLibraries,
    remote: Option<&Remote>,
    installed: Option<&hirsel_core_driver::installation::Installed>,
    meter: &mut hirsel_core_driver::Meter,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(image) = explicit {
        if owner.is_some() {
            if !request.use_image(image)? {
                return Err(format!(
                    "--image {} does not hold exactly this request's packages",
                    explicit_path.unwrap().display()
                )
                .into());
            }
        } else if !request.use_image(Arc::clone(&image))? {
            // An explicit `--inputs` manifest may already omit the packages the
            // `--image` supplies.
            request.library = hirsel_core_driver::LibraryInput::Image(image);
        }
        return Ok(());
    }
    if let Some(image) = installed_std {
        let matched = request.use_image(image)?;
        if !matched && owner.is_some() {
            return Err("installed std product does not match the bundled libraries".into());
        }
    }
    if !allow_package_images {
        return Ok(());
    }
    let imaged = |package: &hirsel_core_resolve::PackageManifest| {
        owner != Some(&package.package) && hirsel_core_driver::image::has_image(package)
    };
    if !request.inputs.packages.iter().any(imaged) {
        return Ok(());
    }
    let mut composed = hirsel_core_driver::Driver::prepare_package_product(
        compiler,
        request.clone(),
        product,
        meter,
        (false, libraries),
    )?;
    let shipped: Vec<PathBuf> = installed
        .map(|installed| installed.images())
        .into_iter()
        .collect();
    let stores = hirsel_core_driver::image::ImageStores {
        checked: &shipped,
        produced: &request.store.join("images"),
    };
    if hirsel_core_driver::image::use_package_images(
        compiler,
        &mut composed,
        owner,
        &stores,
        remote,
        meter,
    )?
    .is_some()
    {
        *request = composed;
        meter.result.image_selection = Some("image used: package images".into());
    }
    Ok(())
}
