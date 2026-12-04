//! Own the worker and its pipes until the reply is complete or its budget ends.
use crate::{Limit, Refusal, admission::Seat, unavailable};
use std::io::{self, BufWriter, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, Command, ExitStatus};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) struct Input<'a> {
    buffer: BufWriter<&'a mut dyn Write>,
    control: InputControl<'a>,
}

impl Write for Input<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.write(bytes)
    }

    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.buffer.write_all(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.buffer.flush()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct InputControl<'a> {
    worker_stdin: RawFd,
    deadline: Instant,
    abort: &'a AtomicBool,
}

impl<'a> Input<'a> {
    pub(crate) fn control(&self) -> InputControl<'a> {
        self.control
    }
}

impl InputControl<'_> {
    /// Only the input producer uses this control, while its stdin is open.
    /// A closed worker pipe interrupts a source that has no data ready.
    pub(crate) fn wait(&self, source: RawFd, events: libc::c_short) -> io::Result<()> {
        let mut fds = [
            libc::pollfd {
                fd: self.worker_stdin,
                events: 0,
                revents: 0,
            },
            libc::pollfd {
                fd: source,
                events,
                revents: 0,
            },
        ];
        loop {
            if self.abort.load(Ordering::Acquire) || Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            poll(&mut fds, self.deadline);
            if fds[0].revents != 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if fds[1].revents != 0 {
                return Ok(());
            }
        }
    }
}

pub(crate) struct Reply {
    pub(crate) status: ExitStatus,
    pub(crate) bytes: Vec<u8>,
    pub(crate) diagnostics: Vec<u8>,
}

// The caller can stop waiting at the deadline even if the kernel has yet to
// deliver SIGKILL. The reaper retains admission until it collects the child.
struct Process {
    child: Option<Child>,
    reap: mpsc::Sender<(Child, Seat)>,
    seat: Seat,
}

impl Process {
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let result = self.child.as_mut().unwrap().try_wait();
        if matches!(&result, Ok(Some(_)))
            || matches!(&result, Err(error) if error.raw_os_error() == Some(libc::ECHILD))
        {
            self.child = None;
        }
        result
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let Some(child) = &mut self.child else { return };
        // SAFETY: this is our unreaped child and it leads its own process group.
        unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
        let _ = child.kill();
        let _ = self.try_wait();
        if let Some(child) = self.child.take() {
            let _ = self.reap.send((child, self.seat.clone()));
        }
    }
}

const POLL: Duration = Duration::from_millis(1);

fn poll(fds: &mut [libc::pollfd], deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let timeout = remaining.min(POLL).as_millis() as libc::c_int;
    // SAFETY: the slice owns the initialized pollfd array for the call.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
}

fn nonblocking<T: AsRawFd>(pipe: T) -> io::Result<T> {
    let fd = pipe.as_raw_fd();
    // SAFETY: the pipe keeps fd open throughout both calls.
    let result = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags == -1 {
            flags
        } else {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK)
        }
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(pipe)
}

struct Writer<'a, T> {
    pipe: T,
    deadline: Instant,
    abort: &'a AtomicBool,
}

impl<T: Write + AsRawFd> Write for Writer<'_, T> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut fd = libc::pollfd {
            fd: self.pipe.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        loop {
            if self.abort.load(Ordering::Acquire) || Instant::now() >= self.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match self.pipe.write(bytes) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    poll(std::slice::from_mut(&mut fd), self.deadline);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.pipe.flush()
    }
}

struct Output<T> {
    pipe: Option<T>,
    bytes: Vec<u8>,
    limit: usize,
}

impl<T: Read + AsRawFd> Output<T> {
    fn new(pipe: Option<T>, limit: usize) -> io::Result<Self> {
        Ok(Self {
            pipe: pipe.map(nonblocking).transpose()?,
            bytes: Vec::new(),
            limit,
        })
    }

    fn read(&mut self, strict: bool) -> Result<bool, Refusal> {
        let Some(pipe) = &mut self.pipe else {
            return Ok(false);
        };
        let mut chunk = [0; 8192];
        match pipe.read(&mut chunk) {
            Ok(0) => {
                self.pipe = None;
                Ok(true)
            }
            Ok(count) => {
                let room = self.limit - self.bytes.len();
                if strict && count > room {
                    return Err(Refusal::Limit(Limit::Output));
                }
                // Continue draining diagnostics after their retained prefix fills.
                self.bytes.extend_from_slice(&chunk[..count.min(room)]);
                Ok(true)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(unavailable(error)),
        }
    }

    fn pollfd(&self) -> libc::pollfd {
        libc::pollfd {
            fd: self.pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        }
    }
}

pub(crate) fn run(
    command: &mut Command,
    seat: &Seat,
    wall_ms: u64,
    output_limit: usize,
    diagnostics_limit: usize,
    cancelled: &AtomicBool,
    write: impl FnOnce(&mut Input<'_>) -> io::Result<()> + Send,
) -> Result<Reply, Refusal> {
    let (reap, pending) = mpsc::channel::<(Child, Seat)>();
    // Set up reap custody before spawning, so thread creation failure cannot
    // leave a child without an owner.
    thread::Builder::new()
        .spawn(move || {
            if let Ok((mut child, _seat)) = pending.recv() {
                let _ = child.wait();
            }
        })
        .map_err(unavailable)?;
    let deadline = Instant::now() + Duration::from_millis(wall_ms);
    let mut process = Process {
        child: Some(command.spawn().map_err(unavailable)?),
        reap,
        seat: seat.clone(),
    };
    let child = process.child.as_mut().unwrap();
    let stdin = child
        .stdin
        .take()
        .map(nonblocking)
        .transpose()
        .map_err(unavailable)?;
    let mut output = Output::new(child.stdout.take(), output_limit).map_err(unavailable)?;
    let mut diagnostics =
        Output::new(child.stderr.take(), diagnostics_limit).map_err(unavailable)?;
    let abort = AtomicBool::new(false);
    let status = thread::scope(|scope| -> Result<_, Refusal> {
        let abort = &abort;
        let writer = stdin
            .map(|pipe| {
                thread::Builder::new().spawn_scoped(scope, move || {
                    let mut pipe = Writer {
                        pipe,
                        deadline,
                        abort,
                    };
                    let control = InputControl {
                        worker_stdin: pipe.pipe.as_raw_fd(),
                        deadline,
                        abort,
                    };
                    let mut input = Input {
                        buffer: BufWriter::with_capacity(64 << 10, &mut pipe as &mut dyn Write),
                        control,
                    };
                    let result = write(&mut input).and_then(|()| input.flush());
                    // Dropping BufWriter would retry sending pending bytes after
                    // an input error, even if those bytes failed verification.
                    let _ = input.buffer.into_parts();
                    result
                })
            })
            .transpose()
            .map_err(unavailable)?;
        let result = (|| {
            loop {
                if Instant::now() >= deadline {
                    return Err(Refusal::Limit(Limit::Wall));
                }
                if cancelled.load(Ordering::Acquire) {
                    return Err(unavailable("cancelled"));
                }
                let output_progress = output.read(true)?;
                let diagnostics_progress = diagnostics.read(false)?;
                // Keep the leader unreaped while a descendant might still
                // hold a pipe open. The leader pins the process group ID.
                if output.pipe.is_none()
                    && diagnostics.pipe.is_none()
                    && writer.as_ref().is_none_or(|writer| writer.is_finished())
                    && let Some(status) = process.try_wait().map_err(unavailable)?
                {
                    return Ok(status);
                }
                if !output_progress && !diagnostics_progress {
                    poll(&mut [output.pollfd(), diagnostics.pollfd()], deadline);
                }
            }
        })();
        abort.store(true, Ordering::Release);
        let status = result?;
        if let Some(writer) = writer {
            let written = writer
                .join()
                .map_err(|_| Refusal::Internal("worker input producer panicked".into()))?;
            // A worker can refuse before it has consumed its input. Preserve
            // its status in that case, even if closing stdin broke the pipe.
            if status.success() {
                written.map_err(|error| unavailable(format!("worker input: {error}")))?;
            }
        }
        Ok(status)
    })?;
    Ok(Reply {
        status,
        bytes: output.bytes,
        diagnostics: diagnostics.bytes,
    })
}
