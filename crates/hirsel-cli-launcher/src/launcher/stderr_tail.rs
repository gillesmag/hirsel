use super::ready::{NONE, READ, Readiness, Watch};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, OwnedFd};

const KEPT: usize = 4096;

pub(super) struct StderrTail {
    /// Declared before the pipe so that it is dropped first.
    watch: Option<Watch>,
    pipe: Option<File>,
    kept: Vec<u8>,
}

impl StderrTail {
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

    pub(super) fn arm(&mut self) -> io::Result<Option<u64>> {
        let Some(watch) = &mut self.watch else {
            return Ok(None);
        };
        watch.set(READ)?;
        Ok(Some(watch.token()))
    }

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

    pub(super) fn token(&self) -> Option<u64> {
        self.watch.as_ref().map(Watch::token)
    }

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
