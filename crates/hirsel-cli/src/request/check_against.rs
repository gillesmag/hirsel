//! `hirsel check --against REV`: plan the package's schema against a Store
//! written by the package at a Git revision (STORE-SPEC §1.2 "The catalog
//! snapshot"). The release built at REV declares its schema on an empty store
//! and writes that store's catalog snapshot; the release built from the
//! caller's sources plans against it, through the planner `Migrate` runs.

use super::launch::dry_run;
use super::{
    Opt, Outcome, OutputKind, PackageInput, Remote, Request, run_compiler_request, test_revision,
};
use crate::operator_cli::finite::{Envelope, Failure};
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_store::PackageStore;
use std::error::Error;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// Takes `--against REV` out of a check request.
pub(super) fn reference(invocation: &mut Request<Opt>) -> Option<String> {
    invocation
        .options
        .extract_if(.., |option| matches!(option, Opt::CheckAgainst(_)))
        .filter_map(|option| match option {
            Opt::CheckAgainst(revision) => Some(revision),
            _ => None,
        })
        .last()
}

pub(super) fn run(
    invocation: Request<Opt>,
    revision: String,
    mode: Mode,
    stores: impl Fn() -> Result<PackageStore, &'static str>,
    remote: Option<Arc<Remote>>,
) -> Result<Outcome, Box<dyn Error>> {
    let outcome = plan(invocation, revision, mode, stores, remote.clone())?;
    super::launch::conclude_with_remote(outcome, remote.as_deref())
}

fn plan(
    mut invocation: Request<Opt>,
    revision: String,
    mode: Mode,
    stores: impl Fn() -> Result<PackageStore, &'static str>,
    remote: Option<Arc<Remote>>,
) -> Result<Outcome, Box<dyn Error>> {
    let json = invocation
        .options
        .extract_if(.., |option| matches!(option, Opt::Json))
        .count()
        != 0;
    if invocation.options.iter().any(|option| {
        matches!(
            option,
            Opt::Metrics(_) | Opt::ProfileFront | Opt::Inputs(_) | Opt::Image(_)
        )
    }) {
        return Ok(Outcome::Exit(crate::operator_cli::finite::invalid(
            "check",
            "--against cannot be combined with --metrics, --profile-front, --inputs or --image"
                .into(),
            json,
        )));
    }
    let refused = |code: &'static str, detail: &str, exit: i32| {
        if json {
            let mut env = Envelope::read("check");
            env.fail(Failure::negative(code, detail));
            Outcome::Exit(env.render(true))
        } else {
            eprintln!("hirsel check --against: {detail}");
            Outcome::Exit(exit)
        }
    };
    let work = tempfile::tempdir()?;
    let build = hirsel_cli_args::COMMANDS
        .iter()
        .find(|spec| spec.name == "build")
        .unwrap();
    // The build of one side. Its diagnostics are printed; an outcome other
    // than a built executable ends the check with that outcome.
    let side = |mut request: Request<Opt>,
                name: &str,
                input: PackageInput|
     -> Result<Result<PathBuf, Outcome>, Box<dyn Error>> {
        let output = work.path().join(name);
        request.command = build;
        request.options.push(Opt::Output(
            output.to_str().ok_or("temporary path is not UTF-8")?.into(),
        ));
        Ok(
            match super::launch::as_step(|| {
                run_compiler_request(
                    request,
                    "build",
                    OutputKind::Executable,
                    false,
                    None,
                    None,
                    input,
                    remote.clone(),
                    None,
                    None,
                    None,
                )
            })? {
                Outcome::Exit(0) if output.is_file() => Ok(output),
                Outcome::Exit(0) => Err(Outcome::Exit(1)),
                other => Err(other),
            },
        )
    };
    let mut before = Request {
        command: invocation.command,
        positional: invocation.positional.clone(),
        options: invocation.options.clone(),
        arguments: Vec::new(),
    };
    before
        .options
        .retain(|option| !matches!(option, Opt::Store(_)));
    let captured = test_revision::captured(&revision, &mut before)
        .map_err(|error| format!("cannot read revision {revision}: {error}"))?;
    let object = captured.object().to_owned();
    invocation.arguments.clear();
    let new = match side(invocation, "new", PackageInput::Discover(mode, stores()))? {
        Ok(path) => path,
        Err(Outcome::Exit(exit)) => {
            return Ok(refused("CheckRefused", "the package did not build", exit));
        }
        Err(other) => return Ok(other),
    };
    let old = match side(
        before,
        "old",
        PackageInput::Discover(Mode::Update, stores()),
    )? {
        Ok(path) => path,
        Err(Outcome::Exit(exit)) => {
            return Ok(refused(
                "ReferenceRefused",
                &format!("the package at {revision} did not build"),
                exit,
            ));
        }
        Err(other) => return Ok(other),
    };
    drop(captured);
    let (Some(new_file), Some(old_file)) = (dry_run::place(&new)?, dry_run::place(&old)?) else {
        return Ok(refused(
            "NotAPlace",
            &format!("the package is not a Place here and at {revision}"),
            dry_run::NOT_A_PLACE,
        ));
    };
    let empty = tempfile::tempdir()?;
    let (status, snapshot) = dry_run::operate(
        &old_file,
        &old,
        "--hirsel-release-snapshot",
        b"hirsel store snapshot\n",
        empty.path(),
        Vec::new(),
    )?;
    let Some(mut snapshot) = snapshot.filter(|_| status.success()) else {
        return Ok(refused(
            "ReferenceRefused",
            &format!("the release built at {revision} did not write its catalog snapshot"),
            status.code().unwrap_or(1),
        ));
    };
    let image = tempfile::tempdir()?;
    io::copy(
        &mut snapshot,
        &mut File::create(image.path().join("catalog.snapshot"))?,
    )?;
    let (status, report) = dry_run::operate(
        &new_file,
        &new,
        "--hirsel-snapshot-dry-run",
        b"hirsel dry-run\n",
        image.path(),
        Vec::new(),
    )?;
    let mut text = String::new();
    match report {
        Some(mut report) => {
            report.read_to_string(&mut text)?;
        }
        None if status.success() => return Err("the release did not report a plan".into()),
        None => (),
    }
    let exit = status.code().unwrap_or(1);
    if json {
        let mut env = Envelope::read("check");
        env.result = serde_json::json!({
            "against": {"revision": revision, "object": object},
            "report": text,
        });
        if !status.success() {
            env.fail(Failure::negative(
                "SchemaRefused",
                "the schema cannot be applied to a Store written at the revision",
            ));
        }
        return Ok(Outcome::Exit(env.render(true)));
    }
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "schema: against a Store written at {revision} ({}); exact only for a Store whose rows were all written there",
        object.get(..12).unwrap_or(&object),
    )?;
    out.write_all(text.as_bytes())?;
    Ok(Outcome::Exit(exit))
}
