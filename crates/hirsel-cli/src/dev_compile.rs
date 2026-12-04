use super::{DevTiming, Error, stopped};
use crate::request::{Outcome, report_request_error};
use hirsel_core_ids::ContentHash;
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
}

#[derive(Serialize, Deserialize)]
pub(super) enum ResultKind {
    Built(Option<ContentHash>),
    /// The program runs in a process of its own.
    Executable,
    Unchanged,
    Changed,
    Failed,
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

    pub(super) fn request(&mut self, args: &[String], kind: RequestKind) -> io::Result<ResultKind> {
        let mut request = serde_json::to_vec(&(args, kind))?;
        request.push(b'\n');
        self.channel.get_ref().write_all(&request)?;
        let mut line = Vec::new();
        while !stopped() {
            match self.channel.read_until(b'\n', &mut line) {
                Ok(0) => break,
                Ok(_) => return Ok(serde_json::from_slice(&line)?),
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

fn work(compiler: hirsel_core_ids::CompilerIdentity) -> Result<(), Error> {
    use hirsel_core_driver::meter::trace;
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
    let tracing = trace::enabled();
    while channel.read_until(b'\n', &mut line)? != 0 {
        let (args, kind) = serde_json::from_slice(&line)?;
        line.clear();
        let mut build = match kind {
            RequestKind::Build(active) => Build::new(&mut session, active),
            RequestKind::Probe(active) => Build::probe(&mut session, active),
        };
        if tracing {
            trace::begin();
        }
        let result = hirsel_core_driver::working_sets::retain_for_dev(|| {
            crate::request::build_for_dev(compiler, args, &mut build)
        });
        let answer = match result {
            Ok(Outcome::Exit(0)) if build.unchanged() => ResultKind::Unchanged,
            Ok(Outcome::Exit(0)) if build.probing() => ResultKind::Changed,
            Ok(Outcome::Exit(0)) if build.executable_required() => ResultKind::Executable,
            Ok(Outcome::Exit(0)) => ResultKind::Built(build.candidate()),
            Ok(_) => ResultKind::Failed,
            Err(error) => {
                report_request_error(error.as_ref());
                ResultKind::Failed
            }
        };
        if tracing {
            trace::finish();
        }
        io::stdout().flush()?;
        io::stderr().flush()?;
        let mut reply = serde_json::to_vec(&answer)?;
        reply.push(b'\n');
        channel.get_ref().write_all(&reply)?;
    }
    Ok(())
}

use hirsel_core_driver::dev_build::{Build, Session};

impl super::Supervisor<'_> {
    pub(super) fn compile(&mut self, args: &[String], kind: RequestKind) -> io::Result<ResultKind> {
        let answer = self
            .compiler
            .as_mut()
            .expect("started compiler")
            .request(args, kind);
        if answer.is_err() {
            self.compiler = None;
        }
        answer
    }
}
