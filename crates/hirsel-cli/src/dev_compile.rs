use super::{DevTiming, Error, stopped};
use crate::request::{Outcome, report_request_error};
use hirsel_core_driver::{
    SourceSite,
    checked::RejectedCheck,
    dev_build::{Build, Session},
};
use hirsel_core_ids::ContentHash;
use hirsel_envelope::{Diagnostic, DiagnosticKind, RefusalCode};
use serde::{Deserialize, Serialize};
use std::os::unix::process::CommandExt;
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Write},
    net::Shutdown,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Child, Command, Stdio},
    thread,
    time::Instant,
};

pub(crate) const WORKER: &str = "--dev-build-worker";

#[derive(Serialize, Deserialize)]
pub(super) enum RequestKind {
    Build(Option<ContentHash>),
    Probe(ContentHash),
    Eval(crate::eval::EvalWireRequest),
}

#[derive(Serialize, Deserialize)]
pub(super) enum ResultKind {
    Built(Option<ContentHash>),
    /// The program runs in a process of its own.
    Executable,
    Unchanged,
    Changed,
    Failed(Option<Diagnostic>),
    Evaluated(crate::eval::EvalWireReply),
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Admitted(ContentHash),
    Finished(ResultKind),
}

fn send(mut channel: &UnixStream, reply: Reply) -> io::Result<()> {
    let mut line = serde_json::to_vec(&reply)?;
    line.push(b'\n');
    channel.write_all(&line)
}

pub(in crate::request) fn admitted(channel: &UnixStream, root: ContentHash) -> io::Result<()> {
    send(channel, Reply::Admitted(root))
}

fn safe_diagnostic(rule: &str, fallback: &'static str, site: &SourceSite) -> Diagnostic {
    let rule = hirsel_core_diag::rule(rule);
    // Do not send arbitrary compiler messages, source frames, or fixes to dev clients.
    let mut diagnostic = Diagnostic::error(
        DiagnosticKind::Refusal,
        RefusalCode::BuildRefused,
        rule.map_or(fallback, |rule| rule.title)
            .chars()
            .take(120)
            .collect::<String>(),
    );
    diagnostic.rule = rule.map(|rule| rule.id.to_owned());
    let mut site = site.clone();
    site.line_text = None;
    diagnostic.primary = Some(site);
    diagnostic
}

pub(in crate::request) fn capture_diagnostic(
    selected: Option<&mut Option<Diagnostic>>,
    output: &crate::request::output::Output<'_>,
) {
    if let Some(first) = selected {
        *first = first_diagnostic(&output.diagnostics, &output.incomplete, &output.resources);
    }
}

fn first_diagnostic(
    diagnostics: &[hirsel_core_driver::Diagnostic],
    incomplete: &[hirsel_core_driver::Diagnostic],
    resources: &[hirsel_core_driver::Diagnostic],
) -> Option<Diagnostic> {
    [
        (diagnostics, "Source refused"),
        (incomplete, "Compiler check incomplete"),
        (resources, "Compiler resource limit"),
    ]
    .into_iter()
    .find_map(|(group, fallback)| {
        let d = group.first()?;
        Some(safe_diagnostic(
            d.rule.as_deref().unwrap_or(""),
            fallback,
            d.primary.as_ref()?,
        ))
    })
}

fn rejected_diagnostic(error: &(dyn std::error::Error + 'static)) -> Option<Diagnostic> {
    let rejected = error
        .downcast_ref::<io::Error>()?
        .get_ref()?
        .downcast_ref::<RejectedCheck>()?;
    let product = &rejected.product;
    first_diagnostic(
        &product.machine_diagnostics().ok()?,
        &product.machine_incomplete().ok()?,
        &product.machine_resources().ok()?,
    )
}

impl super::Supervisor<'_> {
    pub(super) fn compiler_refused(&self, mut diagnostic: Diagnostic) {
        let site = diagnostic.primary.as_ref();
        self.channel.emit_error(
            diagnostic.rule.as_deref(),
            &diagnostic.message,
            site.map(|site| site.module.as_str())
                .filter(|file| !file.is_empty()),
            site.and_then(|site| site.line),
            site.and_then(|site| site.column),
        );
        if let Some(site) = &mut diagnostic.primary {
            site.module = "<redacted>".into();
        }
        self.control
            .failed(super::control::Cause::CompilerDiagnostic {
                diagnostic: Box::new(diagnostic),
            });
    }
}

pub(crate) struct BuildRequest<'a, 'session> {
    pub(crate) build: &'a mut Build<'session>,
    pub(crate) diagnostic: &'a mut Option<Diagnostic>,
    pub(crate) channel: &'a UnixStream,
}

pub(super) struct Compiler {
    timing: DevTiming,
    child: Child,
    channel: BufReader<UnixStream>,
}

impl Compiler {
    pub(super) fn start(timing: DevTiming) -> io::Result<Self> {
        let (parent, worker) = UnixStream::pair()?;
        parent.set_read_timeout(Some(timing.poll))?;
        #[expect(
            clippy::disallowed_methods,
            reason = "re-runs this CLI in the developer's own session"
        )]
        let mut command = Command::new(std::env::current_exe()?);
        command
            .process_group(0)
            .arg(WORKER)
            .stdin(Stdio::from(OwnedFd::from(worker)))
            .stdout(Stdio::from(io::stderr().as_fd().try_clone_to_owned()?));
        Ok(Self {
            timing,
            child: command.spawn()?,
            channel: BufReader::new(parent),
        })
    }

    fn request(
        &mut self,
        args: &[String],
        kind: RequestKind,
        mut on_admission: impl FnMut(ContentHash) -> io::Result<()>,
    ) -> io::Result<ResultKind> {
        let mut request = serde_json::to_vec(&(args, kind))?;
        request.push(b'\n');
        self.channel.get_ref().write_all(&request)?;
        let mut line = Vec::new();
        while !stopped() {
            match self.channel.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => match serde_json::from_slice(&line)? {
                    Reply::Admitted(root) => {
                        on_admission(root)?;
                        line.clear();
                    }
                    Reply::Finished(result) => return Ok(result),
                },
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        if stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the compiler process exited before answering",
        ))
    }
    pub(super) fn eval(
        &mut self,
        req: crate::eval::EvalWireRequest,
    ) -> io::Result<crate::eval::EvalWireReply> {
        match self.request(&[], RequestKind::Eval(req), |_| {
            Err(io::Error::other("unexpected release during evaluation"))
        })? {
            ResultKind::Evaluated(reply) => Ok(reply),
            _ => Err(io::Error::other(
                "the dev compiler returned a non-eval answer",
            )),
        }
    }
}

impl Drop for Compiler {
    fn drop(&mut self) {
        let _ = self.channel.get_ref().shutdown(Shutdown::Both);
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        // SAFETY: this is an unreaped child owned by the supervisor.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let deadline = Instant::now() + self.timing.stop_grace;
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(
                self.timing
                    .poll
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn in_worker() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(WORKER))
}

pub(crate) fn run_worker(compiler: hirsel_core_ids::CompilerIdentity) -> i32 {
    match work(compiler) {
        Ok(()) => 0,
        Err(error) => report_request_error(error.as_ref()),
    }
}

fn build_for_dev(
    compiler: hirsel_core_ids::CompilerIdentity,
    args: Vec<String>,
    build: BuildRequest<'_, '_>,
) -> Result<Outcome, Box<dyn std::error::Error>> {
    crate::request::launch::retry_damaged_body(|| match hirsel_cli_args::parse(args.clone())? {
        hirsel_cli_args::Action::Invoke(hirsel_cli_args::Invocation::Compiler(request))
            if request.command.name == "build" =>
        {
            *build.diagnostic = None;
            crate::request::dispatch::run_compiler(
                compiler,
                request,
                Some(BuildRequest {
                    build: &mut *build.build,
                    diagnostic: &mut *build.diagnostic,
                    channel: build.channel,
                }),
                false,
            )
        }
        _ => Err("the dev compiler expects a build request".into()),
    })
}

fn work(compiler: hirsel_core_ids::CompilerIdentity) -> Result<(), Error> {
    use hirsel_meter::trace;
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let parent = hirsel_host_tools::peer_pid(&socket).ok_or("missing dev supervisor peer")?;
    hirsel_rt_kernel::host::sys::exit_with_parent(parent)?;
    let null = File::open("/dev/null")?;
    // SAFETY: the worker has no other threads. Its protocol uses the private
    // close-on-exec duplicate, and tools read ordinary stdin.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut channel = BufReader::new(socket);
    let mut line = Vec::new();
    // A dev build can check the whole source closure in one request.
    let mut session = Session::default();
    let mut last_libraries: Option<String> = None;
    let tracing = trace::enabled();
    while channel.read_until(b'\n', &mut line)? != 0 {
        let (args, kind): (Vec<String>, RequestKind) = serde_json::from_slice(&line)?;
        line.clear();
        if let RequestKind::Eval(mut req) = kind {
            if req.libraries.is_none() {
                req.libraries = last_libraries.clone();
            }
            let answer =
                ResultKind::Evaluated(crate::eval::execute_warm(compiler, &mut session, &req));
            hirsel_guard::output::stdout().flush()?;
            hirsel_guard::output::stderr().flush()?;
            send(channel.get_ref(), Reply::Finished(answer))?;
            hirsel_core_driver::working_sets::release_unused_pages();
            continue;
        }
        if let Some(pos) = args.iter().position(|a| a == "--libraries")
            && let Some(val) = args.get(pos + 1)
        {
            last_libraries = Some(val.clone());
        }
        let mut build = match kind {
            RequestKind::Build(active) => Build::new(&mut session, active),
            RequestKind::Probe(active) => Build::probe(&mut session, active),
            RequestKind::Eval(_) => unreachable!(),
        };
        if tracing {
            trace::begin();
        }
        let mut diagnostic = None;
        let request = hirsel_core_driver::working_sets::DevRequest::begin();
        let result = build_for_dev(
            compiler,
            args,
            BuildRequest {
                build: &mut build,
                diagnostic: &mut diagnostic,
                channel: channel.get_ref(),
            },
        );
        let answer = match result {
            Ok(Outcome::Exit(0)) if build.unchanged() => ResultKind::Unchanged,
            Ok(Outcome::Exit(0)) if build.probing() => ResultKind::Changed,
            Ok(Outcome::Exit(0)) if build.executable_required() => ResultKind::Executable,
            Ok(Outcome::Exit(0)) => ResultKind::Built(build.candidate()),
            Ok(_) => ResultKind::Failed(diagnostic),
            Err(error) => {
                report_request_error(error.as_ref());
                ResultKind::Failed(diagnostic.or_else(|| rejected_diagnostic(error.as_ref())))
            }
        };
        if tracing {
            trace::finish();
        }
        hirsel_guard::output::stdout().flush()?;
        hirsel_guard::output::stderr().flush()?;
        send(channel.get_ref(), Reply::Finished(answer))?;
        drop(request);
        if tracing {
            // What the worker keeps between requests: its resident bytes once
            // the request's sets are settled and its free pages returned, and
            // its peak so far, which names the request that raised it.
            let split = hirsel_host_tools::resident_split();
            eprintln!(
                "hirsel-dev-settled {}",
                serde_json::json!({
                    "resident_bytes": hirsel_host_tools::resident_bytes(),
                    "anonymous_bytes": split.map(|(anonymous, _)| anonymous),
                    "file_bytes": split.map(|(_, file)| file),
                    "peak_bytes": hirsel_host_tools::peak_resident_bytes(),
                })
            );
        }
    }
    Ok(())
}

impl super::Supervisor<'_> {
    pub(super) fn compile(
        &mut self,
        args: &[String],
        kind: RequestKind,
    ) -> io::Result<(ResultKind, Option<super::packed::Admission>)> {
        let mut slot = self.compiler.lock().unwrap();
        if slot.is_none() {
            *slot = Some(Compiler::start(self.options.timing)?);
        }
        // This request alone owns the verdict. A repaired build can publish
        // again, and only its last admission can accompany the final reply.
        let mut admission = None;
        let answer = slot
            .as_mut()
            .expect("started compiler")
            .request(args, kind, |root| {
                admission = Some(self.admit_module(root));
                Ok(())
            });
        if answer.is_err() {
            *slot = None;
        }
        answer.map(|result| (result, admission))
    }

    pub(super) fn stop_compiler(&self) {
        *self.compiler.lock().unwrap() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn compiler_drop_terminates_and_reaps_child_without_zombie() {
        let (parent, worker) = UnixStream::pair().unwrap();
        let mut command = Command::new("/bin/sh");
        command
            .process_group(0)
            .args(["-c", "sleep 60"])
            .stdin(Stdio::from(OwnedFd::from(worker)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = command.spawn().unwrap();
        let pid = child.id() as libc::pid_t;
        let compiler = Compiler {
            timing: DevTiming {
                rescan: Duration::from_millis(200),
                poll: Duration::from_millis(5),
                stop_grace: Duration::from_secs(2),
                ready: Duration::from_secs(2),
                desk_timeline_bytes: 0,
            },
            child,
            channel: BufReader::new(parent),
        };
        drop(compiler);
        // SAFETY: signal 0 only checks whether `pid` still exists (including as a zombie).
        let alive = unsafe { libc::kill(pid, 0) };
        assert_eq!(alive, -1, "dropped compiler child {pid} still exists");
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH),
            "dropped compiler child {pid} must be reaped with no zombie remaining"
        );
    }
}
