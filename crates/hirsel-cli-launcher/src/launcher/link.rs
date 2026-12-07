//! The Fleet link helper (docs/spec/fleet.md FLT-10 "The link endpoint is a helper the
//! host starts"): `libexec/hirsel/fleet_link`, which the launcher runs in the host state
//! directory when the host asks with `StartLink`. One runs at a time, under the
//! incarnation it was started for. A start for another incarnation ends the earlier
//! helper first; its end is not reported, because the host that asked has no use for it.
//! The host restarts an ended helper itself, under its own backoff.
use crate::launcher::spawn::layout::Link as LinkSlot;
use hirsel_core_net::ingress::FLEET_UDP_ENV;
use std::fs::File;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::Command;

use super::ready::{Readiness, ReadyEvent, Watch};
use super::session::{End, Event, Status};
use super::{above_launch_slots, spawn, wait_pid};

struct Running {
    incarnation: u64,
    process: spawn::Spawned,
    exit: Watch,
}

pub(super) struct Link {
    /// The helper, its configured UDP address and `fleet.place.batch`; None in a launcher
    /// that starts no platform host.
    program: Option<(PathBuf, SocketAddr, u32)>,
    cwd: PathBuf,
    running: Option<Running>,
}

/// The link helper's positional arguments: LISTEN, NODE, INCARNATION, ROSTER-ROW and
/// `fleet.place.batch`.
fn args(listen: &str, node: u64, incarnation: u64, roster: &[u8], place_batch: u32) -> [String; 5] {
    [
        listen.to_owned(),
        node.to_string(),
        incarnation.to_string(),
        hirsel_core_ids::hex::encode(roster),
        place_batch.to_string(),
    ]
}

/// The link helper `program`'s command: a helper's environment, its socket's
/// designation and its services.
pub(super) fn command(program: &std::path::Path) -> io::Result<Command> {
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    command.env(FLEET_UDP_ENV, std::process::id().to_string());
    hirsel_launch::services(program)?.designate(&mut command)?;
    Ok(command)
}

impl Link {
    pub(super) fn new(program: Option<(PathBuf, SocketAddr, u32)>, cwd: PathBuf) -> Self {
        Self {
            program,
            cwd,
            running: None,
        }
    }

    pub(super) fn install_bucket(
        &self,
        envelope: &[u8],
        current: Option<&super::seat::Credentials>,
    ) -> io::Result<super::seat::Credentials> {
        super::seat::Credentials::attach(&self.cwd, envelope, current)
    }

    /// Run the helper for `incarnation`. One already running for it is left as it is.
    /// A start that fails is reported as the helper's end, so the host's backoff
    /// governs the next attempt.
    pub(super) fn start(
        &mut self,
        poll: &Readiness,
        listen: &str,
        node: u64,
        incarnation: u64,
        roster: &[u8],
    ) -> Option<Event> {
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.incarnation == incarnation)
        {
            return None;
        }
        self.end();
        match self.spawn(poll, listen, node, incarnation, roster) {
            Ok(running) => {
                self.running = Some(running);
                None
            }
            Err(error) => {
                eprintln!("hirsel launcher: cannot start fleet_link: {error}");
                Some(Event::LinkEnded(
                    incarnation,
                    End {
                        status: Status::Code(127),
                        report: None,
                        readable: false,
                        oom_kills: None,
                    },
                ))
            }
        }
    }

    fn spawn(
        &self,
        poll: &Readiness,
        listen: &str,
        node: u64,
        incarnation: u64,
        roster: &[u8],
    ) -> io::Result<Running> {
        let (program, configured, place_batch) = self
            .program
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no installed fleet_link"))?;
        if listen.parse::<SocketAddr>().ok().as_ref() != Some(configured) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "link address differs from host.fleet.listen",
            ));
        }
        let udp = UdpSocket::bind(configured)?;
        let mut command = command(program)?;
        command.args(args(listen, node, incarnation, roster, *place_batch));
        let null = File::options().read(true).open("/dev/null")?;
        let slots = vec![
            (above_launch_slots(udp.as_raw_fd())?, LinkSlot::Udp),
            (above_launch_slots(null.as_raw_fd())?, LinkSlot::Stdin),
            (above_launch_slots(libc::STDOUT_FILENO)?, LinkSlot::Stdout),
            (above_launch_slots(libc::STDERR_FILENO)?, LinkSlot::Stderr),
        ];
        let process = spawn::start(&command, &self.cwd, slots, None, false)?;
        match poll.watch_exit(&process) {
            Ok(exit) => Ok(Running {
                incarnation,
                process,
                exit,
            }),
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                Err(error)
            }
        }
    }

    /// The helper's end on this turn, if it ended.
    pub(super) fn turn(&mut self, events: &[ReadyEvent]) -> Option<Event> {
        if !self.running.as_ref()?.exit.fired(events) {
            return None;
        }
        let Running {
            incarnation,
            process,
            exit,
        } = self.running.take()?;
        drop(exit);
        let status = match wait_pid(process.pid()) {
            Ok(status) => match (
                status.code(),
                std::os::unix::process::ExitStatusExt::signal(&status),
            ) {
                (Some(code), _) => Status::Code(code),
                (None, Some(signal)) => Status::Signal(signal),
                (None, None) => Status::Code(-1),
            },
            Err(_) => Status::Code(-1),
        };
        Some(Event::LinkEnded(
            incarnation,
            End {
                status,
                report: None,
                readable: false,
                oom_kills: None,
            },
        ))
    }

    fn end(&mut self) {
        if let Some(running) = self.running.take() {
            drop(running.exit);
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::args;

    #[test]
    fn link_args_carry_place_batch_as_fifth_argument() {
        assert_eq!(
            args("127.0.0.1:7444", 1, 6, &[0xab, 0xcd], 2),
            ["127.0.0.1:7444", "1", "6", "abcd", "2"]
        );
        assert_eq!(
            args("127.0.0.1:7444", 1, 6, &[0xab, 0xcd], 64),
            ["127.0.0.1:7444", "1", "6", "abcd", "64"]
        );
    }
}
