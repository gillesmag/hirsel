use super::{
    Key, Reply, results,
    signing::{Signer, Submission},
};
use crate::request::remote_test::Error;
use hirsel_config_schema::runner_profile::RunnerProfileV1;
use std::collections::HashSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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
    Running(Instant),
    Ready,
    Retiring { upload_open: bool },
}
struct Slot {
    _installation: File,
    key: Key,
    phase: Phase,
    submission: Option<Submission>,
    expires: Instant,
}

impl Slot {
    fn deadline(&self) -> Instant {
        match self.phase {
            Phase::Running(execution) => self.expires.min(execution),
            _ => self.expires,
        }
    }

    fn retire(&mut self) {
        self.phase = Phase::Retiring {
            upload_open: matches!(
                self.phase,
                Phase::Upload | Phase::Retiring { upload_open: true }
            ),
        };
    }
}

pub(super) struct Custody {
    _lock: File,
    signer: Option<Signer>,
    journal: File,
    used: HashSet<Key>,
    slot: Option<Slot>,
    runtime: PathBuf,
    scratch: PathBuf,
    execution: Duration,
    custody: Duration,
}

enum Worker {
    Pending,
    Exited,
    Failed,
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

fn worker() -> Result<Worker, Error> {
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
        Ok(Worker::Pending)
    } else if has("ActiveState=active") && has("SubState=exited") && has("Result=success") {
        Ok(Worker::Exited)
    } else {
        Ok(Worker::Failed)
    }
}

impl Custody {
    pub(super) fn recover(
        signer: Option<Signer>,
        profile: &RunnerProfileV1,
    ) -> Result<Self, Error> {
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
        let used: HashSet<_> = keys
            .chunks_exact(32)
            .map(|key| key.try_into().unwrap())
            .collect();
        if used.len() != keys.len() / 32 {
            return Err("duplicate entry in runner admission journal".into());
        }
        Ok(Self {
            _lock: lock,
            signer,
            journal,
            used,
            slot: None,
            runtime: RUNTIME.into(),
            scratch: "/run/hirselwork/attempt".into(),
            execution: Duration::from_millis(profile.execution_ms),
            custody: Duration::from_millis(profile.custody_ms),
        })
    }

    pub(super) fn reserve(
        &mut self,
        key: Key,
        now: Instant,
    ) -> Result<(tempfile::NamedTempFile, Instant), u16> {
        if self.used.contains(&key) {
            return Err(409);
        }
        if self.slot.is_some() {
            return Err(429);
        }
        if self.used.len() >= RECORDS {
            return Err(503);
        }
        let installation = File::open(self.runtime.join("admission.lock")).map_err(|_| 503u16)?;
        installation
            .try_lock_shared()
            .map_err(|error| match error {
                TryLockError::WouldBlock => 429u16,
                TryLockError::Error(_) => 503u16,
            })?;
        let expires = now.checked_add(self.custody).ok_or(503u16)?;
        let file = tempfile::Builder::new()
            .prefix("upload-")
            .tempfile_in(&self.runtime)
            .map_err(|_| 503u16)?;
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
            _installation: installation,
            key,
            phase: Phase::Upload,
            submission: None,
            expires,
        });
        Ok((file, expires))
    }

    pub(super) fn uploaded(
        &mut self,
        key: Key,
        input: tempfile::NamedTempFile,
        complete: bool,
    ) -> Result<Instant, u16> {
        let started = self.start(key, input, complete, Instant::now, || {
            manager(&["start", "--no-block", ATTEMPT])
        });
        if started.is_err() {
            self.cancel(key)?;
        }
        started
    }

    fn start(
        &mut self,
        key: Key,
        input: tempfile::NamedTempFile,
        complete: bool,
        now: impl Fn() -> Instant,
        launch: impl FnOnce() -> io::Result<()>,
    ) -> Result<Instant, u16> {
        let slot = self.slot.as_mut().filter(|s| s.key == key).ok_or(409u16)?;
        let uploading = matches!(slot.phase, Phase::Upload);
        slot.phase = Phase::Retiring { upload_open: false };
        if !uploading || now() >= slot.expires {
            return Err(503);
        }
        if !complete {
            return Err(400);
        }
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
            .persist(self.runtime.join("input"))
            .map_err(|_| 503u16)?;
        let started = now();
        if started >= slot.expires {
            return Err(503);
        }
        let execution_deadline = started.checked_add(self.execution).ok_or(503u16)?;
        launch().map_err(|_| 503u16)?;
        slot.phase = Phase::Running(execution_deadline);
        Ok(slot.expires)
    }

    pub(super) fn refresh(&mut self) -> Result<(), Error> {
        self.refresh_at(Instant::now, worker, retire, discard)
    }

    fn refresh_at(
        &mut self,
        now: impl Fn() -> Instant,
        observe: impl FnOnce() -> Result<Worker, Error>,
        reap: impl FnOnce() -> io::Result<()>,
        cleanup: impl FnOnce() -> io::Result<()>,
    ) -> Result<(), Error> {
        let Some(slot) = &mut self.slot else {
            return Ok(());
        };
        if now() >= slot.deadline() {
            slot.retire();
        }
        match slot.phase {
            Phase::Retiring { .. } => return self.finish_retiring(cleanup).map_err(Into::into),
            Phase::Running(_) => {}
            _ => return Ok(()),
        }
        let worker = observe()?;
        if now() >= slot.deadline() {
            slot.retire();
            return self.finish_retiring(cleanup).map_err(Into::into);
        }
        if matches!(worker, Worker::Pending) {
            return Ok(());
        }
        if matches!(worker, Worker::Exited) {
            reap()?;
            if let (Some(signer), Some(submission)) = (&self.signer, slot.submission.take()) {
                if let Err(error) = signer.completed(submission) {
                    eprintln!("runner withheld tester signature: {error}");
                }
                let _ = fs::remove_file(Path::new(STATE).join("collected"));
            }
            if now() < slot.expires {
                slot.phase = Phase::Ready;
            } else {
                slot.retire();
                self.finish_retiring(cleanup)?;
            }
        } else {
            slot.retire();
            self.finish_retiring(cleanup)?;
        }
        Ok(())
    }

    pub(super) fn refresh_in(&self) -> Duration {
        let poll = Duration::from_millis(250);
        self.slot
            .as_ref()
            .filter(|slot| !matches!(slot.phase, Phase::Retiring { .. }))
            .map_or(poll, |slot| {
                poll.min(slot.deadline().saturating_duration_since(Instant::now()))
            })
    }

    fn finish_retiring(&mut self, cleanup: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        if self
            .slot
            .as_ref()
            .is_some_and(|s| matches!(s.phase, Phase::Retiring { upload_open: false }))
        {
            cleanup()?;
            self.slot = None;
        }
        Ok(())
    }

    pub(super) fn cancel(&mut self, key: Key) -> Result<(), u16> {
        if let Some(slot) = self.slot.as_mut().filter(|s| s.key == key) {
            slot.retire();
            self.finish_retiring(discard).map_err(|_| 503u16)?;
        } else if !self.used.contains(&key) {
            return Err(404);
        }
        Ok(())
    }

    pub(super) fn read(&self, key: Key, resource: &str) -> (Reply, Option<Instant>) {
        match self.read_slot(key, resource, Instant::now()) {
            Ok((reply, expires)) => (reply, Some(expires)),
            Err(status) => (Err(status), None),
        }
    }

    fn read_slot(&self, key: Key, resource: &str, now: Instant) -> Result<(Reply, Instant), u16> {
        let slot = self.slot.as_ref().filter(|s| s.key == key).ok_or_else(|| {
            if self.used.contains(&key) {
                503u16
            } else {
                404
            }
        })?;
        let deadline = slot.deadline();
        if now >= deadline || matches!(slot.phase, Phase::Retiring { .. }) {
            return Err(503);
        }
        let reply = if matches!(slot.phase, Phase::Ready) {
            results::read(resource, &self.scratch)
        } else if resource
            .strip_prefix("results?after=")
            .is_some_and(|n| n.parse::<usize>().is_ok())
        {
            Ok((204, vec![]))
        } else {
            Err(404)
        };
        Ok((reply, deadline))
    }
}

#[test]
fn runner_profile_absolute_deadline_covers_upload_execution_and_results() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let fence = path.join("admission.lock");
    File::create(&fence).unwrap();
    let installer = File::open(&fence).unwrap();
    let journal = path.join("admitted");
    let mut custody = Custody {
        _lock: File::open(path).unwrap(),
        signer: None,
        journal: File::create(&journal).unwrap(),
        used: HashSet::new(),
        slot: None,
        runtime: path.to_owned(),
        scratch: path.join("scratch"),
        execution: Duration::from_secs(30),
        custody: Duration::from_secs(30),
    };
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);
    let key = [1; 32];
    let (input, expires) = custody.reserve(key, at(0)).unwrap();
    assert_eq!(expires, at(30));
    assert!(matches!(
        installer.try_lock(),
        Err(TryLockError::WouldBlock)
    ));

    let expires = custody
        .start(key, input, true, || at(20), || Ok(()))
        .unwrap();
    let head = super::Response::new((202, vec![]), Some(expires))
        .head(at(20))
        .unwrap();
    assert!(
        head.contains("\r\nHirsel-Custody-Remaining-Ms: 10000\r\n"),
        "{head}"
    );
    assert_eq!(
        super::Response::new((202, vec![]), Some(expires)).head(at(30)),
        Err(503)
    );
    custody
        .refresh_at(
            || at(25),
            || Ok(Worker::Exited),
            || Ok(()),
            || panic!("early cleanup"),
        )
        .unwrap();
    fs::create_dir(&custody.scratch).unwrap();
    fs::write(custody.scratch.join("terminal.json"), br#"{"rows":0,"status":2,"diagnostic":"ready sentinel","target":"test","snapshot":"test","compiler":"test","checker":"test"}"#).unwrap();
    let (reply, until) = custody.read_slot(key, "results?after=0", at(29)).unwrap();
    let (status, body) = reply.unwrap();
    assert_eq!(status, 200);
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .contains("ready sentinel")
    );
    assert_eq!(until, at(30));
    assert_eq!(
        custody
            .read_slot(key, "results?after=0", at(30))
            .unwrap_err(),
        503
    );

    let retired = custody.refresh_at(
        || at(30),
        || panic!("expired"),
        || panic!("expired"),
        || Err(io::Error::other("cgroup still populated")),
    );
    assert_eq!(retired.unwrap_err().to_string(), "cgroup still populated");
    assert!(matches!(
        installer.try_lock(),
        Err(TryLockError::WouldBlock)
    ));
    assert_eq!(custody.reserve([2; 32], at(30)).unwrap_err(), 429);
    custody
        .refresh_at(
            || at(31),
            || panic!("retiring"),
            || panic!("retiring"),
            || {
                fs::remove_dir_all(path.join("scratch"))?;
                fs::remove_file(path.join("input"))
            },
        )
        .unwrap();
    installer.try_lock().unwrap();
    assert_eq!(custody.reserve([2; 32], at(31)).unwrap_err(), 429);
    assert_eq!(fs::read(&journal).unwrap(), key);
    installer.unlock().unwrap();

    let (input, _) = custody.reserve([2; 32], at(31)).unwrap();
    custody
        .refresh_at(
            || at(61),
            || panic!("upload"),
            || panic!("upload"),
            || panic!("upload is still open"),
        )
        .unwrap();
    assert!(matches!(
        installer.try_lock(),
        Err(TryLockError::WouldBlock)
    ));
    assert_eq!(
        custody.start(
            [2; 32],
            input,
            true,
            || at(61),
            || panic!("expired upload must never start")
        ),
        Err(503)
    );
    custody.finish_retiring(|| Ok(())).unwrap();
    assert!(!path.join("input").exists());
    installer.try_lock().unwrap();
    assert_eq!(custody.reserve(key, at(61)).unwrap_err(), 409);
}
