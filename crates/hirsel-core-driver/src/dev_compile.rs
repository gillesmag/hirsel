use super::{DevTiming, Error, stopped};
use crate::{
    ContentHash, CorpusManifest,
    parse_cache::ParseCache,
    request::{Outcome, report_request_error},
    request_record,
};
use serde::{Deserialize, Serialize};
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
pub(super) enum ResultKind {
    Built(Option<ContentHash>),
    Unchanged,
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
            .arg(WORKER)
            .stdin(Stdio::from(OwnedFd::from(worker)))
            .stdout(Stdio::from(io::stderr().as_fd().try_clone_to_owned()?));
        hirsel_host_tools::die_with_parent(&mut command, libc::SIGTERM);
        Ok(Self {
            timing,
            child: command.spawn()?,
            channel: BufReader::new(parent),
        })
    }

    pub(super) fn build(
        &mut self,
        args: &[String],
        active: Option<ContentHash>,
    ) -> io::Result<ResultKind> {
        let mut request = serde_json::to_vec(&(args, active))?;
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

/// One build and the parse cache shared by the dev session's requests.
pub(crate) struct Build<'a> {
    pub(crate) parse: &'a mut ParseCache,
    pub(crate) request: Option<request_record::Request>,
    active: Option<ContentHash>,
    candidate: Option<ContentHash>,
    unchanged: bool,
}

impl Build<'_> {
    pub(crate) fn matches_active(
        &mut self,
        snapshot: ContentHash,
        inputs: &CorpusManifest,
    ) -> io::Result<bool> {
        let Some(request) = &self.request else {
            return Ok(false);
        };
        // The ordinary request may reuse checks across a change to an
        // authority ceiling and apply the new policy afterwards. Skipping
        // the whole build requires the ceilings and published pins too.
        let policy: Vec<_> = inputs
            .packages
            .iter()
            .filter_map(|package| {
                let ns = package.namespace.as_ref()?;
                Some((&package.package, &ns.authority, &ns.published_bindings))
            })
            .collect();
        let snapshot = crate::native::key("hirsel.dev-build.v1", &(snapshot, policy))?;
        let key = request.key(snapshot);
        self.candidate = Some(key);
        self.unchanged = self.active == Some(key);
        Ok(self.unchanged)
    }
}

pub(crate) fn in_worker() -> bool {
    std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(WORKER))
}

pub(crate) fn run_worker() -> i32 {
    match work() {
        Ok(()) => 0,
        Err(error) => report_request_error(error.as_ref()),
    }
}

fn work() -> Result<(), Error> {
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let null = File::open("/dev/null")?;
    // SAFETY: the worker has no other threads. Its protocol uses the private
    // close-on-exec duplicate, and tools read ordinary stdin.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut channel = BufReader::new(socket);
    let mut line = Vec::new();
    // A dev build can check the whole source closure in one request.
    let mut parse = ParseCache::new(128 << 20);
    while channel.read_until(b'\n', &mut line)? != 0 {
        let (args, active) = serde_json::from_slice(&line)?;
        line.clear();
        let mut build = Build {
            parse: &mut parse,
            request: None,
            active,
            candidate: None,
            unchanged: false,
        };
        let answer = match crate::request::build_for_dev(args, &mut build) {
            Ok(Outcome::Exit(0)) if build.unchanged => ResultKind::Unchanged,
            Ok(Outcome::Exit(0)) => ResultKind::Built(build.candidate),
            Ok(_) => ResultKind::Failed,
            Err(error) => {
                report_request_error(error.as_ref());
                ResultKind::Failed
            }
        };
        io::stdout().flush()?;
        io::stderr().flush()?;
        let mut reply = serde_json::to_vec(&answer)?;
        reply.push(b'\n');
        channel.get_ref().write_all(&reply)?;
    }
    Ok(())
}
