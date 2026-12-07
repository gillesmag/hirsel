//! A removal helper owns only the authorized seat descriptor and its Bucket client.
//! The catalog resends the durable permit after a failed helper or launcher restart.
use crate::launcher::spawn::layout::Eraser;
use hirsel_core_net::secret_rights::{
    FLEET_SEAT, MAX_ERASE_JOB_BYTES, SEAT_ERASE_JOB, SecretRight, label,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::ready::{Readiness, ReadyEvent, Watch};
use super::seat::Credentials;
use super::secret_rights::SecretDelivery;
use super::session::{Event, Seat};
use super::{above_launch_slots, spawn, wait_pid};

struct Running {
    generation: u64,
    claim: Vec<u8>,
    process: spawn::Spawned,
    exit: Watch,
    delivery: Option<SecretDelivery>,
}

pub(super) struct Erasures {
    state: PathBuf,
    running: BTreeMap<u64, Running>,
    failures: super::seat::BucketLog,
}

/// The eraser `program`'s command: a helper's environment and its `services`.
pub(super) fn command(program: &Path, services: &hirsel_launch::Services) -> io::Result<Command> {
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    services.designate(&mut command)?;
    Ok(command)
}

impl Erasures {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            state: state.into(),
            running: BTreeMap::new(),
            failures: super::seat::BucketLog::new("hirsel launcher: seat erasers"),
        }
    }

    pub(super) fn start(
        &mut self,
        poll: &Readiness,
        place: u64,
        generation: u64,
        seat: &Seat,
        claim: Vec<u8>,
        credentials: Option<&Credentials>,
    ) -> io::Result<()> {
        if self.running.contains_key(&place) {
            return Ok(());
        }
        if claim.is_empty() || claim.len() > MAX_ERASE_JOB_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid erase job size",
            ));
        }
        let program = crate::operator_cli::installed("store_erase")
            .map_err(|e| io::Error::other(e.to_string()))?;
        let mut services = hirsel_launch::services(&program)?;
        let mut records =
            super::seat::bucket_rights(seat, credentials, &mut services.resolver, &self.state)?;
        records.push(SecretRight {
            label: label(FLEET_SEAT, SEAT_ERASE_JOB),
            policy: "text".into(),
            material: hirsel_core_ids::hex::encode(&claim).into_bytes().into(),
        });
        let mut command = command(&program, &services)?;
        let null = File::options().read(true).write(true).open("/dev/null")?;
        let mut slots = Vec::new();
        for fd in [Eraser::Stdin, Eraser::Stdout, Eraser::Stderr] {
            slots.push((above_launch_slots(null.as_raw_fd())?, fd));
        }
        if services.resolver.needed() {
            let channel = services.resolver.start(&mut command, None)?;
            slots.push((above_launch_slots(channel.as_raw_fd())?, Eraser::Resolver));
        }
        let mut delivery =
            SecretDelivery::prepare(poll, &mut command, &mut slots, Eraser::Secrets, &records)?;
        delivery.watch.set(super::ready::WRITE)?;
        let process = spawn::start(&command, &self.state, slots, None, false)?;
        let exit = match poll.watch_exit(&process) {
            Ok(exit) => exit,
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                return Err(error);
            }
        };
        self.running.insert(
            place,
            Running {
                generation,
                claim,
                process,
                exit,
                delivery: Some(delivery),
            },
        );
        Ok(())
    }

    pub(super) fn turn(&mut self, events: &[ReadyEvent]) -> Vec<Event> {
        let mut completed = Vec::new();
        let failures = &mut self.failures;
        self.running.retain(|place, job| {
            if let Some(delivery) = job.delivery.as_mut()
                && delivery.watch.fired(events)
            {
                match delivery.send() {
                    Ok(false) => {}
                    Ok(true) => job.delivery = None,
                    Err(_) => {
                        job.delivery = None;
                        let _ = job.process.signal(libc::SIGKILL);
                    }
                }
            }
            if !job.exit.fired(events) {
                return true;
            }
            match wait_pid(job.process.pid()) {
                Ok(status) if status.success() => completed.push(Event::SeatStoreDeleted(
                    *place,
                    job.generation,
                    std::mem::take(&mut job.claim),
                )),
                Ok(_) => failures.failed("erase", Some(*place)),
                Err(_) => failures.failed("erase wait", Some(*place)),
            }
            false
        });
        self.failures.flush();
        completed
    }
}

impl Drop for Erasures {
    fn drop(&mut self) {
        for job in self.running.values() {
            let _ = job.process.signal(libc::SIGKILL);
            let _ = wait_pid(job.process.pid());
        }
    }
}
