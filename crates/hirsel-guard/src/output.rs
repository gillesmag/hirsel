//! Request output capture and non-blocking standard streams: waits out `EAGAIN`
//! without changing shared descriptor flags, and exits quietly on `EPIPE` unless
//! [`refuse_closed_streams`] is enabled for a long-lived resident.
use std::cell::RefCell;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

static REFUSE_CLOSED: AtomicBool = AtomicBool::new(false);

pub fn refuse_closed_streams() {
    REFUSE_CLOSED.store(true, Ordering::Relaxed);
}

const STDOUT_CLOSED: i32 = 0;
const STDERR_CLOSED: i32 = 128 + libc::SIGPIPE;

#[derive(Default)]
pub struct Captured {
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

pub(crate) type Sink = Arc<Mutex<Captured>>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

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

pub fn capturing() -> bool {
    SINK.with_borrow(Option::is_some)
}

pub(crate) fn sink() -> Option<Sink> {
    SINK.with_borrow(Clone::clone)
}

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

pub struct Patient<W>(W, i32);

pub fn stdout() -> Patient<io::Stdout> {
    Patient(io::stdout(), STDOUT_CLOSED)
}

pub fn stderr() -> Patient<io::Stderr> {
    Patient(io::stderr(), STDERR_CLOSED)
}

impl Patient<io::Stdout> {
    pub fn lock(&self) -> Patient<io::StdoutLock<'static>> {
        Patient(self.0.lock(), self.1)
    }
}

impl Patient<io::Stderr> {
    pub fn lock(&self) -> Patient<io::StderrLock<'static>> {
        Patient(self.0.lock(), self.1)
    }
}

impl<W: Write + AsFd> Patient<W> {
    /// Retries on `EAGAIN` (no bytes consumed); exits via `_exit` on `EPIPE` to skip exit handlers on a closed stream.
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
