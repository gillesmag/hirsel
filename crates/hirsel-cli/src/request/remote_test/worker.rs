use super::{
    ARTIFACT_BYTES, ARTIFACT_TOTAL, Artifact, Error, Opt, PAGE_BYTES, RESULTS_BYTES, ROWS, Row,
    Selection, Terminal, forwarded, snapshot,
};
use crate::request::{Outcome, launch, output, packages, run_compiler_request};
use hirsel_cli_args::{Action, Invocation};
use hirsel_core_driver::host::HOST_TARGET;
use hirsel_core_ids::{
    CompilerIdentity, ContentHash,
    launch::{read_only_dir_path, read_only_dir_slot},
};
use hirsel_pkg::{
    package_dir::{Grants, private_directory},
    package_files::open_directory,
    package_workspace::Workspace,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub(in crate::request) const WORKER: &str = "--remote-test-worker";

/// Names a signing runner's verdict mirror (`server::signing`): the
/// supervisor's trust configuration [`TRUST`] beside its signed `file://`
/// Depot [`MIRROR`]. An attempt reads passes from it and writes none.
pub(in crate::request) const DEPOT: &str = "HIRSEL_TEST_DEPOT";
pub(in crate::request) const TRUST: &str = "trust.hcfg";
pub(in crate::request) const MIRROR: &str = "depot";

/// The attempt's view of the mirror at `root`: the testers, tiers, epochs and
/// namespace the supervisor signs under, read from `file://<root>/depot`,
/// without the signing key or any Depot credential the supervisor holds.
pub(super) fn reader(
    mut cache: hirsel_config_schema::user_v1::Remote,
    root: &Path,
) -> Result<hirsel_config_schema::user_v1::Remote, Error> {
    cache.url = format!("file://{}", path(&root.join(MIRROR))?);
    cache.signing_key = None;
    cache.read_auth = None;
    cache.write_auth = None;
    Ok(cache)
}

/// A Buck leaf gets only the public mirror. Never resolve a credential or
/// use the supervisor's configured URL. Explicit per-test config still owns
/// tests that exercise their own cache configuration.
pub(crate) fn leaf_reader(
    configured: Option<hirsel_config_schema::user_v1::Remote>,
) -> Result<Option<hirsel_config_schema::user_v1::Remote>, Error> {
    let Some(path) = std::env::var_os("HIRSEL_DEPOT_CONFIG").filter(|_| configured.is_none())
    else {
        return Ok(configured);
    };
    let path = Path::new(&path);
    let root = path
        .parent()
        .filter(|_| path.is_absolute() && path.ends_with(TRUST))
        .ok_or("HIRSEL_DEPOT_CONFIG requires an absolute trust.hcfg path")?;
    let config = hirsel_config_schema::user_config::decode(File::open(path)?)?
        .cache
        .ok_or("test Depot trust file is missing its cache policy")?;
    if config.namespace.is_some() {
        return Err("a Buck leaf requires the main signed Depot namespace".into());
    }
    reader(config, root).map(Some)
}

pub(in crate::request) struct TargetRequest {
    pub failed: Option<Vec<Selection>>,
    pub(in crate::request) collection: Option<hirsel_test_runner::test_run::candidate::Collection>,
    fixtures: BTreeMap<String, PathBuf>,
}

impl TargetRequest {
    pub(in crate::request) fn bind_grants(&self, grants: &mut Grants) -> Result<(), Error> {
        validate_grants(grants, |name| {
            self.fixtures.contains_key(name)
                || self.fixtures.values().any(|path| path == Path::new(name))
        })?;
        for directory in &mut grants.directories {
            if let Some(name) = read_only_dir_path(directory) {
                if let Some(path) = self.fixtures.get(name) {
                    *directory =
                        read_only_dir_slot(path.to_str().ok_or("fixture path is not UTF-8")?)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn validate_grants(
    grants: &Grants,
    fixture: impl Fn(&str) -> bool,
) -> Result<(), Error> {
    let safe = [
        "Clock",
        "Random",
        "Stdin",
        "Stdout",
        "Stderr",
        "Tasks",
        "Telemetry",
    ]
    .into_iter()
    .map(|name| 1u64 << hirsel_pkg::grant::kind(name).unwrap())
    .fold(0, |mask, bit| mask | bit);
    if grants.mask() & !safe != 0
        || !grants.foreign.is_empty()
        || !grants.exec.is_empty()
        || !grants.loader_pools.is_empty()
        || !grants.secrets.is_empty()
        || !grants.creds.is_empty()
        || !grants.delegated_places.is_empty()
    {
        return Err("target test needs a host grant unavailable to the remote runner".into());
    }
    for directory in &grants.directories {
        if read_only_dir_path(directory).is_some_and(&fixture) {
            continue;
        }
        if directory.starts_with('\0') && read_only_dir_path(directory).is_none()
            || !private_directory(directory)
        {
            return Err(
                "target test needs a directory outside its scratch or captured fixtures".into(),
            );
        }
    }
    Ok(())
}

/// One attempt inside the caller's isolated process scope. The service supplies
/// a private spool and keeps it until custody ends and authenticated reads finish.
pub(in crate::request) fn worker(compiler: CompilerIdentity, spool: &Path) -> Result<(), Error> {
    let spool = fs::canonicalize(spool)?;
    let sandbox = tempfile::Builder::new()
        .prefix("test-")
        .tempdir_in(&spool)?;
    let root = sandbox.path();
    let mut body = io::stdin().lock().take(snapshot::WIRE_BYTES as u64 + 1);
    let (input, snapshot) = snapshot::Input::materialize(root, &mut body)?;
    let terminal = Terminal {
        rows: 0,
        status: 0,
        diagnostic: None,
        target: HOST_TARGET.triple().to_owned(),
        snapshot,
        compiler: compiler.0.to_string(),
        checker: compiler.checker().0.to_string(),
    };
    if input.checker != terminal.checker {
        return refused(
            &spool,
            terminal,
            75,
            "the runner has no matching compiler revision".into(),
        );
    }
    let debug = input.options.iter().any(|arg| arg == "--debug");
    match launch::as_step(|| plan(compiler, root, input)) {
        Ok(Outcome::Test(session)) => {
            session.conclude_report(64 << 10, 4 << 20, |status, rows| {
                publish(&spool, rows, status, terminal, root, debug)
            })?;
        }
        Ok(Outcome::Exit(status @ 1..=2)) => {
            refused(
                &spool,
                terminal,
                status,
                "target check refused the workspace".into(),
            )?;
        }
        Err(error) => {
            let text = crate::toolchain::diagnostic(error.as_ref());
            let text = text.replace(root.to_str().unwrap_or_default(), "<snapshot>");
            refused(&spool, terminal, 2, text)?;
        }
        _ => return Err("the remote test request produced no execution session".into()),
    }
    let _ = hirsel_store::commit_all();
    Ok(())
}

fn plan(compiler: CompilerIdentity, root: &Path, input: snapshot::Input) -> Result<Outcome, Error> {
    let workspace_root = root.join("workspace");
    let dir = workspace_root.join(input.member);
    let mut args = vec!["test".to_owned(), path(&dir)?.to_owned()];
    args.extend(input.options);
    let Action::Invoke(Invocation::Compiler(mut invocation)) = hirsel_cli_args::parse(args)? else {
        return Err("invalid target test options".into());
    };
    if !invocation.arguments.is_empty()
        || invocation.options.iter().any(|option| !forwarded(option))
    {
        return Err("option unavailable in a target test request".into());
    }
    if let Some(goal) = input.goal {
        let value = match goal {
            hirsel_core_ids::CodegenProfile::Speed => "speed",
            hirsel_core_ids::CodegenProfile::Size => "size",
            hirsel_core_ids::CodegenProfile::Dev => {
                return Err("unsupported remote optimization goal".into());
            }
        };
        invocation.options.push(Opt::OptGoal(value.into()));
    }
    if let Some(failed) = &input.failed {
        if failed
            .iter()
            .any(|(name, _)| hirsel_core_ids::DefPath::from_full(name).is_none())
        {
            return Err("invalid target failed-test selection".into());
        }
        invocation.options.push(Opt::TestFailed);
    }
    let collection = if std::env::var_os("HIRSEL_TEST_COLLECT_VERDICTS").is_some() {
        if std::env::var("LISTEN_FDNAMES").as_deref() != Ok("test-collection")
            || std::env::var("LISTEN_FDS").as_deref() != Ok("1")
            || std::env::var("LISTEN_PID").ok() != Some(std::process::id().to_string())
        {
            return Err("invalid test collection descriptor".into());
        }
        // The CLI marks inherited descriptors close-on-exec before dispatch.
        // Fail closed on kernels where the bulk startup operation was unavailable.
        // SAFETY: fcntl only inspects the designated descriptor's flags.
        let flags = unsafe { libc::fcntl(3, libc::F_GETFD) };
        if flags < 0 || flags & libc::FD_CLOEXEC == 0 {
            return Err("unconfined test collection descriptor".into());
        }
        let collection = File::from(crate::launcher::above_launch_slots(3)?);
        // SAFETY: systemd assigned this descriptor to this process at entry.
        // The duplicate above now owns collection for the entire worker lifetime.
        unsafe {
            libc::close(3);
        }
        Some(hirsel_test_runner::test_run::candidate::Collection::new(
            collection,
        ))
    } else {
        None
    };
    let target = TargetRequest {
        collection,
        failed: input.failed,
        fixtures: input
            .fixtures
            .into_iter()
            .map(|name| {
                let path = root.join("fixtures").join(&name);
                (name, path)
            })
            .collect(),
    };
    for option in &mut invocation.options {
        match option {
            Opt::Grant(value) if value.starts_with("ReadOnlyDir=") => {
                let name = &value["ReadOnlyDir=".len()..];
                let fixture = target
                    .fixtures
                    .get(name)
                    .ok_or("undeclared target directory fixture")?;
                *value = format!("ReadOnlyDir={}", path(fixture)?);
            }
            Opt::Target(target) if target != HOST_TARGET.triple() => {
                return Err("the runner does not have the requested native target".into());
            }
            Opt::TestJobs(jobs)
                if jobs.parse::<usize>().is_ok_and(|jobs| {
                    hirsel_test_runner::test_run::affinity_jobs().is_ok_and(|max| jobs > max.get())
                }) =>
            {
                return Err("requested test jobs exceed the runner affinity".into());
            }
            _ => {}
        }
    }
    // Never let flags supplied by the requester select the worker's compiler,
    // runtime, host directories, output files, or test cache.
    invocation.options.push(Opt::Json);
    invocation
        .options
        .push(Opt::Store(path(&root.join("build-cache"))?.to_owned()));
    invocation
        .options
        .push(Opt::TestCache(path(&root.join("cache"))?.to_owned()));
    invocation.typed.clear();
    let (mode, _, _) = packages::options(&mut invocation, "test");
    let (remote, verdict_epochs) = match std::env::var_os(DEPOT) {
        Some(mirror) => {
            let mirror = Path::new(&mirror);
            let cache = hirsel_config_schema::user_config::decode(File::open(mirror.join(TRUST))?)?
                .cache
                .ok_or("the runner's verdict trust names no Depot")?;
            crate::request::flags::remote_session(
                &mode.transport(),
                Some(reader(cache, mirror)?),
                &invocation.options,
                Default::default(),
                compiler,
            )?
        }
        None => (None, Default::default()),
    };
    let store = hirsel_pkg_registry::package_sources::PackageSources::with_transport(
        None,
        mode.transport(),
    )?;
    let workspace = Workspace::discover_remote_test(
        &dir,
        Some(&open_directory(&workspace_root)?),
        snapshot::FILES,
        snapshot::BYTES,
    )?
    .map(Box::new);
    let input = packages::PackageInput::RemoteTest {
        mode,
        store,
        workspace,
        test: target,
    };
    let kind = output::output_kind("test", None)?;
    run_compiler_request(
        compiler,
        invocation,
        "test",
        kind,
        false,
        None,
        None,
        input,
        remote,
        verdict_epochs,
        None,
        None,
        None,
    )
}

fn path(path: &Path) -> Result<&str, Error> {
    path.to_str()
        .ok_or_else(|| "target attempt directory is not UTF-8".into())
}

fn refused(
    spool: &Path,
    mut terminal: Terminal,
    status: i32,
    diagnostic: String,
) -> Result<(), Error> {
    terminal.status = status;
    terminal.diagnostic = Some(if diagnostic.len() > PAGE_BYTES / 2 {
        "target check diagnostics exceed the remote reporting limit".to_owned()
    } else {
        diagnostic
    });
    write_terminal(spool, terminal)
}

fn publish(
    spool: &Path,
    rows: Vec<Value>,
    status: i32,
    mut terminal: Terminal,
    root: &Path,
    debug: bool,
) -> Result<(), Error> {
    if rows.len() > ROWS {
        return Err("target test report exceeds the remote row limit".into());
    }
    let row_count = rows.len();
    let artifacts = spool.join("artifacts");
    let output = spool.join("rows");
    fs::create_dir(&artifacts)?;
    fs::create_dir(&output)?;
    let mut remaining = RESULTS_BYTES;
    let mut tapes = ARTIFACT_TOTAL;
    for (sequence, mut result) in rows.into_iter().enumerate() {
        let row = result.as_object_mut().ok_or("invalid target test report")?;
        row.remove("repro");
        row.remove("replay");
        row.remove("tape_release");
        let kept = row.remove("tape");
        let tape = kept
            .as_ref()
            .and_then(Value::as_str)
            .map(|name| keep_tape(&artifacts, Path::new(name), &mut tapes))
            .transpose();
        let tape = match tape {
            Ok(tape) => tape,
            Err(error) => {
                row.insert(
                    "tape_unrecorded".into(),
                    format!("target tape transfer refused: {error}").into(),
                );
                None
            }
        };
        if debug
            && tape.is_none()
            && row.get("passed") == Some(&Value::Bool(false))
            && row.get("refusal") != Some(&Value::Bool(true))
            && row.get("not_run") != Some(&Value::Bool(true))
        {
            row.entry("tape_unrecorded")
                .or_insert_with(|| "the original execution left no complete tape".into());
        }
        // Diagnostic locations may contain the materialized workspace prefix.
        // Leave guest stdout untouched.
        if let Some(mut failure) = row.remove("failure") {
            redact(&mut failure, path(root)?);
            row.insert("failure".into(), failure);
        }
        let row = Row {
            sequence,
            result,
            tape,
        };
        let row = serde_json::to_vec(&row)?;
        if row.len() > PAGE_BYTES / 2 {
            return Err("a target test row exceeds the remote page limit".into());
        }
        remaining = remaining
            .checked_sub(row.len())
            .ok_or("target test report exceeds its byte limit")?;
        fs::write(output.join(format!("{sequence}.json")), row)?;
    }
    terminal.rows = row_count;
    terminal.status = status;
    terminal.diagnostic = (status == 2).then(|| "the target selected no tests".into());
    write_terminal(spool, terminal)
}

fn redact(value: &mut Value, root: &str) {
    match value {
        Value::String(text) => *text = text.replace(root, "<snapshot>"),
        Value::Array(values) => values.iter_mut().for_each(|value| redact(value, root)),
        Value::Object(object) => object.values_mut().for_each(|value| redact(value, root)),
        _ => {}
    }
}

fn keep_tape(directory: &Path, original: &Path, remaining: &mut usize) -> Result<Artifact, Error> {
    let limit = (*remaining).min(ARTIFACT_BYTES);
    let mut bytes = Vec::new();
    File::open(original)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err("tape exceeds the attempt's artifact allowance".into());
    }
    let digest = ContentHash::of_bytes(&bytes).to_string();
    let path = directory.join(format!("{digest}.tape"));
    if !path.exists() {
        fs::write(path, &bytes)?;
        *remaining -= bytes.len();
    }
    Ok(Artifact {
        bytes: bytes.len(),
        digest,
    })
}

fn write_terminal(spool: &Path, terminal: Terminal) -> Result<(), Error> {
    let staging = spool.join("terminal.partial");
    let mut file = File::create_new(&staging)?;
    serde_json::to_writer(&mut file, &terminal)?;
    file.flush()?;
    hirsel_durable_publish::durable_publish(&staging, &spool.join("terminal.json"))?;
    Ok(())
}
