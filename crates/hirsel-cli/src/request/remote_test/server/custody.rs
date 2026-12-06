use super::{
    Key, Reply, results,
    signing::{Signer, Submission},
};
use crate::request::remote_test::Error;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const ATTEMPT: &str = "hirsel-test-attempt.service";
const GROUP: &str = "/sys/fs/cgroup/system.slice/hirsel-test-attempt.service/cgroup.events";
const VOLUME: &str = "run-hirselwork.mount";
const RUNTIME: &str = "/run/hirsel-runner";
const STATE: &str = "/var/lib/hirsel-runner";
const RECORDS: usize = 1 << 20;

enum Phase {
    Upload,
    Running,
    Ready,
    Retiring,
}
struct Slot {
    key: Key,
    phase: Phase,
    submission: Option<Submission>,
    expires: Instant,
}

pub(super) struct Custody {
    _lock: File,
    signer: Option<Signer>,
    journal: File,
    used: HashSet<Key>,
    slot: Option<Slot>,
}

fn manager(args: &[&str]) -> io::Result<()> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a fixed system tool, run in the operator's own session"
    )]
    let status = Command::new("/usr/bin/systemctl")
        .env_remove("NOTIFY_SOCKET")
        .arg("--no-ask-password")
        .args(args)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "systemctl {}: {status}",
            args.join(" ")
        )));
    }
    Ok(())
}

fn retire() -> io::Result<()> {
    manager(&["stop", ATTEMPT])?;
    match fs::read_to_string(GROUP) {
        Ok(events) if events.lines().any(|line| line == "populated 0") => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(io::Error::other("test attempt cgroup has not emptied")),
    }
}

fn discard() -> io::Result<()> {
    retire()?;
    manager(&["stop", VOLUME])?;
    for path in [
        Path::new(RUNTIME).join("input"),
        Path::new(STATE).join("collected"),
    ] {
        match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            other => other?,
        }
    }
    Ok(())
}

impl Custody {
    pub(super) fn recover(signer: Option<Signer>) -> Result<Self, Error> {
        let state = Path::new(STATE);
        let lock = File::open(state)?;
        lock.try_lock()?;
        discard()?;
        let journal = File::options()
            .create(true)
            .read(true)
            .append(true)
            .open(state.join("admitted"))?;
        lock.sync_all()?;
        let mut keys = Vec::new();
        (&journal)
            .take((32 * RECORDS + 1) as u64)
            .read_to_end(&mut keys)?;
        if keys.len() % 32 != 0 {
            return Err("invalid or over-budget runner admission journal".into());
        }
        let used = keys
            .chunks_exact(32)
            .map(|key| key.try_into().unwrap())
            .collect();
        Ok(Self {
            _lock: lock,
            signer,
            journal,
            used,
            slot: None,
        })
    }

    pub(super) fn reserve(&mut self, key: Key) -> Result<tempfile::NamedTempFile, u16> {
        if self.used.contains(&key) {
            return Err(409);
        }
        if self.slot.is_some() {
            return Err(429);
        }
        if self.used.len() >= RECORDS {
            return Err(503);
        }
        let file = tempfile::NamedTempFile::new_in(RUNTIME).map_err(|_| 503u16)?;
        // Persist before the manager can run anything. A partial write or sync
        // failure requires restart and recovery before further admission.
        self.journal
            .write_all(&key)
            .and_then(|_| self.journal.sync_data())
            .unwrap_or_else(|e| {
                eprintln!("runner admission journal: {e}");
                std::process::exit(1)
            });
        self.used.insert(key);
        self.slot = Some(Slot {
            key,
            phase: Phase::Upload,
            submission: None,
            expires: Instant::now() + Duration::from_secs(30 * 60),
        });
        Ok(file)
    }

    pub(super) fn start(&mut self, key: Key, input: tempfile::NamedTempFile) -> Result<(), u16> {
        let slot = self
            .slot
            .as_mut()
            .filter(|s| s.key == key && matches!(s.phase, Phase::Upload))
            .ok_or(409u16)?;
        if self.signer.is_some() {
            slot.submission = Some(Submission::read(input.as_file()).map_err(|_| 400u16)?);
        }
        input
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o640))
            .map_err(|_| 503u16)?;
        #[expect(
            clippy::disallowed_methods,
            reason = "/run is tmpfs: publishes nothing a reader trusts after a crash"
        )]
        input
            .persist(Path::new(RUNTIME).join("input"))
            .map_err(|_| 503u16)?;
        slot.phase = Phase::Running;
        manager(&["start", "--no-block", ATTEMPT]).map_err(|_| 503u16)
    }

    pub(super) fn refresh(&mut self) -> Result<(), Error> {
        let Some(slot) = &mut self.slot else {
            return Ok(());
        };
        if matches!(slot.phase, Phase::Retiring) || Instant::now() >= slot.expires {
            discard()?;
            self.slot = None;
            return Ok(());
        }
        if !matches!(slot.phase, Phase::Running) {
            return Ok(());
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "a fixed system tool, run in the operator's own session"
        )]
        let output = Command::new("/usr/bin/systemctl")
            .env_remove("NOTIFY_SOCKET")
            .args([
                "show",
                "-p",
                "ActiveState",
                "-p",
                "Job",
                "-p",
                "SubState",
                "-p",
                "Result",
                "--",
                ATTEMPT,
            ])
            .output()?;
        if !output.status.success() {
            return Err("cannot inspect attempt custody".into());
        }
        let state = std::str::from_utf8(&output.stdout)?;
        let has = |field| state.lines().any(|line| line == field);
        // The manager can queue the start behind the scratch mount. An
        // inactive unit with a pending job has not finished its attempt.
        if has("ActiveState=activating")
            || state
                .lines()
                .any(|line| line.strip_prefix("Job=").is_some_and(|job| !job.is_empty()))
        {
            return Ok(());
        }
        if has("ActiveState=active") && has("SubState=exited") && has("Result=success") {
            retire()?;
            if let (Some(signer), Some(submission)) = (&self.signer, slot.submission.take()) {
                if let Err(error) = signer.completed(submission) {
                    eprintln!("runner withheld tester signature: {error}");
                }
                let _ = fs::remove_file(Path::new(STATE).join("collected"));
            }
            slot.phase = Phase::Ready;
        } else {
            discard()?;
            self.slot = None;
        }
        Ok(())
    }

    pub(super) fn cancel(&mut self, key: Key) -> Result<(), u16> {
        if let Some(slot) = self.slot.as_mut().filter(|s| s.key == key) {
            slot.phase = Phase::Retiring;
            discard().map_err(|_| 503u16)?;
            self.slot = None;
        } else if !self.used.contains(&key) {
            return Err(404);
        }
        Ok(())
    }

    pub(super) fn read(&self, key: Key, resource: &str) -> Reply {
        let slot = self.slot.as_ref().filter(|s| s.key == key).ok_or_else(|| {
            if self.used.contains(&key) {
                503u16
            } else {
                404
            }
        })?;
        if matches!(slot.phase, Phase::Ready) {
            return results::read(resource);
        }
        if resource
            .strip_prefix("results?after=")
            .is_some_and(|n| n.parse::<usize>().is_ok())
        {
            Ok((204, vec![]))
        } else {
            Err(404)
        }
    }
}
