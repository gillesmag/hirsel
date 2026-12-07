pub(super) use hirsel_rt_reactor::ready::Event as ReadyEvent;
use hirsel_rt_reactor::ready::{Event, Ready, Selector, Trigger};
use std::cell::Cell;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::rc::Rc;
use std::time::Duration;

pub(super) const READ: Ready = Ready::READABLE;
pub(super) const WRITE: Ready = Ready::WRITABLE;
pub(super) const CHANGE: Ready = Ready::CHANGED;
pub(super) const NONE: Ready = Ready::EMPTY;

/// A watch token identifies one registration for the lifetime of this selector.
pub(super) struct Readiness {
    selector: Rc<Selector>,
    exited_before_watch: Cell<bool>,
    last_token: Cell<u64>,
}

impl Readiness {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            selector: Rc::new(Selector::new()?),
            exited_before_watch: Cell::new(false),
            last_token: Cell::new(0),
        })
    }

    fn registration(&self, fd: Option<RawFd>) -> io::Result<Watch> {
        let token = self
            .last_token
            .get()
            .checked_add(1)
            .ok_or_else(|| io::Error::other("launcher watch tokens exhausted"))?;
        self.last_token.set(token);
        Ok(Watch {
            selector: Rc::clone(&self.selector),
            fd,
            token,
            interest: Ready::EMPTY,
            exited: false,
        })
    }

    pub(super) fn watch(&self, fd: RawFd, interest: Ready) -> io::Result<Watch> {
        let mut watch = self.registration(Some(fd))?;
        watch.set(interest)?;
        Ok(watch)
    }

    /// Watch `child`'s exit, reported once. A child that exited before the
    /// watch could be registered (Darwin's `EVFILT_PROC` refuses it with
    /// ESRCH) fires on every turn, and the next wait does not block.
    pub(super) fn watch_exit(&self, child: &super::spawn::Spawned) -> io::Result<Watch> {
        let (source, fd) = child.exit_source();
        self.watch_exit_source(source, fd)
    }

    pub(super) fn watch_exit_source(
        &self,
        source: hirsel_rt_reactor::ready::Child<'_>,
        fd: Option<RawFd>,
    ) -> io::Result<Watch> {
        let mut watch = self.registration(fd)?;
        match self.selector.add_exit(source, watch.token) {
            Ok(()) => watch.interest = READ,
            Err(error) if error.raw_os_error() == Some(libc::ESRCH) => {
                watch.exited = true;
                self.exited_before_watch.set(true);
            }
            Err(error) => return Err(error),
        }
        Ok(watch)
    }

    /// An interrupted wait reports no events.
    pub(super) fn wait(
        &self,
        timeout: Option<Duration>,
        events: &mut [Event],
    ) -> io::Result<usize> {
        let timeout = if self.exited_before_watch.take() {
            Some(Duration::ZERO)
        } else {
            timeout
        };
        match self.selector.wait(events, timeout) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(0),
            result => result,
        }
    }
}

/// Keep the registration with its descriptor. Drop the watch before the file,
/// since a serving process can still hold a duplicate of the listener.
pub(super) struct Watch {
    selector: Rc<Selector>,
    /// The watched descriptor; none for an exit the host reports by PID.
    fd: Option<RawFd>,
    token: u64,
    interest: Ready,
    /// The child exited before its watch was registered.
    exited: bool,
}

impl Watch {
    pub(super) fn set(&mut self, interest: Ready) -> io::Result<()> {
        if self.interest == interest {
            return Ok(());
        }
        // A PID exit watch is one-shot and needs no removal.
        let Some(fd) = self.fd else {
            self.interest = interest;
            return Ok(());
        };
        let token = self.token;
        if interest.is_empty() {
            self.selector.remove(fd)?;
        } else if self.interest.is_empty() {
            self.selector.add(fd, token, interest, Trigger::Level)?;
        } else {
            self.selector.modify(fd, token, interest)?;
        }
        self.interest = interest;
        Ok(())
    }

    pub(super) fn token(&self) -> u64 {
        self.token
    }

    pub(super) fn is_exited(&self) -> bool {
        self.exited
    }

    pub(super) fn fired(&self, events: &[Event]) -> bool {
        self.exited
            || !self.interest.is_empty() && events.iter().any(|event| event.token() == self.token)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.set(Ready::EMPTY);
    }
}

pub(super) fn pipe() -> io::Result<(File, OwnedFd)> {
    let (read, write) = hirsel_host_tools::pipe()?;
    // The writer is the child's; only the reader is nonblocking.
    // SAFETY: fcntl on an owned descriptor.
    if unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((File::from(read), write))
}
