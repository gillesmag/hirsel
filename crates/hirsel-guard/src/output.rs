//! Where a crate's prints go. A thread inside [`capture`] prints into the
//! buffers it returns, as do the [`crate::in_order_on`] workers it starts;
//! every other print goes to the process's streams, as `std`'s print macros
//! send it. `hirsel build --workspace` runs each member's request inside
//! one, and prints what it holds in member order. A crate whose prints
//! belong to a request defines `print!`, `println!`, `eprint!` and
//! `eprintln!` over [`write`] at its root, which shadows `std`'s in every
//! module of the crate.
//!
//! Standard output and standard error may be non-blocking: the process shares
//! them with a parent that set `O_NONBLOCK` on its end of a pipe or socket (an
//! ssh channel). A full one then refuses a write with `EAGAIN`, which `std`
//! returns as an error and its print macros turn into a panic. [`stdout`] and
//! [`stderr`] wait until the descriptor takes bytes again instead, and every
//! print through [`write`] uses them. They leave the descriptor's flags alone,
//! since the parent shares them.
//!
//! Every write to them may meet a reader that closed early (`hirsel explain
//! --list | head`). The process keeps Rust's ignored `SIGPIPE`, so such a
//! write returns `EPIPE`, here and on every other pipe the process writes,
//! where the code beside it reports the error. A closed standard stream ends
//! the process quietly instead: standard output with status 0, since its
//! reader took what it wanted, and standard error with the shell's SIGPIPE
//! status, since a diagnostic was lost. A resident compiler serves many
//! requests, so it calls [`refuse_closed_streams`], and a closed stream is the
//! request's write error, as any other.
use std::cell::RefCell;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// Whether a closed standard stream is a write error rather than the end of
/// the process.
static REFUSE_CLOSED: AtomicBool = AtomicBool::new(false);

/// Make a closed standard stream a write error, for a process that outlives
/// the readers of its streams (the resident compiler).
pub fn refuse_closed_streams() {
    REFUSE_CLOSED.store(true, Ordering::Relaxed);
}

/// The status a closed standard output ends the process with: its reader took
/// what it wanted.
const STDOUT_CLOSED: i32 = 0;
/// The status a closed standard error ends the process with, the shell's for
/// SIGPIPE: a diagnostic was lost.
const STDERR_CLOSED: i32 = 128 + libc::SIGPIPE;

/// What a request printed, to standard output and to standard error.
#[derive(Default)]
pub struct Captured {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

pub(crate) type Sink = Arc<Mutex<Captured>>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

/// Run `run` with this thread's prints held, and return them with its
/// result, or with the panic it ended in.
pub fn capture<T>(run: impl FnOnce() -> T) -> (std::thread::Result<T>, Captured) {
    let sink = Sink::default();
    let ran = within(Some(Arc::clone(&sink)), || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
    });
    let captured = Arc::into_inner(sink)
        .expect("the capture's workers have ended")
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner);
    (ran, captured)
}

/// Whether this thread's prints are held.
pub fn capturing() -> bool {
    SINK.with_borrow(Option::is_some)
}

/// This thread's sink, for the workers it starts.
pub(crate) fn sink() -> Option<Sink> {
    SINK.with_borrow(Clone::clone)
}

/// Run `run` with this thread's prints going to `sink`.
pub(crate) fn within<T>(sink: Option<Sink>, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<Sink>);
    impl Drop for Restore {
        fn drop(&mut self) {
            SINK.set(self.0.take());
        }
    }
    let _restore = Restore(SINK.replace(sink));
    run()
}

/// A standard stream whose writes wait out `EAGAIN`, and the status a write
/// that finds it closed ends the process with: see the module comment.
pub struct Patient<W>(W, i32);

/// The process's standard output, waiting while it is full.
pub fn stdout() -> Patient<io::Stdout> {
    Patient(io::stdout(), STDOUT_CLOSED)
}

/// The process's standard error, waiting while it is full.
pub fn stderr() -> Patient<io::Stderr> {
    Patient(io::stderr(), STDERR_CLOSED)
}

impl Patient<io::Stdout> {
    /// Hold standard output for a run of writes, as [`io::Stdout::lock`].
    pub fn lock(&self) -> Patient<io::StdoutLock<'static>> {
        Patient(self.0.lock(), self.1)
    }
}

impl Patient<io::Stderr> {
    /// Hold standard error for a run of writes, as [`io::Stderr::lock`].
    pub fn lock(&self) -> Patient<io::StderrLock<'static>> {
        Patient(self.0.lock(), self.1)
    }
}

impl<W: Write + AsFd> Patient<W> {
    /// Run `step` until the descriptor does not refuse it with `EAGAIN`. A
    /// refused write took no bytes, from the caller or from `std`'s buffer,
    /// so repeating it repeats nothing. A closed stream ends the process as
    /// the module comment says, without running exit handlers, as the signal
    /// would have: they would only write to the closed stream again.
    fn retry<T>(&mut self, mut step: impl FnMut(&mut W) -> io::Result<T>) -> io::Result<T> {
        loop {
            match step(&mut self.0) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    writable(self.0.as_fd())?
                }
                Err(error)
                    if error.kind() == io::ErrorKind::BrokenPipe
                        && !REFUSE_CLOSED.load(Ordering::Relaxed) =>
                {
                    // SAFETY: _exit ends the process without touching its state.
                    unsafe { libc::_exit(self.1) }
                }
                done => return done,
            }
        }
    }
}

impl<W: Write + AsFd> Write for Patient<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.retry(|inner| inner.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.retry(Write::flush)
    }
}

/// Wait until `fd` takes bytes, or reports the error or hangup the next
/// write will return.
fn writable(fd: std::os::fd::BorrowedFd<'_>) -> io::Result<()> {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    loop {
        // SAFETY: `poll` is one initialized `pollfd` that outlives the call.
        if unsafe { libc::poll(&mut poll, 1, -1) } >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Print `text` to standard error if `error`, else to standard output. A
/// write the stream refuses panics, as `std`'s print macros do.
pub fn write(error: bool, text: std::fmt::Arguments<'_>) {
    let Some(sink) = sink() else {
        let written = if error {
            stderr().lock().write_fmt(text)
        } else {
            stdout().lock().write_fmt(text)
        };
        if let Err(failure) = written {
            let stream = if error { "stderr" } else { "stdout" };
            panic!("failed printing to {stream}: {failure}");
        }
        return;
    };
    let mut captured = sink.lock().unwrap_or_else(PoisonError::into_inner);
    let stream = if error {
        &mut captured.err
    } else {
        &mut captured.out
    };
    stream.write_fmt(text).expect("a Vec takes every write");
}
