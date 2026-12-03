//! `hirsel build --workspace` and `hirsel test --workspace` (cli.md, Building a
//! workspace): every member's request in one compiler session. The members run
//! at once on the jobs pool and share the session's exact derivations
//! ([`hirsel_core_driver::working_sets::share_workspace`]); each prints into
//! its own capture ([`hirsel_guard::output`]), which prints in member order.
use super::*;
use hirsel_pkg::{package_dir::MANIFEST, package_manifest::Manifest};
use std::io::Write;

/// A member's thread stack: twice the 8 MiB a lone request's main thread
/// usually has, for the same check and walk.
const MEMBER_STACK: usize = 16 << 20;

/// Whose output prints next: member `k` prints, and runs its tests, after
/// every member before it has. A member waits only for members before it,
/// which the pool takes first, so every wait ends.
#[derive(Default)]
struct Turn {
    next: std::sync::Mutex<usize>,
    passed: std::sync::Condvar,
}

impl Turn {
    /// Wait for member `k`'s turn; it passes to `k + 1` when the result drops,
    /// however the member ends.
    fn wait(&self, k: usize) -> impl Drop + '_ {
        let mut next = self
            .next
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *next < k {
            next = self
                .passed
                .wait(next)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        struct Pass<'a>(&'a Turn, usize);
        impl Drop for Pass<'_> {
            fn drop(&mut self) {
                *self
                    .0
                    .next
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = self.1 + 1;
                self.0.passed.notify_all();
            }
        }
        Pass(self, k)
    }
}

pub(super) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: Request<Opt>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    if invocation.options.iter().any(|option| {
        matches!(
            option,
            Opt::Output(_)
                | Opt::Entry(_)
                | Opt::Recipe(_)
                | Opt::Inputs(_)
                | Opt::Emit(_)
                | Opt::Json
                | Opt::Resident
                | Opt::Metrics(_)
                | Opt::ReleaseManifest(_)
                | Opt::LogicalChargeReport(_)
                | Opt::CoverageOut(_)
                | Opt::TestOutputs(_)
        )
    }) {
        return Err(
            "--workspace runs every member and refuses -o, --entry, --recipe, --inputs, \
                    --emit, --json, --resident, --metrics, --manifest, \
                    --logical-charge-report, --coverage-out and --test-outputs"
                .into(),
        );
    }
    let root = invocation.positional.clone().unwrap_or_else(|| ".".into());
    let manifest_path = Path::new(&root).join(MANIFEST);
    let manifest = hirsel_pkg::package_workspace::read_manifest(
        &std::fs::File::open(&root).map_err(|error| format!("{root}: {error}"))?,
        Path::new(&root),
    )?
    .map(|file| Manifest::parse(&file.bytes, &manifest_path))
    .transpose()?;
    let Some(Manifest {
        package,
        workspace: Some(workspace),
        ..
    }) = manifest
    else {
        return Err(format!(
            "{}: --workspace needs a workspace root; this is no workspace manifest",
            manifest_path.display()
        )
        .into());
    };
    // A root that is also a package is its own first member.
    let members: Vec<String> = package
        .map(|_| ".".to_owned())
        .into_iter()
        .chain(workspace.members)
        .collect();
    let pool = hirsel_guard::Pool {
        threads: hirsel_guard::jobs().min(members.len()),
        stack: MEMBER_STACK,
    };
    let turn = Turn::default();
    let codes = hirsel_core_driver::working_sets::share_workspace(|| {
        hirsel_guard::in_order_on(pool, members.iter().enumerate().collect(), |(k, member)| {
            let (code, session, printed) = run_member(compiler, &invocation, &root, member);
            // A test session stays on the thread that built it.
            let _turn = turn.wait(k);
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "== {member}")?;
            stdout.write_all(&printed.out)?;
            stdout.flush()?;
            drop(stdout);
            std::io::stderr().lock().write_all(&printed.err)?;
            Ok::<_, std::io::Error>(match session {
                Some(session) => match session.conclude() {
                    Ok(code) => code,
                    Err(error)
                        if hirsel_core_driver::is_recoverable_damaged_body(error.as_ref()) =>
                    {
                        let (retry_code, retry_session, retry_printed) =
                            super::launch::with_damaged_body_repair(|| {
                                run_member(compiler, &invocation, &root, member)
                            });
                        let mut stdout = std::io::stdout().lock();
                        stdout.write_all(&retry_printed.out)?;
                        stdout.flush()?;
                        drop(stdout);
                        std::io::stderr().lock().write_all(&retry_printed.err)?;
                        match retry_session {
                            Some(session) => session
                                .conclude()
                                .unwrap_or_else(|error| report_request_error(error.as_ref())),
                            None => retry_code,
                        }
                    }
                    Err(error) => report_request_error(error.as_ref()),
                },
                None => code,
            })
        })
    })?;
    let failed: Vec<(&String, i32)> = members
        .iter()
        .zip(codes)
        .filter(|&(_, code)| code != 0)
        .collect();
    let Some(&(_, code)) = failed.first() else {
        return conclude(Outcome::Exit(0));
    };
    let failed: Vec<String> = failed
        .iter()
        .map(|(member, code)| format!("{member} (exit {code})"))
        .collect();
    eprintln!("hirsel: members that failed: {}", failed.join(", "));
    conclude(Outcome::Exit(code))
}

/// `invocation` for `member` of the workspace at `root`, as `hirsel build
/// MEMBER` or `hirsel test MEMBER` would run it, with a build's executable in
/// the member's directory: its exit code, or the test session it built, and
/// what it printed.
fn run_member(
    compiler: hirsel_core_ids::CompilerIdentity,
    invocation: &Request<Opt>,
    root: &str,
    member: &str,
) -> (
    i32,
    Option<Box<hirsel_test_runner::test_run::TestSession>>,
    hirsel_guard::output::Captured,
) {
    let directory = format!("{root}/{member}");
    let mut options: Vec<Opt> = invocation
        .options
        .iter()
        .filter(|option| **option != Opt::Workspace)
        .cloned()
        .collect();
    if invocation.command.name == "build" {
        let program = output::default_path(OutputKind::Executable);
        options.push(Opt::Output(format!("{directory}/{}", program.display())));
    }
    let typed: Vec<_> = invocation
        .typed
        .iter()
        .filter(|(option, _)| *option != Opt::Workspace)
        .cloned()
        .collect();
    let (ran, printed) =
        hirsel_guard::output::capture(|| {
            match super::launch::retry_damaged_body(|| {
                let request = Request {
                    command: invocation.command,
                    options: options.clone(),
                    positional: Some(directory.clone()),
                    arguments: Vec::new(),
                    typed: typed.clone(),
                };
                run_compiler(compiler, request, None, false)
            }) {
                Ok(Outcome::Exit(code)) => (code, None),
                Ok(Outcome::Test(session)) => (0, Some(session)),
                Ok(Outcome::Launch(_)) => unreachable!("a build or test request launches nothing"),
                Err(error) => (report_request_error(error.as_ref()), None),
            }
        });
    // A member that panicked exits as a panicking request does.
    let (code, session) = ran.unwrap_or((101, None));
    (code, session, printed)
}
