//! `hirsel check --against REV|live[:GROUP]`: plan the package's schema against
//! a catalog snapshot (STORE-SPEC §1.2 "The catalog snapshot"). For REV, the
//! release built at that Git revision declares its schema on an empty store
//! and writes that store's snapshot. For `live`, the group's serving place
//! takes its Store's snapshot at its head and its host answers it over the
//! operator socket (operator Ask 22). Either way the release built from the
//! caller's sources plans against the snapshot, through the planner `Migrate`
//! runs.

use super::launch::dry_run;
use super::{
    Opt, Outcome, OutputKind, PackageInput, Remote, Request, run_compiler_request, test_revision,
};
use crate::operator_cli::finite::{Envelope, Failure};
use hirsel_pkg::package_lock::Mode;
use hirsel_pkg::package_store::PackageStore;
use std::error::Error;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// What `--against` names: a Git revision, or the served group's live Store.
pub(super) enum Reference {
    Revision(String),
    Live(Option<String>),
}

/// Takes `--against REV|live[:GROUP]` out of a check request.
pub(super) fn reference(invocation: &mut Request<Opt>) -> Option<Reference> {
    invocation
        .options
        .extract_if(.., |option| matches!(option, Opt::CheckAgainst(_)))
        .filter_map(|option| match option {
            Opt::CheckAgainst(written) => Some(written),
            _ => None,
        })
        .last()
        .map(|written| match written.split_once(':') {
            _ if written == "live" => Reference::Live(None),
            Some(("live", group)) => Reference::Live(Some(group.to_owned())),
            _ => Reference::Revision(written),
        })
}

pub(super) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
    reference: Reference,
    mode: Mode,
    stores: impl Fn() -> Result<PackageStore, &'static str>,
    remote: Option<Arc<Remote>>,
) -> Result<Outcome, Box<dyn Error>> {
    let outcome = plan(
        compiler,
        invocation,
        reference,
        mode,
        stores,
        remote.clone(),
    )?;
    super::launch::conclude_with_remote(outcome, remote.as_deref())
}

fn plan(
    compiler: hirsel_core_ids::CompilerIdentity,
    mut invocation: Request<Opt>,
    reference: Reference,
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
    let refused = |code: crate::operator_cli::finite::RefusalCode, detail: &str, exit: i32| {
        if json {
            let mut env = Envelope::read("check");
            env.fail(Failure::negative(code, detail).with_exit(exit));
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
                    compiler,
                    request,
                    "build",
                    OutputKind::Executable,
                    false,
                    None,
                    None,
                    input,
                    remote.clone(),
                    Default::default(),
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
    let image = tempfile::tempdir()?;
    let snapshot = image.path().join("catalog.snapshot");
    invocation.arguments.clear();
    // The release built from the caller's sources, and its Place file.
    let build_new =
        |invocation: Request<Opt>| -> Result<Result<(PathBuf, File), Outcome>, Box<dyn Error>> {
            let new = match side(invocation, "new", PackageInput::Discover(mode, stores()))? {
                Ok(path) => path,
                Err(Outcome::Exit(exit)) => {
                    return Ok(Err(refused(
                        crate::operator_cli::finite::RefusalCode::CheckRefused,
                        "the package did not build",
                        exit,
                    )));
                }
                Err(other) => return Ok(Err(other)),
            };
            Ok(match dry_run::place(&new)? {
                Some(file) => Ok((new, file)),
                None => Err(refused(
                    crate::operator_cli::finite::RefusalCode::NotAPlace,
                    "the package is not a Place",
                    dry_run::NOT_A_PLACE,
                )),
            })
        };
    let ((new, new_file), against, line) = match reference {
        Reference::Live(group) => {
            // Asked before any build: a host that cannot answer ends the check at once.
            let (group, bytes) = match crate::operator_cli::observe::live_snapshot(group.as_deref())
            {
                Ok(taken) => taken,
                Err(failure) => {
                    let mut env = Envelope::read("check");
                    env.fail(failure);
                    return Ok(Outcome::Exit(env.render(json)));
                }
            };
            fs::write(&snapshot, bytes)?;
            let built = match build_new(invocation)? {
                Ok(built) => built,
                Err(outcome) => return Ok(outcome),
            };
            let line = format!(
                "schema: against the live Store of {} (incarnation {}), taken at its head while it serves; this is the authority",
                group.name, group.incarnation
            );
            (
                built,
                serde_json::json!({"group": group.name, "incarnation": group.incarnation}),
                line,
            )
        }
        Reference::Revision(revision) => {
            let mut before = Request {
                command: invocation.command,
                positional: invocation.positional.clone(),
                options: invocation.options.clone(),
                arguments: Vec::new(),
                typed: Vec::new(),
            };
            before
                .options
                .retain(|option| !matches!(option, Opt::Store(_)));
            let captured = test_revision::captured(&revision, &mut before)
                .map_err(|error| format!("cannot read revision {revision}: {error}"))?;
            let object = captured.object().to_owned();
            let built = match build_new(invocation)? {
                Ok(built) => built,
                Err(outcome) => return Ok(outcome),
            };
            let old = match side(
                before,
                "old",
                PackageInput::Discover(Mode::UPDATE, stores()),
            )? {
                Ok(path) => path,
                Err(Outcome::Exit(exit)) => {
                    return Ok(refused(
                        crate::operator_cli::finite::RefusalCode::ReferenceRefused,
                        &format!("the package at {revision} did not build"),
                        exit,
                    ));
                }
                Err(other) => return Ok(other),
            };
            drop(captured);
            let Some(old_file) = dry_run::place(&old)? else {
                return Ok(refused(
                    crate::operator_cli::finite::RefusalCode::NotAPlace,
                    &format!("the package is not a Place at {revision}"),
                    dry_run::NOT_A_PLACE,
                ));
            };
            let empty = tempfile::tempdir()?;
            let (status, taken) = dry_run::operate(
                &old_file,
                &old,
                "--hirsel-release-snapshot",
                b"hirsel store snapshot\n",
                empty.path(),
                Vec::new(),
            )?;
            let Some(mut taken) = taken.filter(|_| status.success()) else {
                return Ok(refused(
                    hirsel_envelope::RefusalCode::ReferenceRefused,
                    &format!("the release built at {revision} did not write its catalog snapshot"),
                    status.code().unwrap_or(1),
                ));
            };
            io::copy(&mut taken, &mut File::create(&snapshot)?)?;
            let line = format!(
                "schema: against a Store written at {revision} ({}); exact only for a Store whose rows were all written there",
                object.get(..12).unwrap_or(&object),
            );
            (
                built,
                serde_json::json!({"revision": revision, "object": object}),
                line,
            )
        }
    };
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
    let new_store = new_store(&text).filter(|_| !status.success());
    if json {
        let mut env = Envelope::read("check");
        env.set_result(serde_json::json!({"against": against, "report": text}));
        if !status.success() {
            env.fail(refusal(new_store));
        }
        return Ok(Outcome::Exit(env.render(true)));
    }
    let mut out = hirsel_guard::output::stdout().lock();
    writeln!(out, "{line}")?;
    if new_store.is_some() {
        // A Store of another platform has no plan to show: the refusal is
        // the whole answer, never a schema difference.
        drop(out);
        let mut env = Envelope::read("check");
        env.fail(refusal(new_store));
        return Ok(Outcome::Exit(env.render(false)));
    }
    out.write_all(text.as_bytes())?;
    Ok(Outcome::Exit(exit))
}

/// The dry run's report of a snapshot of another platform (STORE-SPEC §15.6
/// "The dry-run's report"): its one `new store: ` line, whose text ends
/// "no upgrade exists; this release needs a new Store".
fn new_store(report: &str) -> Option<&str> {
    report
        .lines()
        .find_map(|line| line.strip_prefix("new store: "))
}

fn refusal(new_store: Option<&str>) -> Failure {
    match new_store {
        Some(text) => Failure::negative(crate::operator_cli::finite::RefusalCode::NewStore, text),
        None => Failure::negative(
            crate::operator_cli::finite::RefusalCode::SchemaRefused,
            "the schema cannot be applied to the Store it was planned against",
        ),
    }
}

#[cfg(test)]
mod tests {
    // Oracle: the report line STORE-SPEC §15.6 gives for a snapshot of
    // another platform. A refusal that misses it shows the platform boundary
    // as a schema difference.
    #[test]
    fn new_store_report_refuses_as_new_store() {
        let report = "hirsel dry-run\nnew store: the store's format word is 20 and this release's is 22: no upgrade exists; this release needs a new Store\n";
        let failure = super::refusal(super::new_store(report));
        assert_eq!(
            serde_json::to_value(failure.refusal.code).unwrap(),
            "new_store"
        );
        assert!(
            failure
                .refusal
                .message
                .ends_with("no upgrade exists; this release needs a new Store")
        );
        let refused = "refuse SE301 notes: field stars has no default\n";
        let failure = super::refusal(super::new_store(refused));
        assert_eq!(
            serde_json::to_value(failure.refusal.code).unwrap(),
            "schema_refused"
        );
    }
}
