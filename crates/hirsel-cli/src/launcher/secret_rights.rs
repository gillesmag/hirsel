//! Deliver the startup record without waiting on the child or retaining a writer
//! after it exits. EOF is part of the descriptor protocol.
use super::above_launch_slots;
use super::ready::{Readiness, Watch};
use hirsel_core_net::secret_rights::{self, SecretRight};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::Command;

pub(super) struct SecretDelivery {
    pub(super) watch: Watch,
    pipe: OwnedFd,
    bytes: secret_rights::Encoded,
    sent: usize,
}

impl SecretDelivery {
    pub(super) fn prepare<D: super::spawn::layout::Destination>(
        poll: &Readiness,
        command: &mut Command,
        slots: &mut Vec<(OwnedFd, D)>,
        slot: D,
        rights: &[SecretRight],
    ) -> io::Result<Self> {
        let (read, delivery) = Self::channel(poll, rights)?;
        slots.push((above_launch_slots(read.as_raw_fd())?, slot));
        command.env(
            secret_rights::SECRET_RIGHTS_ENV,
            secret_rights::designation(std::process::id() as i32, slot.number()),
        );
        Ok(delivery)
    }

    pub(super) fn channel(poll: &Readiness, rights: &[SecretRight]) -> io::Result<(OwnedFd, Self)> {
        let bytes = secret_rights::encode(rights)?;
        let (read, pipe) = secret_rights::pipe()?;
        let delivery = Self {
            watch: poll.watch(pipe.as_raw_fd(), super::ready::NONE)?,
            pipe,
            bytes,
            sent: 0,
        };
        Ok((read, delivery))
    }

    /// False leaves the remaining bytes for the next writable event.
    pub(super) fn send(&mut self) -> io::Result<bool> {
        loop {
            let bytes = &self.bytes[self.sent..];
            if bytes.is_empty() {
                return Ok(true);
            }
            // SAFETY: the pipe and bytes are live throughout the syscall.
            let written =
                unsafe { libc::write(self.pipe.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            match usize::try_from(written).map_err(|_| io::Error::last_os_error()) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => self.sent += count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(error),
            }
        }
    }
}
