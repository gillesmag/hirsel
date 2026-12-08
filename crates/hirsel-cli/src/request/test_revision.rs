//! Compare against captured source inputs without editing the caller's checkout.
use super::Outcome;
use super::{Opt, OutputKind, PackageInput, Request, run_compiler_request};
use hirsel_test_runner::test_run::Snapshot;
use std::error::Error;
use std::path::{Path, PathBuf};

pub(super) struct Capture<'a> {
    pub instances: &'a [(String, Option<u64>)],
    pub result: &'a mut Option<Snapshot>,
}

pub(super) struct Inputs {
    request: Request<Opt>,
    store: Option<Result<hirsel_pkg_registry::package_sources::PackageSources, &'static str>>,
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
                typed: Vec::new(),
            },
            store: match input {
                PackageInput::Discover(_, store) => Some(store.clone()),
                PackageInput::Captured(_) | PackageInput::RemoteTest { .. } => None,
            },
        }
    }
}

pub(super) fn baseline(
    compiler: hirsel_core_ids::CompilerIdentity,
    base: &str,
    pass_store: &Path,
    inputs: Inputs,
    current: &Snapshot,
) -> Result<Snapshot, Box<dyn Error>> {
    if let Ok(digest) = hirsel_core_driver::native::recipe_build::parse_root(
        base.strip_prefix("sha256:").unwrap_or(base),
    ) {
        if let Some(cache) = hirsel_test_runner::test_run::TestCache::read_only(pass_store)
            && let Some(snapshot) = Snapshot::load(&cache, digest)?
        {
            return Ok(snapshot);
        }
        return Err(format!("comparison snapshot is unavailable: {base}").into());
    }
    if base.starts_with("sha256:") {
        return Err(format!("comparison snapshot is unavailable: {base}").into());
    }
    revision(compiler, base, inputs, &current.selection())
        .map_err(|error| format!("cannot check comparison revision {base}: {error}").into())
}

fn revision(
    compiler: hirsel_core_ids::CompilerIdentity,
    base: &str,
    mut inputs: Inputs,
    instances: &[(String, Option<u64>)],
) -> Result<Snapshot, Box<dyn Error>> {
    inputs.request.options.retain(|opt| {
        !matches!(
            opt,
            Opt::TestSince(_)
                | Opt::Store(_)
                | Opt::Output(_)
                | Opt::Metrics(_)
                | Opt::Filter(_)
                | Opt::TestExact(_)
                | Opt::Entry(_)
        )
    });
    let _captured = captured(base, &mut inputs.request)?;
    let store = inputs.store.ok_or("comparison requires a source package")?;
    let mode = hirsel_pkg::package_lock::Mode::UPDATE;
    let mut snapshot = None;
    let exit = run_compiler_request(
        compiler,
        inputs.request,
        "test",
        OutputKind::Executable,
        false,
        None,
        None,
        PackageInput::Discover(mode, store),
        None,
        Default::default(),
        Some(Capture {
            instances,
            result: &mut snapshot,
        }),
        None,
        None,
    )?;
    match exit {
        Outcome::Exit(0) => snapshot.ok_or_else(|| "comparison produced no checked plan".into()),
        _ => Err("comparison did not check".into()),
    }
}

/// Captures revision `base` of the repository that holds the request's package
/// and points the request at the copy: its package directory, each library
/// and input path inside the repository, and a compiler store of its own.
/// The copy lasts as long as the returned value.
pub(super) fn captured(
    base: &str,
    request: &mut Request<Opt>,
) -> Result<hirsel_cli_package::revision::Captured, Box<dyn Error>> {
    let package = PathBuf::from(request.positional.as_deref().unwrap_or(".")).canonicalize()?;
    let captured = hirsel_cli_package::revision::Captured::of(&package, base)?;
    let place = |path: &Path| -> Result<String, Box<dyn Error>> {
        Ok(captured
            .place(path)?
            .to_str()
            .ok_or("comparison path is not UTF-8")?
            .to_owned())
    };
    request.positional = Some(place(&package)?);
    for opt in &mut request.options {
        match opt {
            Opt::Libraries(path) | Opt::Inputs(path) => {
                let current = Path::new(path).canonicalize()?;
                if captured.holds(&current) {
                    *path = place(&current)?;
                }
            }
            _ => (),
        }
    }
    let store = captured.path().join(".hirsel-comparison-store");
    request.options.push(Opt::Store(
        store
            .to_str()
            .ok_or("comparison store path is not UTF-8")?
            .to_owned(),
    ));
    Ok(captured)
}
