//! Select a stamped Timeline cut and run a single offline Replay export.
use super::*;
use hirsel_cli_launcher::operator_cli::store_process::desk_command_for;
use hirsel_core_driver::{
    code_admission::limits::local_admission_limits,
    installation::{Flavour, Installed},
    native::recipe_build::{Publication, parse_root},
};
use hirsel_core_ids::{CompilerIdentity, ContentHash, DefPath};
use std::{
    fs::{File, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    process::Stdio,
};

type Error = Box<dyn std::error::Error>;

pub(super) fn run(compiler: CompilerIdentity, request: Request<Opt>) -> Result<i32, Error> {
    let source = request
        .positional
        .ok_or("ReplaySource: expected a stamped backup directory")?;
    if source.contains("://") || source.starts_with('@') || source.starts_with("bucket:") {
        return Err("ReplayBucketUnsupported: use a standalone stamped backup; Bucket replay awaits S&R S0′".into());
    }
    let [query, arguments] = request.arguments.as_slice() else {
        return Err("ReplayArguments: expected -- QUERY ARGS (one JSON argument)".into());
    };
    let query = DefPath::from_full(query)
        .ok_or("ReplayNoQuery: expected a full definition path")?
        .definition_identity();
    let (mut at, mut release, mut candidate, mut entry) = (None, None, None, None);
    let (mut code, mut runtime, mut cc, mut libraries, mut cache) = (None, None, None, None, None);
    for option in request.options {
        match option {
            Opt::ReplayAt(value) => at = Some(value),
            Opt::ReplayRelease(value) => release = Some(value),
            Opt::ReplayCandidate(value) => candidate = Some(value),
            Opt::ReplayEntry(value) => entry = Some(value),
            Opt::CodeStore(value) => code = Some(PathBuf::from(value)),
            Opt::Runtime(value) => runtime = Some(PathBuf::from(value)),
            Opt::Cc(value) => cc = Some(PathBuf::from(value)),
            Opt::Libraries(value) => libraries = Some(value),
            Opt::Store(value) => cache = Some(PathBuf::from(value)),
            _ => unreachable!("options of hirsel replay"),
        }
    }
    let mut selector = at.ok_or("ReplaySelector: --at SELECTOR is required")?;
    if release.is_some() && candidate.is_some() {
        return Err("ReplayRelease: --release and --candidate are mutually exclusive".into());
    }
    let source = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(source)
        .map_err(|e| format!("ReplayStampedBackup: {e}"))?;
    let compiler_path = hirsel_host_tools::compiler_executable()?;
    let installed = Installed::discover(&compiler_path)?;
    let (cache, store) = super::super::environment::store("replay", cache, None)?;
    let scratch = store.scratch()?;
    let (recipe, code) = if let Some(candidate) = candidate {
        let path = scratch.path().join("code");
        let recipe = build_candidate(
            &compiler_path,
            &candidate,
            &path,
            &cache,
            libraries.as_deref(),
        )?;
        (recipe, CodeStore::new(path))
    } else {
        let recipe = if let Some(release) = release {
            parse_root(&release).map_err(|e| format!("ReplayRelease: {e}"))?
        } else {
            let desk = installed
                .as_ref()
                .ok_or("ReplayRelease: use an installed toolchain to resolve the cut's recipe")?
                .libexec("store_desk");
            let (recipe, selected) = recorded_recipe(&desk, &source, &selector)?;
            selector = selected;
            recipe
        };
        (
            recipe,
            CodeStore::new(code.unwrap_or_else(|| cache.join("code-store"))),
        )
    };
    let publication = Publication::open_replay(
        compiler,
        &code,
        recipe,
        entry.as_deref(),
        &local_admission_limits(),
    )?;
    let mut recipe_target = publication.recipe().launch.target.clone();
    let host = hirsel_core_driver::host::HOST_TARGET.triple();
    if recipe_target != host {
        return Err(format!("ReplayTarget: expected {host}, found {recipe_target}").into());
    }
    let explicit = runtime.is_some();
    let runtime = runtime.or_else(|| installed.as_ref()?.runtime(host, Flavour::PLAIN));
    let archive = toolchain::runtime(
        runtime.as_deref(),
        host,
        Flavour::PLAIN,
        false,
        None,
        explicit,
        true,
    )?;
    let link = toolchain::link(cc, installed.as_ref(), host)?;
    let mut options = NativeOptions::development(
        compiler,
        std::mem::take(&mut recipe_target),
        archive,
        link,
        scratch.path().join("query"),
        cache,
    );
    options.standalone = true;
    options.require_entry_grants = true;
    let product = publication.assemble_with(&options, Default::default(), None)?;
    let status = desk_command_for(&product.executable, &source)?
        .args([&selector, &query, arguments])
        .status()?;
    Ok(hirsel_launch::guest_exit(status))
}

fn build_candidate(
    compiler: &Path,
    candidate: &str,
    code: &Path,
    cache: &Path,
    libraries: Option<&str>,
) -> Result<ContentHash, Error> {
    let mut command = hirsel_cli_launcher::compiler_command(compiler);
    command
        .args(["build", candidate, "--emit", "recipe", "--code-store"])
        .arg(code)
        .arg("--store")
        .arg(cache)
        .arg("--json");
    if let Some(libraries) = libraries {
        command.arg("--libraries").arg(libraries);
    }
    let answer = command.stderr(Stdio::inherit()).output()?;
    if !answer.status.success() {
        return Err(format!(
            "ReplayCandidate: {}",
            String::from_utf8_lossy(&answer.stdout).trim()
        )
        .into());
    }
    let envelope: serde_json::Value = serde_json::from_slice(&answer.stdout)?;
    let recipe = envelope["result"]["recipe"]
        .as_str()
        .ok_or("ReplayCandidate: missing recipe")?;
    Ok(parse_root(recipe)?)
}

fn recorded_recipe(
    desk: &Path,
    source: &File,
    selector: &str,
) -> Result<(ContentHash, String), Error> {
    let answer = desk_command_for(desk, source)?
        .args(["replay-point", selector])
        .stderr(Stdio::inherit())
        .output()?;
    if !answer.status.success() {
        return Err("ReplayRelease: could not resolve the cut's recipe".into());
    }
    let text = std::str::from_utf8(&answer.stdout)?;
    let (recipe, selected) = text
        .trim_end()
        .split_once('\n')
        .ok_or("ReplayRelease: invalid cut receipt")?;
    let recipe = parse_root(recipe)?;
    if recipe.0 == [0; 32] {
        return Err("ReplayReleaseAbsent: use --release or --candidate".into());
    }
    Ok((recipe, selected.to_owned()))
}
