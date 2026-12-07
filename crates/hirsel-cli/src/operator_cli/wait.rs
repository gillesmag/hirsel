//! Deadline and interruption belong to the local observer of the host operation.
use super::finite::Failure;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy)]
pub(crate) struct Observer(Option<Instant>);

impl Observer {
    pub(crate) fn check(self) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        if INTERRUPTED.load(Ordering::Relaxed) {
            return Err(Error::new(ErrorKind::Interrupted, "observer detached"));
        }
        if self.0.is_some_and(|d| Instant::now() >= d) {
            return Err(Error::new(ErrorKind::TimedOut, "wait deadline reached"));
        }
        Ok(())
    }
}

pub(crate) struct Wait {
    observer: Cell<Observer>,
    idle: Option<Duration>,
    previous: libc::sigaction,
}

fn deadline(limit: Duration) -> Result<Instant, Failure> {
    Instant::now()
        .checked_add(limit)
        .ok_or_else(|| Failure::input("wait", "deadline out of range"))
}

impl Wait {
    pub fn start(limit: Option<Duration>) -> Result<Self, Failure> {
        Self::install(limit, None)
    }

    pub(super) fn start_deploy(limit: Option<Duration>) -> Result<Self, Failure> {
        let idle = limit.unwrap_or(Duration::from_secs(10 * 60));
        Self::install(Some(idle), Some(idle))
    }

    fn install(limit: Option<Duration>, idle: Option<Duration>) -> Result<Self, Failure> {
        let end = limit.map(deadline).transpose()?;
        // SAFETY: sigaction writes the previous action to an initialized slot. The
        // process has one CLI invocation, and its handler only sets an atomic flag.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            let mut previous = std::mem::zeroed();
            action.sa_sigaction = interrupted as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            INTERRUPTED.store(false, Ordering::Relaxed);
            if libc::sigaction(libc::SIGINT, &action, &mut previous) != 0 {
                return Err(Failure::io(std::io::Error::last_os_error()));
            }
            Ok(Self {
                observer: Cell::new(Observer(end)),
                idle,
                previous,
            })
        }
    }

    pub fn observer(&self) -> Observer {
        self.observer.get()
    }

    /// Renew on validated request progress. The stream and its writer each have
    /// a snapshot of the deadline and must use the renewed observer.
    pub(super) fn progress(&self) -> Result<Option<Observer>, Failure> {
        let Some(idle) = self.idle else {
            return Ok(None);
        };
        self.remaining()?;
        let observer = Observer(Some(deadline(idle)?));
        self.observer.set(observer);
        Ok(Some(observer))
    }

    pub fn remaining(&self) -> Result<Duration, Failure> {
        if INTERRUPTED.load(Ordering::Relaxed) {
            return Err(Failure::blocked(
                super::finite::RefusalCode::Interrupted,
                "observer detached",
            ));
        }
        match self.observer().0 {
            Some(end) => end
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(|| {
                    Failure::blocked(
                        super::finite::RefusalCode::Deadline,
                        "wait deadline reached",
                    )
                }),
            None => Ok(Duration::MAX),
        }
    }

    pub fn poll(&self) -> Result<(), Failure> {
        std::thread::sleep(self.remaining()?.min(Duration::from_millis(100)));
        self.remaining().map(|_| ())
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        // SAFETY: this action came from the successful installation in start.
        unsafe { libc::sigaction(libc::SIGINT, &self.previous, std::ptr::null_mut()) };
    }
}
