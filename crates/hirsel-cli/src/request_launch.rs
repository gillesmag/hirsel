use super::{Meter, Output, PathBuf};
use std::fs::File;
use std::io::{self, Write};
use std::os::{
    fd::{AsFd, FromRawFd},
    unix::{fs::MetadataExt, process::ExitStatusExt},
};

#[cfg(test)]
#[path = "run_signals_law.rs"]
mod signals_law;

use hirsel_launch::guest_exit;

/// What a request leaves for its caller: an exit status, the program it
/// built for `run` or `replay`, which the caller runs and whose status is the
/// request's, or a `test` request's session, whose launches the caller runs.
/// Captured workspace requests return their test listings for the workspace report.
/// A resident compiler's client runs the program and the tests itself, so
/// they have the client's terminal, signals, directory and environment.
pub enum Outcome {
    Exit(i32),
    Launch(Launch),
    Test(Box<hirsel_test_runner::test_run::TestSession>),
    TestList(crate::test_output::Listing),
}

/// The program a `run` or `replay` request built: its argument vector (the
/// runner's, then the executable's, then the request's), the variables it runs
/// with besides the caller's environment, and the scratch directory that holds
/// it until it has run.
pub struct Launch {
    pub argv: Vec<std::ffi::OsString>,
    pub env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    pub(crate) image: PathBuf,
    pub(crate) mode: crate::tape_cli::outputs::Mode,
    pub(crate) keep: Option<hirsel_core_driver::store::Scratch>,
}
impl Launch {
    /// Run the program and return the request's exit status: the program's,
    /// or 128 plus the signal number when a signal ended it.
    pub fn execute(
        argv: &[std::ffi::OsString],
        env: &[(std::ffi::OsString, std::ffi::OsString)],
    ) -> Result<i32, Box<dyn std::error::Error>> {
        Self::execute_mode(
            argv,
            env,
            &crate::tape_cli::outputs::Mode::Run,
            std::path::Path::new(&argv[0]),
        )
    }

    pub(crate) fn execute_mode(
        argv: &[std::ffi::OsString],
        env: &[(std::ffi::OsString, std::ffi::OsString)],
        mode: &crate::tape_cli::outputs::Mode,
        image: &std::path::Path,
    ) -> Result<i32, Box<dyn std::error::Error>> {
        #[expect(
            clippy::disallowed_methods,
            reason = "the request carries the run's whole environment, which envs sets"
        )]
        let mut command = std::process::Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .envs(env.iter().map(|(name, value)| (name, value)));
        let status = match mode {
            crate::tape_cli::outputs::Mode::Run => hirsel_launch::execute(&mut command, image),
            crate::tape_cli::outputs::Mode::Replay(dir) => {
                hirsel_launch::services(image)?.direct(&mut command)?;
                crate::tape_cli::outputs::execute(&mut command, dir.as_deref())
            }
        }
        .map_err(|e| format!("run execution {:?}: {e}", argv[0]))?;
        if !status.success() {
            eprintln!("hirsel: main {}", hirsel_launch::outcome_text(status));
        }
        Ok(match mode {
            crate::tape_cli::outputs::Mode::Run => guest_exit(status),
            crate::tape_cli::outputs::Mode::Replay(_) => status.code().unwrap_or(1),
        })
    }
}

#[path = "dev.rs"]
pub(crate) mod dev;
#[path = "dry_run.rs"]
pub(super) mod dry_run;
#[path = "fleet_cli.rs"]
pub(super) mod fleet_cli;
#[path = "store_cli.rs"]
pub(super) mod store_cli;

pub(crate) fn check_memory_limit(error: &(dyn std::error::Error + 'static)) {
    let mut current = Some(error);
    while let Some(err) = current {
        if let Some(io) = err.downcast_ref::<io::Error>() {
            hirsel_guard::exit_on_os_exhausted(io);
        }
        current = err.source();
    }
}

pub(crate) fn report_request_error(error: &(dyn std::error::Error + 'static)) -> i32 {
    check_memory_limit(error);
    // A failed request keeps the cache entries it did produce.
    let _ = hirsel_core_driver::store::commit_all();
    let mut stderr = hirsel_guard::output::stderr().lock();
    if let Some(damage) = error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::get_ref)
        .and_then(|inner| inner.downcast_ref::<crate::tape_cli::ReplayDamage>())
    {
        let _ = writeln!(stderr, "{damage}");
        1
    } else {
        let diagnostic = crate::toolchain::diagnostic(error);
        let _ = writeln!(stderr, "hirsel: {diagnostic}");
        2
    }
}

/// End a request with `outcome`. A one-shot process exits here, running the
/// program first for a launch: the in-memory graphs are the OS's to reclaim,
/// with no teardown. A resident compiler answers its client here, before the
/// request's frames unwind, and the request returns its outcome to the server.
/// `hirsel store rehearse` and `hirsel store backup|restore`: the commands that run a tool on a
/// store directory and exit with its status.
pub(super) fn store_tool(
    invocation: hirsel_cli_args::Request<hirsel_cli_args::StoreOption>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    let releases = matches!(invocation.command.name, "store verify" | "store repair")
        && invocation
            .options
            .iter()
            .any(|option| matches!(option, hirsel_cli_args::StoreOption::StoreRelease(_)));
    conclude(Outcome::Exit(
        if matches!(invocation.command.name, "store rehearse" | "store snapshot") || releases {
            dry_run::run(invocation)?
        } else {
            store_cli::run(invocation)?
        },
    ))
}

pub(super) fn module_worker() -> bool {
    std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(hirsel_core_ids::module_build::WORKER))
}

thread_local! {
    static STEP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether this thread's build is a step of another request. A step prints
/// its diagnostics and no summary line, and returns its outcome: the request
/// it is a step of prints the report and concludes.
fn step() -> bool {
    STEP.get()
}

/// Runs `build` as a step of the caller's request.
pub(super) fn as_step<T>(build: impl FnOnce() -> T) -> T {
    let outer = STEP.replace(true);
    let built = build();
    STEP.set(outer);
    built
}

thread_local! {
    /// The grammar command this thread's request runs. Its status leaves the
    /// process only when the command's entry declares it.
    static COMMAND: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Record the grammar command `args` select before the request runs: none
/// for a worker (`None`) or an unknown command.
pub(super) fn running(args: Option<&[String]>) {
    let command =
        args.and_then(|args| hirsel_cli_args::named(hirsel_cli_args::command_path(args)).ok());
    COMMAND.set(command.map(|command| command.name));
}

/// Refuse a status the running command does not declare
/// (`hirsel_cli_args::exits::admit`).
pub(super) fn admit(code: i32) -> i32 {
    if let Some(command) = COMMAND.get() {
        hirsel_cli_args::exits::admit(command, code);
    }
    code
}

pub(super) fn conclude(outcome: Outcome) -> Result<Outcome, Box<dyn std::error::Error>> {
    conclude_with_remote(outcome, None)
}

pub(super) fn conclude_with_remote(
    outcome: Outcome,
    remote: Option<&hirsel_core_driver::store::remote::Remote>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    conclude_observed(outcome, remote, None)
}

pub(super) fn conclude_request(
    outcome: Outcome,
    remote: Option<&hirsel_core_driver::store::remote::Remote>,
    historical: bool,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if historical {
        Ok(outcome)
    } else {
        conclude_with_remote(outcome, remote)
    }
}

pub(super) fn conclude_unchanged_build(
    remote: Option<&hirsel_core_driver::store::remote::Remote>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    conclude_observed(Outcome::Exit(0), remote, BuildCommit::start(None))
}

struct BuildCommit {
    start: std::time::Instant,
    compiled: usize,
    linked: bool,
}

impl BuildCommit {
    fn start(native: Option<&hirsel_core_driver::native::BuildProduct>) -> Option<Self> {
        hirsel_core_driver::store::commit_work_enabled().then(|| Self {
            start: std::time::Instant::now(),
            compiled: native.map_or(0, |product| product.compiled),
            linked: native.is_some_and(|product| product.linked),
        })
    }

    fn emit(&self, work: hirsel_core_driver::store::CommitWork, drain: &str, drain_ns: u128) {
        eprintln!(
            "hirsel-build-commit {}",
            serde_json::json!({
                "output_close_to_return_ns": self.start.elapsed().as_nanos(),
                "compiled": self.compiled,
                "linked": self.linked,
                "packs": work,
                "remote_drain": drain,
                "foreground_drain_ns": drain_ns,
            }),
        );
    }
}

fn conclude_observed(
    outcome: Outcome,
    remote: Option<&hirsel_core_driver::store::remote::Remote>,
    boundary: Option<BuildCommit>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    hirsel_core_driver::meter::trace::finish_code_reads();
    // A request's cache entries are committed before it answers or exits:
    // `process::exit` drops no store. A cache that fails to commit is a
    // later miss, never a wrong answer.
    let work = if boundary.is_some() {
        hirsel_core_driver::store::observe_commit(hirsel_core_driver::store::commit_all).1
    } else {
        let _ = hirsel_core_driver::store::commit_all();
        Default::default()
    };
    let finish_uploads = || {
        let drain = boundary
            .as_ref()
            .and(remote)
            .map(|_| std::time::Instant::now());
        if let Some(remote) = remote {
            remote.finish_uploads();
        }
        if let Some(boundary) = &boundary {
            let mode = if remote.is_some() {
                "foreground"
            } else {
                "none"
            };
            boundary.emit(
                work,
                mode,
                drain.map_or(0, |start| start.elapsed().as_nanos()),
            );
        }
    };
    if hirsel_core_driver::working_sets::serving() {
        // A test session retains its remote until its client finishes stepping it.
        // A served request's uploads drain in the background when its remote drops.
        if let Some(boundary) = &boundary {
            let mode = if remote.is_some() {
                "resident_background"
            } else {
                "none"
            };
            boundary.emit(work, mode, 0);
        }
        if let Outcome::Exit(code) = outcome {
            admit(code);
        }
        if !matches!(outcome, Outcome::Test(_)) {
            crate::resident::answer(&outcome);
        }
        return Ok(outcome);
    }
    // A workspace member's request returns its outcome to the workspace,
    // which prints the member's output and runs its tests in member order.
    if dev::compiler::in_worker() || hirsel_guard::output::capturing() {
        finish_uploads();
        return Ok(outcome);
    }
    match outcome {
        Outcome::TestList(_) => unreachable!("a workspace owns its member listings"),
        Outcome::Exit(code) => {
            admit(code);
            finish_uploads();
            std::process::exit(code)
        }
        Outcome::Test(session) => {
            let code = match session.conclude() {
                Ok(code) => code,
                Err(error)
                    if !repairing_damaged_body()
                        && hirsel_core_driver::is_recoverable_damaged_body(error.as_ref()) =>
                {
                    return Err(error);
                }
                Err(error) => report_request_error(error.as_ref()),
            };
            admit(code);
            finish_uploads();
            std::process::exit(code)
        }
        Outcome::Launch(launch) => {
            finish_uploads();
            let code =
                Launch::execute_mode(&launch.argv, &launch.env, &launch.mode, &launch.image)?;
            drop(launch);
            std::process::exit(admit(code))
        }
    }
}

pub(super) fn render_diagnostics(
    sources: &hirsel_core_driver::SourceFiles,
    diagnostics: &[hirsel_core_driver::Diagnostic],
    incomplete: &[hirsel_core_driver::Diagnostic],
    resources: &[hirsel_core_driver::Diagnostic],
) {
    for d in diagnostics.iter().chain(incomplete).chain(resources) {
        eprintln!("{}", hirsel_core_driver::render_diagnostic_text(sources, d));
    }
}

/// Print `output`, run a `run` request's executable, and exit with the
/// request's status.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish(
    output: &Output<'_>,
    command: &str,
    json: bool,
    sources: &hirsel_core_driver::SourceFiles,
    runner: &hirsel_test_runner::test_run::Runner,
    run_args: Vec<String>,
    record_path: Option<&str>,
    replay_view: &super::flags::ReplayView,
    profile: Option<&crate::prof_command::Run>,
    streams: Option<&[File; 2]>,
    mut run_output: Option<hirsel_core_driver::store::Scratch>,
    meter: &mut Meter,
    metrics: Option<PathBuf>,
    remote: Option<&hirsel_core_driver::store::remote::Remote>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if command == "build" && hirsel_core_driver::meter::trace::enabled() {
        let native = output.native.as_ref().map(|build| {
            let [single_pass, fallbacks] = hirsel_core_driver::cranelift_allocator_counts();
            serde_json::json!({
                "linked": build.linked,
                "link_patched": build.reach.link_patched,
                "link_route": build.reach.standalone_link.map(|link| link.route()),
                "link_decline": build.reach.standalone_link.and_then(|link| link.decline()),
                "objects_compiled": build.compiled,
                "single_pass_functions": single_pass,
                "backtracking_fallbacks": fallbacks,
            })
        });
        eprintln!(
            "hirsel-build-work {}",
            serde_json::json!({"native": native})
        );
    }
    if let Some(streams) = streams {
        let result = structured_run(output, runner, &run_args, record_path, profile, streams);
        meter.finish("output/render");
        if let Some(path) = metrics {
            meter.write_metrics(path)?;
        }
        if let Some(profile) = profile {
            profile.cleanup();
        }
        use crate::operator_cli::finite::{
            ContractMode, Diagnostic, DiagnosticKind, Effect, Envelope, ExitClass, Failure,
            Refusal, RefusalCode, RetryPolicy,
        };
        use serde_json::json;
        let mut env = Envelope::read(if profile.is_some() { "prof run" } else { "run" });
        env.contract = ContractMode::Execute;
        env.set_result(json!({"build":output,"guest":null}));
        match result {
            Ok(Some(status)) => {
                env.result_mut()["guest"] = json!({"exit":status.code(),"signal":status.signal()});
                if status.success() {
                    env.set_outcome("Exited", Effect::Committed);
                } else {
                    let exit = if profile.is_none() {
                        guest_exit(status)
                    } else {
                        1
                    };
                    let exit_class = if profile.is_none() {
                        ExitClass::Forwarded
                    } else {
                        ExitClass::Negative
                    };
                    let msg = format!("guest exited with {}", hirsel_launch::outcome_text(status));
                    let refusal = Refusal::new(
                        RefusalCode::GuestFailed,
                        exit_class,
                        msg.clone(),
                        RetryPolicy::None,
                        None,
                    );
                    let diag =
                        Diagnostic::error(DiagnosticKind::Runtime, RefusalCode::GuestFailed, msg);
                    env.fail(Failure::with_diagnostics(refusal, vec![diag]).with_exit(exit));
                    env.set_outcome("GuestFailed", Effect::Committed);
                }
            }
            Ok(None) => {
                let mut diags = collect_output_diagnostics(output, true);
                if diags.is_empty() {
                    diags.push(Diagnostic::error(
                        DiagnosticKind::Refusal,
                        RefusalCode::BuildRefused,
                        "the compiler did not produce an executable",
                    ));
                }
                let refusal = Refusal::new(
                    RefusalCode::BuildRefused,
                    ExitClass::Negative,
                    "the compiler did not produce an executable",
                    RetryPolicy::None,
                    None,
                );
                env.fail(Failure::with_diagnostics(refusal, diags));
            }
            Err(error) => env.fail(Failure::negative(
                RefusalCode::LaunchFailed,
                &error.to_string(),
            )),
        }
        return conclude_with_remote(Outcome::Exit(env.render(true)), remote);
    }
    if (json || replay_view.telemetry.is_some()) && command == "tape replay" && profile.is_none() {
        use crate::operator_cli::finite::{
            ContractMode, Diagnostic, DiagnosticKind, Envelope, ExitClass, Failure, Refusal,
            RefusalCode, RetryPolicy,
        };
        use serde_json::json;
        let mut env = Envelope::read(command.to_owned());
        env.contract = ContractMode::Execute;
        env.set_result(json!({"build":output,"guest":null}));
        if let Some(native) = &output.native {
            let path = std::fs::canonicalize(&native.executable)?;
            let mut guest = runner.command(&path)?;
            guest.args(run_args).stdout(std::process::Stdio::null());
            crate::tape_cli::verdict::execute(
                &mut guest,
                replay_view.output.as_deref(),
                replay_view.telemetry.as_deref(),
                false,
                &mut env,
            )?;
        } else {
            let mut diags = collect_output_diagnostics(output, true);
            if diags.is_empty() {
                diags.push(Diagnostic::error(
                    DiagnosticKind::Refusal,
                    RefusalCode::BuildRefused,
                    "the compiler did not produce a replay executable",
                ));
            }
            let refusal = Refusal::new(
                RefusalCode::BuildRefused,
                ExitClass::Negative,
                "the compiler did not produce a replay executable",
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, diags));
        }
        meter.finish("output/render");
        if let Some(path) = metrics {
            meter.write_metrics(path)?;
        }
        return conclude_with_remote(Outcome::Exit(env.render(json)), remote);
    }
    if command == "build" && module_worker() {
        use hirsel_core_ids::module_build::ModuleBuild;
        let reply = if let Some(reason) = &output.module_unsupported {
            ModuleBuild::Unsupported(reason.clone())
        } else if !output.resources.is_empty() || !output.incomplete.is_empty() {
            ModuleBuild::ToolRefusal
        } else if !output.diagnostics.is_empty() {
            ModuleBuild::Rejected
        } else if output.native.is_some() && output.stopped.is_none() {
            ModuleBuild::Built
        } else {
            ModuleBuild::ToolRefusal
        };
        render_diagnostics(
            sources,
            &output.diagnostics,
            &output.incomplete,
            &output.resources,
        );
        if let Some(stop) = &output.stopped {
            eprintln!("{stop}");
        }
        println!("{}", serde_json::to_string(&reply)?);
    } else if json {
        // docs/spec/cli.md, "Checking packages" and "Building packages": canonical v2
        // Envelope for `check`, `fix`, `build`, and `image` (G-99: diagnostics at top level).
        use crate::operator_cli::finite::{
            ContractMode, Effect, Envelope, ExitClass, Failure, Refusal, RefusalCode, RetryPolicy,
        };
        let build = command == "build";
        let mut env = Envelope::read(if output.fix.is_some() {
            "fix".to_owned()
        } else {
            command.to_owned()
        });
        let mut result_val = serde_json::to_value(output)?;
        if let Some(sizing) = &output.sizing {
            result_val["sizing"] = sizing.json.clone();
        }
        if let Some(report) = output.fix {
            env.contract = ContractMode::Execute;
            let effect = if report.applied.is_empty() {
                Effect::None
            } else {
                Effect::Committed
            };
            env.set_outcome("Checked", effect);
            result_val = serde_json::json!({"check":result_val,"fix":report});
        } else if build {
            env.contract = ContractMode::Execute;
            let effect = if output.native.is_some() {
                Effect::Committed
            } else {
                Effect::None
            };
            env.set_outcome("Built", effect);
        }
        env.set_result(result_val);
        let all_diags = collect_output_diagnostics(output, build);
        if let Some(resource) = output.resources.first() {
            let refusal = Refusal::new(
                RefusalCode::CompilerResourceRefused,
                ExitClass::Invalid,
                resource.message.clone(),
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, all_diags));
        } else if !output.incomplete.is_empty() {
            let refusal = Refusal::new(
                RefusalCode::CompilerGap,
                ExitClass::Invalid,
                "the compiler could not finish checking the package",
                RetryPolicy::None,
                Some("package".into()),
            );
            env.fail(Failure::with_diagnostics(refusal, all_diags));
        } else if !output.diagnostics.is_empty() {
            env.next = diagnostic_next_actions(&output.diagnostics, output.fix.is_none());
            let code = if build {
                RefusalCode::BuildRefused
            } else {
                RefusalCode::CheckRefused
            };
            let refusal = Refusal::new(
                code,
                ExitClass::Negative,
                "the package has diagnostics",
                RetryPolicy::None,
                None,
            );
            env.fail(Failure::with_diagnostics(refusal, all_diags));
        } else if let Some(stop) = &output.stopped {
            let refusal = Refusal::new(
                RefusalCode::InvalidInput,
                ExitClass::Invalid,
                stop.clone(),
                RetryPolicy::None,
                Some("package".into()),
            );
            env.fail(Failure::with_diagnostics(refusal, all_diags));
        }
        env.render(true);
    } else {
        render_diagnostics(
            sources,
            &output.diagnostics,
            &output.incomplete,
            &output.resources,
        );
        if let Some(sizing) = &output.sizing {
            for line in &sizing.lines {
                println!("{line}");
            }
        }
        // Behind a printed refusal an instance stop is its consequence.
        if let Some(stop) = &output.stopped
            && (output.diagnostics.is_empty() && output.incomplete.is_empty()
                || !stop.starts_with("instances: "))
        {
            eprintln!("{stop}");
        }
        if !step()
            && command != "run"
            && command != "tape replay"
            && (!output.accepted || output.stopped.is_none())
        {
            println!(
                "{}: {} files, {} checked definitions",
                if output.accepted {
                    "accepted"
                } else {
                    "not accepted"
                },
                output.files,
                output.checked_definitions
            );
            if let Some(placement) = output
                .native
                .as_ref()
                .and_then(|build| build.placement.as_ref())
            {
                print!("{placement}");
            }
        }
    }
    let commit = (command == "build")
        .then(|| BuildCommit::start(output.native.as_ref()))
        .flatten();
    let mut launch = None;
    let run_exit = if command == "run" || command == "tape replay" {
        if let Some(native) = &output.native {
            let path = std::fs::canonicalize(&native.executable)?;
            if let Some(profile) = profile {
                let status = profile.capture(&path, &run_args, record_path, None)?;
                if !status.success() {
                    eprintln!("hirsel: main {}", hirsel_launch::outcome_text(status));
                }
                Some(if command == "run" {
                    i32::from(!status.success())
                } else {
                    status.code().unwrap_or(1)
                })
            } else {
                let program = runner.command(&path)?;
                let mut argv = vec![program.get_program().to_owned()];
                argv.extend(program.get_args().map(ToOwned::to_owned));
                argv.extend(run_args.into_iter().map(Into::into));
                let env = (command == "run")
                    .then_some(record_path)
                    .flatten()
                    .map(|record| ("HIRSEL_RECORD".into(), record.into()))
                    .into_iter()
                    .collect();
                let mode = if command == "tape replay" {
                    crate::tape_cli::outputs::Mode::Replay(replay_view.output.clone())
                } else {
                    crate::tape_cli::outputs::Mode::Run
                };
                launch = Some(Launch {
                    image: path,
                    argv,
                    env,
                    mode,
                    keep: run_output.take(),
                });
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let exit = if let Some(code) = run_exit {
        code
    } else if !output.incomplete.is_empty() || !output.resources.is_empty() {
        2
    } else if !output.diagnostics.is_empty() {
        1
    } else {
        i32::from(output.stopped.is_some()) * 2
    };
    meter.finish("output/render");
    if let Some(path) = metrics {
        meter.write_metrics(path)?;
    }
    if let Some(profile) = profile {
        profile.cleanup();
    }
    drop(run_output);
    let outcome = launch.map_or(Outcome::Exit(exit), Outcome::Launch);
    if step() {
        return Ok(outcome);
    }
    conclude_observed(outcome, remote, commit)
}

/// Serve one request in a resident compiler: [`super::main`]'s request, with its
/// error answered as main reports it.
pub(crate) fn serve(compiler: hirsel_core_ids::CompilerIdentity, args: Vec<String>) -> Outcome {
    match retry_damaged_body(|| super::dispatch::run(compiler, args.clone())) {
        Ok(outcome) => outcome,
        Err(e) => {
            let outcome = Outcome::Exit(admit(report_request_error(e.as_ref())));
            crate::resident::answer(&outcome);
            outcome
        }
    }
}

thread_local! {
    static REPAIR_DAMAGED_BODY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn repairing_damaged_body() -> bool {
    REPAIR_DAMAGED_BODY.get()
}

pub(super) fn should_retry_damaged_body(error: &(dyn std::error::Error + 'static)) -> bool {
    !repairing_damaged_body() && hirsel_core_driver::is_recoverable_damaged_body(error)
}

pub(super) fn driver(
    compiler: hirsel_core_ids::CompilerIdentity,
    diagnostic_paths: hirsel_core_driver::diagnostics::DiagnosticPaths,
) -> hirsel_core_driver::Driver {
    let mut driver =
        hirsel_core_driver::Driver::new(compiler).with_diagnostic_paths(diagnostic_paths);
    driver.verify_body_ir = repairing_damaged_body();
    driver
}

pub(super) fn handle_native_stop(
    e: &hirsel_core_driver::NativeStop,
    module_unsupported: &mut Option<String>,
) -> Result<String, Box<dyn std::error::Error>> {
    if should_retry_damaged_body(e) {
        return Err(
            io::Error::other(hirsel_core_driver::DamagedBody::recoverable(e.to_string())).into(),
        );
    }
    if let hirsel_core_driver::NativeStop::ForeignRecording { site, .. } = e {
        eprintln!("{site}: recording refusal site");
    }
    if let hirsel_core_driver::NativeStop::Module(reason) = e {
        *module_unsupported = Some(reason.clone());
    }
    Ok(crate::toolchain::diagnostic(e))
}

pub(super) fn with_damaged_body_repair<T>(run: impl FnOnce() -> T) -> T {
    let previous = REPAIR_DAMAGED_BODY.replace(true);
    let result = run();
    REPAIR_DAMAGED_BODY.set(previous);
    result
}

pub(super) fn retry_damaged_body<T>(
    mut run: impl FnMut() -> Result<T, Box<dyn std::error::Error>>,
) -> Result<T, Box<dyn std::error::Error>> {
    match run() {
        Err(error)
            if !repairing_damaged_body()
                && hirsel_core_driver::is_recoverable_damaged_body(error.as_ref()) =>
        {
            with_damaged_body_repair(run)
        }
        result => result,
    }
}

pub(super) fn guest_streams() -> io::Result<[File; 2]> {
    let control = File::from(io::stdout().as_fd().try_clone_to_owned()?).metadata()?;
    let output = |fd| {
        // SAFETY: fcntl checks the inherited descriptor and returns a new descriptor.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || flags & libc::O_ACCMODE == libc::O_RDONLY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("redirect writable fd {fd} before structured execution"),
            ));
        }
        // SAFETY: fcntl checks fd again and returns a unique close-on-exec descriptor.
        let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5) };
        if copy < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: copy is owned by this call.
        let file = unsafe { File::from_raw_fd(copy) };
        let guest = file.metadata()?;
        if (guest.dev(), guest.ino()) == (control.dev(), control.ino()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("fd {fd} shares the JSON output destination"),
            ));
        }
        Ok(file)
    };
    Ok([output(3)?, output(4)?])
}

fn structured_run(
    output: &Output<'_>,
    runner: &hirsel_test_runner::test_run::Runner,
    args: &[String],
    record_path: Option<&str>,
    profile: Option<&crate::prof_command::Run>,
    streams: &[File; 2],
) -> Result<Option<std::process::ExitStatus>, Box<dyn std::error::Error>> {
    let Some(native) = &output.native else {
        return Ok(None);
    };
    let launch = || -> Result<_, Box<dyn std::error::Error>> {
        let path = std::fs::canonicalize(&native.executable)?;
        if let Some(profile) = profile {
            return profile.capture(&path, args, record_path, Some(streams));
        }
        let [stdout, stderr] = streams;
        let mut program = runner.command(&path)?;
        program
            .args(args)
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?);
        if let Some(path) = record_path {
            program.env("HIRSEL_RECORD", path);
        }
        Ok(hirsel_launch::execute(&mut program, &path)?)
    };
    launch().map(Some)
}

fn collect_output_diagnostics(
    output: &Output<'_>,
    build: bool,
) -> Vec<hirsel_envelope::Diagnostic> {
    let mut diags: Vec<hirsel_envelope::Diagnostic> = Vec::with_capacity(
        output.diagnostics.len() + output.incomplete.len() + output.resources.len() + 1,
    );
    for d in &output.diagnostics {
        let mut d = d.clone();
        if build && d.code == hirsel_envelope::RefusalCode::CheckRefused {
            d.code = hirsel_envelope::RefusalCode::BuildRefused;
        }
        diags.push(d);
    }
    diags.extend(output.incomplete.iter().cloned());
    diags.extend(output.resources.iter().cloned());
    if let Some(stop) = &output.stopped {
        let mut d = hirsel_envelope::Diagnostic::error(
            hirsel_envelope::DiagnosticKind::Input,
            hirsel_envelope::RefusalCode::InvalidInput,
            stop.clone(),
        );
        d.field = Some("package".into());
        diags.push(d);
    }
    diags
}

fn diagnostic_next_actions(
    diagnostics: &[hirsel_core_driver::Diagnostic],
    include_fix: bool,
) -> Vec<hirsel_envelope::NextAction> {
    next_actions_for(
        diagnostics.iter().filter_map(|d| {
            let rule = d.rule.as_deref()?;
            Some((
                rule,
                d.explain.as_ref().map(|e| e.command.as_str()),
                d.fixes.as_slice(),
            ))
        }),
        include_fix,
    )
}

fn next_actions_for<'a>(
    diagnostics: impl IntoIterator<Item = (&'a str, Option<&'a str>, &'a [hirsel_core_driver::Fix])>,
    include_fix: bool,
) -> Vec<hirsel_envelope::NextAction> {
    use hirsel_core_driver::Applicability;
    use hirsel_envelope::NextAction;
    use std::collections::BTreeSet;

    let mut actions = Vec::new();
    let mut suggest_fix = false;
    let mut seen_rules = BTreeSet::new();
    for (rule, explain, fixes) in diagnostics {
        if include_fix
            && !suggest_fix
            && fixes.len() == 1
            && fixes[0].applicability == Applicability::Safe
        {
            suggest_fix = true;
            actions.insert(
                0,
                NextAction::Fix {
                    argv: vec!["hirsel".into(), "fix".into()],
                    applicability: Applicability::Safe,
                },
            );
        }
        let Some(command) = explain else {
            continue;
        };
        if seen_rules.insert(rule) {
            actions.push(NextAction::Explain {
                rule: rule.to_owned(),
                argv: command.split_whitespace().map(str::to_owned).collect(),
            });
        }
    }
    actions
}

#[cfg(test)]
mod diagnostic_next_tests {
    use super::next_actions_for;
    use hirsel_core_driver::{Applicability, Fix};
    use hirsel_envelope::NextAction;

    #[test]
    fn diagnostic_next_actions_dedupes_rules_skips_unknown_and_suggests_safe_fix() {
        let safe = [Fix {
            applicability: Applicability::Safe,
            edits: vec![],
            signature: None,
        }];
        let none: [Fix; 0] = [];
        let rows: [(&str, Option<&str>, &[Fix]); 4] = [
            ("OWN-7", Some("hirsel explain OWN-7"), &safe),
            ("OWN-7", Some("hirsel explain OWN-7"), &none),
            ("SYNTH-999", None, &none),
            ("LANG-11", Some("hirsel explain LANG-11"), &none),
        ];
        assert_eq!(
            next_actions_for(rows, true),
            vec![
                NextAction::Fix {
                    argv: vec!["hirsel".into(), "fix".into()],
                    applicability: Applicability::Safe,
                },
                NextAction::Explain {
                    rule: "OWN-7".into(),
                    argv: vec!["hirsel".into(), "explain".into(), "OWN-7".into()],
                },
                NextAction::Explain {
                    rule: "LANG-11".into(),
                    argv: vec!["hirsel".into(), "explain".into(), "LANG-11".into()],
                },
            ]
        );
        assert_eq!(
            next_actions_for(rows, false),
            vec![
                NextAction::Explain {
                    rule: "OWN-7".into(),
                    argv: vec!["hirsel".into(), "explain".into(), "OWN-7".into()],
                },
                NextAction::Explain {
                    rule: "LANG-11".into(),
                    argv: vec!["hirsel".into(), "explain".into(), "LANG-11".into()],
                },
            ]
        );
    }
}
