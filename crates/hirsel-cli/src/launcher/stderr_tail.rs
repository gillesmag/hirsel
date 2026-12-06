//! The bounded tail of a dedicated child's standard error. A child that ends
//! in failure has its last lines in the launcher's log, so a startup refusal
//! reaches the operator rather than only its exit status.
use super::ready::{NONE, READ, Readiness, Watch};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, OwnedFd};

/// The bytes kept from the end of a child's standard error.
const KEPT: usize = 4096;

/// The read end of a child's standard error pipe and the bytes last read from
/// it. The launcher drains the pipe whenever it is readable, so the child's
/// writes never block on it, and keeps only the last [`KEPT`] bytes.
pub(super) struct StderrTail {
    /// Declared before the pipe so that it is dropped first.
    watch: Option<Watch>,
    pipe: Option<File>,
    kept: Vec<u8>,
}

impl StderrTail {
    /// A pipe whose write end becomes the child's standard error. It is
    /// watched once the child is kept ([`Self::arm`]).
    pub(super) fn pipe(poll: &Readiness) -> io::Result<(Self, OwnedFd)> {
        let (read, write) = super::ready::pipe()?;
        let watch = poll.watch(read.as_raw_fd(), NONE)?;
        let tail = Self {
            watch: Some(watch),
            pipe: Some(read),
            kept: Vec::new(),
        };
        Ok((tail, write))
    }

    /// Watch the pipe for readability, under the returned token.
    pub(super) fn arm(&mut self) -> io::Result<Option<u64>> {
        let Some(watch) = &mut self.watch else {
            return Ok(None);
        };
        watch.set(READ)?;
        Ok(Some(watch.token()))
    }

    /// Read what the pipe holds now. Once every writer has closed it, the
    /// read end is closed and no longer watched, and this returns its token.
    pub(super) fn drain(&mut self) -> Option<u64> {
        let pipe = self.pipe.as_mut()?;
        let mut buffer = [0; KEPT];
        loop {
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    self.kept.extend_from_slice(&buffer[..read]);
                    let excess = self.kept.len().saturating_sub(KEPT);
                    self.kept.drain(..excess);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return None,
                Err(_) => break,
            }
        }
        let token = self.watch.take().map(|watch| watch.token());
        self.pipe = None;
        token
    }

    /// The watched token while the pipe is open.
    pub(super) fn token(&self) -> Option<u64> {
        self.watch.as_ref().map(Watch::token)
    }

    /// The kept lines on one line, or None when the child wrote nothing.
    pub(super) fn text(&self) -> Option<String> {
        let text = String::from_utf8_lossy(&self.kept);
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        (!lines.is_empty()).then(|| lines.join(" | "))
    }
}
