//! Compare against captured source inputs without editing the caller's checkout.
use super::Outcome;
use super::{Opt, OutputKind, PackageInput, Request, run_compiler_request};
use hirsel_test_runner::test_run::Snapshot;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) struct Inputs {
    request: Request<Opt>,
    store: Option<Result<hirsel_pkg::package_store::PackageStore, &'static str>>,
}

impl Inputs {
    /// The inputs of a live `test --since` request; a historical run has none.
    pub(super) fn since(
        historical: bool,
        request: &Request<Opt>,
        input: &PackageInput,
    ) -> Option<Self> {
        let since = request
            .options
            .iter()
            .any(|opt| matches!(opt, Opt::TestSince(_)));
        (!historical && since).then(|| Self::of(request, input))
    }

    fn of(request: &Request<Opt>, input: &PackageInput) -> Self {
        Self {
            request: Request {
                command: request.command,
                positional: request.positional.clone(),
                options: request.options.clone(),
                arguments: request.arguments.clone(),
            },
            store: match input {
                PackageInput::Discover(_, store) => Some(store.clone()),
                PackageInput::Captured(_) => None,
            },
        }
    }
}

pub(super) fn baseline(
    base: &str,
    pass_store: &Path,
    inputs: Inputs,
) -> Result<Snapshot, Box<dyn Error>> {
    if let Ok(digest) = hirsel_core_driver::native::recipe_build::parse_root(
        base.strip_prefix("sha256:").unwrap_or(base),
    ) && let Some(snapshot) = hirsel_test_runner::test_run::TestCache::read_only(pass_store)
        .and_then(|cache| Snapshot::load(&cache, digest))
    {
        return Ok(snapshot);
    }
    if base.starts_with("sha256:") {
        return Err(format!("comparison snapshot is unavailable: {base}").into());
    }
    revision(base, inputs)
        .map_err(|error| format!("cannot check comparison revision {base}: {error}").into())
}

fn revision(base: &str, mut inputs: Inputs) -> Result<Snapshot, Box<dyn Error>> {
    let package =
        PathBuf::from(inputs.request.positional.as_deref().unwrap_or(".")).canonicalize()?;
    let root = PathBuf::from(text(git(&package).args(["rev-parse", "--show-toplevel"]))?);
    let tree = text(git(&root).args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{base}^{{tree}}"),
    ]))?;
    let captured = tempfile::tempdir()?;
    let mut archive = git(&root)
        .args(["archive", "--format=tar", &tree])
        .stdout(Stdio::piped())
        .spawn()?;
    let stdin = archive.stdout.take().expect("archive has a pipe");
    let extracted = Command::new("tar")
        .args(["-xf", "-"])
        .current_dir(captured.path())
        .stdin(stdin)
        .status();
    let produced = archive.wait()?;
    if !extracted?.success() || !produced.success() {
        return Err("could not extract the revision's sources".into());
    }
    let place = |path: &Path| -> Result<PathBuf, Box<dyn Error>> {
        Ok(captured.path().join(path.strip_prefix(&root)?))
    };
    inputs.request.positional = Some(
        place(&package)?
            .to_str()
            .ok_or("comparison path is not UTF-8")?
            .to_owned(),
    );
    inputs.request.options.retain(|opt| {
        !matches!(
            opt,
            Opt::TestSince(_) | Opt::Resident | Opt::Store(_) | Opt::Output(_) | Opt::Metrics(_)
        )
    });
    for opt in &mut inputs.request.options {
        match opt {
            Opt::Libraries(path) | Opt::Inputs(path) => {
                let current = Path::new(path).canonicalize()?;
                if current.starts_with(&root) {
                    *path = place(&current)?
                        .to_str()
                        .ok_or("comparison path is not UTF-8")?
                        .to_owned();
                }
            }
            _ => (),
        }
    }
    let store = captured.path().join(".hirsel-comparison-store");
    inputs.request.options.push(Opt::Store(
        store
            .to_str()
            .ok_or("comparison store path is not UTF-8")?
            .to_owned(),
    ));
    let store = inputs.store.ok_or("comparison requires a source package")?;
    let mode = hirsel_pkg::package_lock::Mode::Update;
    let mut snapshot = None;
    let exit = run_compiler_request(
        inputs.request,
        "test",
        OutputKind::Executable,
        false,
        None,
        None,
        PackageInput::Discover(mode, store),
        None,
        Some(&mut snapshot),
        None,
        None,
    )?;
    match exit {
        Outcome::Exit(0) => snapshot.ok_or_else(|| "comparison produced no checked plan".into()),
        _ => Err("comparison did not check".into()),
    }
}

fn git(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("--no-replace-objects").arg("-C").arg(directory);
    command
}

fn text(command: &mut Command) -> Result<String, Box<dyn Error>> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr)
            .trim()
            .to_owned()
            .into());
    }
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .into())
}
