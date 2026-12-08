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

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn erase_seat(&mut self, place: u64, generation: u64, seat: Seat, claim: Vec<u8>) {
        if let Err(e) = self.erasures.start(
            &self.poll,
            place,
            generation,
            &seat,
            claim,
            self.supervisor.bucket.as_ref(),
        ) {
            eprintln!("hirsel launcher: cannot start seat eraser for Place {place}: {e}");
        }
    }
}

struct Running {
    generation: u64,
    seat: Seat,
    claim: Vec<u8>,
    process: spawn::Spawned,
    exit: Watch,
    delivery: Option<SecretDelivery>,
    delivery_failed: bool,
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
        let program = crate::operator_cli::installed("store_erase")
            .map_err(|e| io::Error::other(e.to_string()))?;
        self.start_program(poll, place, generation, seat, claim, credentials, &program)
    }

    fn start_program(
        &mut self,
        poll: &Readiness,
        place: u64,
        generation: u64,
        seat: &Seat,
        claim: Vec<u8>,
        credentials: Option<&Credentials>,
        program: &Path,
    ) -> io::Result<()> {
        if claim.is_empty() || claim.len() > MAX_ERASE_JOB_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid erase job size",
            ));
        }
        if let Some(existing) = self.running.get(&place) {
            if existing.generation == generation
                && existing.seat == *seat
                && existing.claim == claim
            {
                return Ok(());
            }
            if let Some(stale) = self.running.remove(&place) {
                let _ = stale.process.signal(libc::SIGKILL);
                let _ = wait_pid(stale.process.pid());
            }
        }
        let mut services = hirsel_launch::services(program)?;
        let mut records =
            super::seat::bucket_rights(seat, credentials, &mut services.resolver, &self.state)?;
        records.push(SecretRight {
            label: label(FLEET_SEAT, SEAT_ERASE_JOB),
            policy: "text".into(),
            material: hirsel_core_ids::hex::encode(&claim).into_bytes().into(),
        });
        let mut command = command(program, &services)?;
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
                seat: seat.clone(),
                claim,
                process,
                exit,
                delivery: Some(delivery),
                delivery_failed: false,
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
                        job.delivery_failed = true;
                        let _ = job.process.signal(libc::SIGKILL);
                    }
                }
            }
            if !job.exit.fired(events) {
                return true;
            }
            match wait_pid(job.process.pid()) {
                Ok(status)
                    if status.success() && job.delivery.is_none() && !job.delivery_failed =>
                {
                    completed.push(Event::SeatStoreDeleted(
                        *place,
                        job.generation,
                        std::mem::take(&mut job.claim),
                    ))
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn test_credentials(state: &Path) -> Credentials {
        let vault = crate::sealed_store::Vault::at(state);
        vault.init([7u8; 32]).unwrap();
        let recipient = vault.recipient().unwrap();
        let cred_doc = br#"{"Version":1,"AccessKeyId":"SYNTH_AK","SecretAccessKey":"SYNTHETIC_BUCKET_SECRET"}"#;
        let envelope =
            crate::sealed_store::encrypt("fleet_bucket", 1, &recipient, cred_doc).unwrap();
        vault.install("fleet_bucket", &envelope, false).unwrap();
        Credentials::resolve(Some("sealed:fleet_bucket".into()), false, state)
            .unwrap()
            .unwrap()
    }

    fn test_seat(prefix: &str) -> Seat {
        Seat {
            endpoint: "http://127.0.0.1:1".into(),
            region: "us-east-1".into(),
            bucket: "drill".into(),
            prefix: prefix.into(),
        }
    }

    fn drive_until(
        poll: &Readiness,
        erasures: &mut Erasures,
        timeout: Duration,
        mut stop: impl FnMut(&Erasures, &[Event]) -> bool,
    ) -> Vec<Event> {
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        let mut events = [ReadyEvent::EMPTY; 16];
        while !stop(erasures, &out) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for eraser completion; events={out:?}"
            );
            let count = poll
                .wait(Some(Duration::from_millis(20)), &mut events)
                .unwrap();
            out.extend(erasures.turn(&events[..count]));
        }
        out
    }

    /// bug: Erasures keys running jobs only by Place and drops a reassigned or newer designation while the old helper runs, or emits SeatStoreDeleted for a superseded helper; or fails to retry after a non-zero exit.
    /// oracle: 9267 SLICES §3. A newer designation for the same Place replaces the running helper, drops its stale completion, delivers the exact new job bytes on the secret-rights pipe, and emits SeatStoreDeleted only for the new job. A failed helper emits nothing and permits a retry that completes with the matching claim.
    #[test]
    fn seat_erasure_reassignment_drops_stale_completion_and_retries_failed_exit() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let creds = test_credentials(&state);
        let log = dir.path().join("jobs.log");
        let fail_once = dir.path().join("fail-once");
        fs::write(&fail_once, b"1").unwrap();
        let helper = dir.path().join("fake_store_erase");
        let script = format!(
            r#"#!/usr/bin/python3
import os, struct, sys, time
fd = int(os.environ["HIRSEL_SECRET_RIGHTS"].split(":")[1])
raw = b""
while True:
    chunk = os.read(fd, 4096)
    if not chunk:
        break
    raw += chunk
assert raw[0] == 1, raw[:4]
i = 1
job = None
while i < len(raw):
    label, plen = struct.unpack_from("<QH", raw, i)
    i += 10 + plen
    mlen, = struct.unpack_from("<I", raw, i)
    i += 4
    mat = raw[i:i+mlen]
    i += mlen
    if label == ((3 << 32) | 12):
        job = mat.decode()
assert job is not None
with open({log:?}, "a") as f:
    f.write(job + "\n")
if job == "0101":
    time.sleep(30)
if job == "0303" and os.path.exists({fail_once:?}):
    os.unlink({fail_once:?})
    sys.exit(74)
sys.exit(0)
"#,
            log = log.to_str().unwrap(),
            fail_once = fail_once.to_str().unwrap(),
        );
        fs::write(&helper, script).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();

        let poll = Readiness::new().unwrap();
        let mut erasures = Erasures::new(&state);
        let seat = test_seat("fleet/place/2/");

        // 1. Start designation 1 (slow/stalled) then resend it (deduped) then supersede with designation 2.
        erasures
            .start_program(&poll, 2, 8, &seat, vec![0x01, 0x01], Some(&creds), &helper)
            .unwrap();
        erasures
            .start_program(&poll, 2, 8, &seat, vec![0x01, 0x01], Some(&creds), &helper)
            .unwrap();
        // Let secrets pipe flush to job 1 so it is running.
        let _ = drive_until(&poll, &mut erasures, Duration::from_secs(5), |_, _| {
            fs::read_to_string(&log)
                .map(|s| s.lines().any(|l| l == "0101"))
                .unwrap_or(false)
        });
        // Reassign / advance to designation 2 while designation 1 is still running.
        erasures
            .start_program(&poll, 2, 8, &seat, vec![0x02, 0x02], Some(&creds), &helper)
            .unwrap();
        let events = drive_until(&poll, &mut erasures, Duration::from_secs(5), |e, _| {
            e.running.is_empty()
        });
        assert_eq!(
            events,
            vec![Event::SeatStoreDeleted(2, 8, vec![0x02, 0x02])],
            "reassignment must drop stale job 1 and complete only job 2"
        );
        let ran: Vec<String> = fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(ran, vec!["0101", "0202"]);

        // 2. Failed exit emits no SeatStoreDeleted and allows immediate retry.
        erasures
            .start_program(&poll, 2, 8, &seat, vec![0x03, 0x03], Some(&creds), &helper)
            .unwrap();
        let failed = drive_until(&poll, &mut erasures, Duration::from_secs(5), |e, _| {
            e.running.is_empty()
        });
        assert!(
            failed.is_empty(),
            "failed exit must not emit SeatStoreDeleted"
        );

        erasures
            .start_program(&poll, 2, 8, &seat, vec![0x03, 0x03], Some(&creds), &helper)
            .unwrap();
        let retried = drive_until(&poll, &mut erasures, Duration::from_secs(5), |e, _| {
            e.running.is_empty()
        });
        assert_eq!(
            retried,
            vec![Event::SeatStoreDeleted(2, 8, vec![0x03, 0x03])],
            "retry after failed exit must complete with exact claim"
        );
    }
}
