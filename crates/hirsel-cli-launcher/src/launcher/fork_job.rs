use super::fork_target::ForkTarget;
use super::group_dir::GroupDirs;
use super::ready::{Readiness, ReadyEvent, Watch};
use super::session::{Attempt, Event, Group, malformed};
use super::spawn::layout::DirectoryFounder;
use super::{above_launch_slots, spawn, wait_pid};
use crate::host::spawn::open_beneath;
use rustix::fs::{Mode, OFlags};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::path::{Path, PathBuf};

#[path = "fork_point.rs"]
mod point;

const MAX_JOB: usize = 1024;
const MAX_ANSWER: u64 = super::session::MAX_FRAME as u64 - 32;

// The first four fields of runner.DirectoryForkJob are fixed-width integers.
// Every step ends in the 16-byte capture attempt; the helper decodes the full job.
fn job_scope(job: &[u8]) -> io::Result<(u64, u32, [u8; 16])> {
    if !(52..=MAX_JOB).contains(&job.len()) {
        return Err(malformed("Directory fork job size"));
    }
    let generation = u64::from_le_bytes(job[..8].try_into().unwrap());
    let step = u32::from_le_bytes(job[32..36].try_into().unwrap());
    if generation == 0 || step > 2 {
        return Err(malformed("Directory fork job step or generation"));
    }
    Ok((generation, step, job[job.len() - 16..].try_into().unwrap()))
}

pub(super) fn class_tag(group: &Group) -> io::Result<&str> {
    let n = group.name.as_bytes();
    if group.incarnation == 0
        || n.len() != 41
        || n[0] != b'c'
        || !n[1..]
            .iter()
            .all(|c| c.is_ascii_lowercase() || (b'2'..=b'7').contains(c))
    {
        return Err(malformed("Directory fork requires a class child"));
    }
    Ok(&group.name[..9])
}

fn birth_attempt(target: &Group) -> [u8; 16] {
    use sha2::{Digest, Sha256};
    Sha256::digest(target.name.as_bytes())[..16]
        .try_into()
        .unwrap()
}

pub(super) fn private_child(parent: &File, name: &str) -> io::Result<File> {
    match rustix::fs::mkdirat(parent, name, Mode::from_raw_mode(0o700)) {
        Ok(()) => parent.sync_all()?,
        Err(rustix::io::Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    Ok(open_beneath(parent.as_fd(), name)?.into())
}

pub(super) fn publish_synced_at(
    from: &File,
    staged: &str,
    to: &File,
    target: &str,
) -> io::Result<()> {
    #[expect(
        clippy::disallowed_methods,
        reason = "durable_publish between retained descriptors: callers sync contents, this helper syncs parents"
    )]
    rustix::fs::renameat(from, staged, to, target)?;
    to.sync_all()?;
    if from.as_raw_fd() != to.as_raw_fd() {
        from.sync_all()?;
    }
    Ok(())
}

pub(super) fn worker_lease(state: &Path) -> io::Result<(File, File)> {
    let forks = private_child(&File::open(state)?, "forks")?;
    let lease = File::from(rustix::fs::openat(
        &forks,
        "worker.lock",
        OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::from_raw_mode(0o600),
    )?);
    lease.try_lock().map_err(io::Error::from)?;
    Ok((forks, lease))
}

fn job_owner(source: &Group, target: &Group) -> [u8; 32] {
    use super::session::{Wire, Writer};
    use sha2::{Digest, Sha256};
    let mut owner = Writer::default();
    source.put(&mut owner);
    target.put(&mut owner);
    Sha256::digest(&owner.0).into()
}

fn read_scope(root: &File, owner: &[u8; 32], generation: u64) -> io::Result<Option<[u8; 104]>> {
    let mut bytes = [0; 104];
    let fd = match rustix::fs::openat(
        root,
        "scope",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut file = File::from(fd);
    if file.metadata()?.len() != bytes.len() as u64 {
        return Err(malformed("incomplete Directory fork scope"));
    }
    file.read_exact(&mut bytes)?;
    if bytes[..32] != owner[..]
        || u64::from_le_bytes(bytes[32..40].try_into().unwrap()) > generation
    {
        return Err(malformed("stale Directory fork scope"));
    }
    Ok(Some(bytes))
}

fn bind_job(
    root: &File,
    source: &Group,
    target: &Group,
    generation: u64,
    step: u32,
    payload: &[u8],
) -> io::Result<()> {
    use sha2::{Digest, Sha256};
    let owner = job_owner(source, target);
    let saved = read_scope(root, &owner, generation)?.unwrap_or([0; 104]);
    let mut next = saved;
    let digest = Sha256::digest(payload);
    if step == 0 && next[72..] != [0; 32] {
        return Err(malformed("Directory fork already pinned"));
    }
    let slot = if step == 0 {
        &mut next[40..72]
    } else {
        &mut next[72..]
    };
    if *slot != [0; 32] && *slot != digest[..] {
        return Err(malformed("Directory fork job identity changed"));
    }
    slot.copy_from_slice(&digest);
    next[..32].copy_from_slice(&owner);
    next[32..40].copy_from_slice(&generation.to_le_bytes());
    if next != saved {
        let mut staged = File::from(rustix::fs::openat(
            root,
            "scope.tmp",
            OFlags::CREATE | OFlags::TRUNC | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?);
        staged.write_all(&next)?;
        staged.sync_all()?;
        return publish_synced_at(root, "scope.tmp", root, "scope");
    }
    root.sync_all()
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn run_fork(
        &mut self,
        source: Group,
        target: Group,
        attempt: Attempt,
        generation: u64,
        job: Vec<u8>,
    ) {
        if self
            .forks
            .start(&self.poll, &source, &target, attempt, generation, &job)
            .is_err()
        {
            self.emit(Event::ForkRan(attempt, generation, Vec::new()));
        }
    }
}

pub(super) fn reclaim_capture(
    state: &Path,
    source: &Group,
    target: &Group,
    attempt: Attempt,
    forks: File,
    _lease: File,
    discard_from: Option<&GroupDirs>,
) -> io::Result<()> {
    use super::group_dir::remove_entry;
    use std::ffi::OsStr;
    let key = hirsel_core_ids::hex::encode(&attempt.bytes());
    let owner = job_owner(source, target);
    let retired = format!("reap-{key}-{}", hirsel_core_ids::hex::encode(&owner));
    match open_beneath(forks.as_fd(), &key) {
        Ok(root) => {
            if let Some(groups) = discard_from {
                super::fork_target::retire_unpublished(groups, &File::from(root), &target.name)?;
            }
            publish_synced_at(&forks, &key, &forks, &retired)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let scratch = File::open(state.join("scratch"))?;
    let group = super::fork_claim::group_scratch(source);
    match open_beneath(scratch.as_fd(), group) {
        Ok(dir) => {
            let dir = File::from(dir);
            remove_entry(dir.as_fd(), OsStr::new(&format!("backup-fork-{key}")))?;
            dir.sync_all()?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    remove_entry(forks.as_fd(), OsStr::new(&retired))?;
    forks.sync_all()
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn reap_fork(
        &mut self,
        source: super::session::Child,
        target: Group,
        attempt: Attempt,
        generation: u64,
        expected: (u64, u64),
        fenced: bool,
        discard_destination: bool,
    ) {
        use super::session::{HostCommand, Role};
        if generation == 0
            || !matches!(source.role, Role::Serving(_))
            || source.group.name == target.name
            || !matches!((class_tag(&source.group), class_tag(&target)), (Ok(left), Ok(right)) if left == right)
            || birth_attempt(&target) != attempt.bytes()
        {
            return;
        }
        if !fenced && self.supervisor.may_hold_fork_capture(&source) {
            self.command(
                source,
                &HostCommand::FenceForkCapture(expected.0, expected.1, attempt.bytes()),
            );
            return;
        }
        if self.forks.busy() {
            return;
        }
        if let Ok((forks, lease)) = worker_lease(&self.forks.state) {
            let name = hirsel_core_ids::hex::encode(&attempt.bytes());
            match open_beneath(forks.as_fd(), &name) {
                Ok(root) => {
                    let root = File::from(root);
                    if !super::fork_claim::may_reap(&root, &source, expected).unwrap_or(false) {
                        return;
                    }
                    if read_scope(&root, &job_owner(&source.group, &target), generation).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(_) => return,
            }
            self.deleting.reap_fork(
                self.forks.state.clone(),
                source,
                target,
                attempt,
                generation,
                discard_destination,
                forks,
                lease,
            );
        }
    }
}

struct Running {
    _lease: File,
    target: Option<ForkTarget>,
    reading: Option<point::Reading>,
    child: spawn::Spawned,
    exit: Watch,
    out: File,
    attempt: Attempt,
    generation: u64,
}

pub(super) struct DirectoryForks {
    pub(super) state: PathBuf,
    groups: GroupDirs,
    running: Option<Running>,
    pending: Option<point::Pending>,
}

impl DirectoryForks {
    pub(super) fn new(state: &Path, groups: GroupDirs) -> Self {
        Self {
            state: state.into(),
            groups,
            running: None,
            pending: None,
        }
    }

    fn busy(&self) -> bool {
        self.running.is_some() || self.pending.is_some()
    }

    pub(super) fn start(
        &mut self,
        poll: &Readiness,
        source: &Group,
        target: &Group,
        attempt: Attempt,
        generation: u64,
        job: &[u8],
    ) -> io::Result<()> {
        let helper = crate::operator_cli::installed("directory_fork")
            .map_err(|why| io::Error::other(why.to_string()))?;
        self.start_program(poll, source, target, attempt, generation, job, &helper)
    }

    fn start_program(
        &mut self,
        poll: &Readiness,
        source: &Group,
        target: &Group,
        attempt: Attempt,
        generation: u64,
        job: &[u8],
        helper: &Path,
    ) -> io::Result<()> {
        let (inner, step, nonce) = job_scope(job)?;
        if inner != generation
            || attempt.bytes() != nonce
            || birth_attempt(target) != nonce
            || source.name == target.name
            || class_tag(source)? != class_tag(target)?
        {
            return Err(malformed("Directory fork scope"));
        }
        if self.busy() {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        let (forks, lease) = worker_lease(&self.state)?;
        let name = hirsel_core_ids::hex::encode(&attempt.bytes());
        let root = File::from(open_beneath(forks.as_fd(), &name)?);
        super::fork_claim::check_worker(&root, source, job)?;
        bind_job(&root, source, target, generation, step, &job[36..])?;
        let source_dir = if step == 2 {
            private_child(&root, "empty")?
        } else {
            File::from(open_beneath(root.as_fd(), "capture")?)
        };
        let (writable, target) = if step == 0 {
            (private_child(&root, "planning")?, None)
        } else {
            let destination = ForkTarget::open(&self.groups, root, &target.name, &job[36..])?;
            (destination.writer()?, Some(destination))
        };
        let services = hirsel_launch::services(helper)?;
        let command = super::seat_erasure::command(helper, &services)?;
        let mut input = tempfile::tempfile()?;
        input.write_all(job)?;
        input.rewind()?;
        let out = tempfile::tempfile()?;
        let null = File::options().write(true).open("/dev/null")?;
        let slots = [
            (&input, DirectoryFounder::Stdin),
            (&out, DirectoryFounder::Stdout),
            (&null, DirectoryFounder::Stderr),
            (&source_dir, DirectoryFounder::Capture),
            (&writable, DirectoryFounder::Target),
            (&lease, DirectoryFounder::Lease),
        ]
        .into_iter()
        .map(|(f, slot)| Ok((above_launch_slots(f.as_raw_fd())?, slot)))
        .collect::<io::Result<Vec<_>>>()?;
        let child = spawn::start(&command, &self.state, slots, None, false)?;
        let exit = match poll.watch_exit(&child) {
            Ok(watch) => watch,
            Err(e) => {
                let _ = child.signal(libc::SIGKILL);
                let _ = wait_pid(child.pid());
                return Err(e);
            }
        };
        self.running = Some(Running {
            target,
            _lease: lease,
            reading: None,
            child,
            exit,
            out,
            attempt,
            generation,
        });
        Ok(())
    }

    pub(super) fn turn(&mut self, events: &[ReadyEvent]) -> Option<Event> {
        let running = self.running.as_mut()?;
        if let Some(reading) = &mut running.reading
            && let Some(delivery) = &mut reading.delivery
            && delivery.watch.fired(events)
        {
            match delivery.send() {
                Ok(false) => (),
                Ok(true) => reading.delivery = None,
                Err(_) => {
                    reading.delivery = None;
                    let _ = running.child.signal(libc::SIGKILL);
                }
            }
        }
        if !running.exit.fired(events) {
            return None;
        }
        let mut job = self.running.take()?;
        let mut answer = Vec::new();
        if wait_pid(job.child.pid()).is_ok_and(|s| s.success())
            && job.out.metadata().is_ok_and(|m| m.len() <= MAX_ANSWER)
            && job.out.rewind().is_ok()
            && job
                .out
                .take(MAX_ANSWER + 1)
                .read_to_end(&mut answer)
                .is_ok()
            && answer.len() <= MAX_ANSWER as usize
        {
            if let Some(reader) = job.reading.take_if(|_| !answer.is_empty()) {
                let mut reply = reader.digest.to_vec();
                reply.extend(answer);
                return Some(match reader.founding {
                    Some(place) => {
                        Event::BucketForkFounded(job.attempt, job.generation, place, reply)
                    }
                    None => Event::ForkPointRead(job.attempt, job.generation, reply),
                });
            }
            if answer.starts_with(&job.generation.to_le_bytes())
                && job
                    .target
                    .as_ref()
                    .is_none_or(|t| t.finish(&self.groups, &answer).is_ok())
            {
                return Some(Event::ForkRan(job.attempt, job.generation, answer));
            }
        }
        if let Some(reader) = job.reading {
            return Some(match reader.founding {
                Some(place) => {
                    Event::BucketForkFounded(job.attempt, job.generation, place, Vec::new())
                }
                None => Event::ForkPointRead(job.attempt, job.generation, Vec::new()),
            });
        }
        Some(Event::ForkRan(job.attempt, job.generation, Vec::new()))
    }

    pub(super) fn clear(&mut self) {
        self.pending = None;
        if let Some(job) = self.running.take() {
            let _ = job.child.signal(libc::SIGKILL);
            let _ = wait_pid(job.child.pid());
        }
    }
}

impl Drop for DirectoryForks {
    fn drop(&mut self) {
        self.clear();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

    fn group(byte: char) -> Group {
        Group {
            name: format!("caaaaaaaa{}", byte.to_string().repeat(32)),
            incarnation: 7,
        }
    }

    fn job(generation: u64, step: u32, attempt: Attempt) -> Vec<u8> {
        let mut bytes = generation.to_le_bytes().to_vec();
        for _ in 0..3 {
            bytes.extend(134217728u64.to_le_bytes());
        }
        bytes.extend(step.to_le_bytes());
        bytes.extend(7u64.to_le_bytes());
        bytes.extend(8u64.to_le_bytes());
        if step == 0 {
            bytes.extend(0u32.to_le_bytes());
        } else {
            bytes.extend(attempt.bytes());
            bytes.push(0);
            for field in [1u64, 101, 1, 0, 101, 72] {
                bytes.extend(field.to_le_bytes());
            }
            bytes.extend(0u32.to_le_bytes());
            for field in [1u64, 10, 1, 10, 1] {
                bytes.extend(field.to_le_bytes());
            }
            bytes.extend([1; 32]);
            bytes.extend([0; 32]);
            bytes.extend(9u64.to_le_bytes());
            bytes.extend(10u64.to_le_bytes());
        }
        bytes.extend(attempt.bytes());
        bytes
    }

    fn answer(forks: &mut DirectoryForks, poll: &Readiness) -> Event {
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let mut events = [ReadyEvent::EMPTY; 16];
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "Directory fork worker did not answer");
            let n = poll.wait(Some(left), &mut events).unwrap();
            if let Some(answer) = forks.turn(&events[..n]) {
                return answer;
            }
        }
    }

    #[test]
    fn run_fork_binds_and_recovers_one_capture() {
        crate::openat2_required::require();
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let (src, dst, other) = (group('b'), group('c'), group('d'));
        let groups = GroupDirs::open(state).unwrap();
        let poll = Readiness::new().unwrap();
        let mut forks = DirectoryForks::new(state, groups.clone());
        let helper = state.join("worker");
        fs::write(
            &helper,
            r#"#!/usr/bin/python3
import hashlib, os, struct, sys
job = sys.stdin.buffer.read()
step, = struct.unpack_from("<I", job, 32)
if step == 2:
    assert not os.listdir(8)
else:
    with os.fdopen(os.open("source", os.O_RDONLY, dir_fd=8), "rb") as f:
        assert f.read() == (b"original" if job[-16:] == hashlib.sha256(b"caaaaaaaa" + b"c" * 32).digest()[:16] else b"sibling")
with os.fdopen(os.open("observed", os.O_CREAT | os.O_WRONLY, 0o600, dir_fd=9), "wb") as f:
    f.write(bytes([step]))
if step == 0:
    sys.stdout.buffer.write(job[:8] + bytes([step]))
else:
    sys.stdout.buffer.write(job[:8] + struct.pack("<I", 1) + job[36:] + struct.pack("<I", 1) + b"x")
"#,
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let tag = |name: &Group| {
            let hash = birth_attempt(name);
            Attempt {
                hi: u64::from_le_bytes(hash[..8].try_into().unwrap()),
                lo: u64::from_le_bytes(hash[8..].try_into().unwrap()),
            }
        };
        let a = tag(&dst);
        let capture = state
            .join("scratch")
            .join(format!(
                "{}-7",
                hirsel_core_ids::hex::encode(src.name.as_bytes())
            ))
            .join(format!(
                "backup-fork-{}",
                hirsel_core_ids::hex::encode(&a.bytes())
            ));
        fs::create_dir_all(&capture).unwrap();
        fs::write(capture.join("source"), b"original").unwrap();
        let run = |forks: &mut DirectoryForks, dst: &Group, n, step| {
            forks.start_program(&poll, &src, dst, a, n, &job(n, step, a), &helper)
        };
        let holder = super::super::session::Child {
            group: src.clone(),
            role: super::super::session::Role::Serving(1),
        };
        let register = |attempt: Attempt| {
            assert_eq!(
                super::super::fork_claim::begin(
                    state,
                    &holder,
                    (7, 8),
                    &attempt.bytes(),
                    134217728,
                    true,
                )
                .unwrap(),
                None
            );
        };
        let accept = |attempt: Attempt| {
            super::super::fork_claim::received(state, &holder, (7, 8), &attempt.bytes(), 19)
                .unwrap();
        };
        assert!(
            run(&mut forks, &dst, 1, 0).is_err(),
            "unissued capture dispatched a worker"
        );
        let attempt_dir = state
            .join("forks")
            .join(hirsel_core_ids::hex::encode(&a.bytes()));
        assert!(!attempt_dir.exists());
        register(a);
        assert!(run(&mut forks, &dst, 1, 0).is_err());
        assert_eq!(fs::read(capture.join("source")).unwrap(), b"original");
        accept(a);
        run(&mut forks, &dst, 1, 0).unwrap();
        assert!(run(&mut forks, &dst, 1, 0).is_err());
        assert_eq!(
            answer(&mut forks, &poll),
            Event::ForkRan(a, 1, [1u64.to_le_bytes().as_slice(), &[0u8]].concat())
        );
        assert!(!groups.path(&dst.name).unwrap().exists());
        let b = tag(&other);
        let sibling = capture.with_file_name(format!(
            "backup-fork-{}",
            hirsel_core_ids::hex::encode(&b.bytes())
        ));
        fs::create_dir(&sibling).unwrap();
        fs::write(sibling.join("source"), b"sibling").unwrap();
        register(b);
        accept(b);
        forks
            .start_program(&poll, &src, &other, b, 1, &job(1, 0, b), &helper)
            .unwrap();
        assert_eq!(
            answer(&mut forks, &poll),
            Event::ForkRan(b, 1, [1u64.to_le_bytes().as_slice(), &[0u8]].concat())
        );
        fs::remove_dir_all(state.join("scratch")).unwrap();
        drop(forks);
        let mut restarted = DirectoryForks::new(state, groups.clone());
        assert!(run(&mut restarted, &other, 2, 1).is_err());
        assert!(!groups.path(&other.name).unwrap().exists());
        let occupied = groups.path(&dst.name).unwrap();
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("previous-birth"), b"keep").unwrap();
        let refusal = run(&mut restarted, &dst, 2, 1)
            .ok()
            .map(|()| answer(&mut restarted, &poll));
        assert_eq!(fs::read(occupied.join("previous-birth")).unwrap(), b"keep");
        assert!(
            !occupied.join("observed").exists(),
            "founder wrote into the previous birth"
        );
        assert!(refusal.is_none_or(|e| e == Event::ForkRan(a, 2, vec![])));
        fs::remove_dir_all(&occupied).unwrap();

        run(&mut restarted, &dst, 2, 1).unwrap();
        fs::create_dir(&occupied).unwrap();
        assert_eq!(answer(&mut restarted, &poll), Event::ForkRan(a, 2, vec![]));
        assert_eq!(fs::read_dir(&occupied).unwrap().count(), 0);
        fs::remove_dir(&occupied).unwrap();
        run(&mut restarted, &dst, 2, 1).unwrap();
        let _lost = answer(&mut restarted, &poll);
        assert_eq!(
            fs::read(groups.path(&dst.name).unwrap().join("observed")).unwrap(),
            [1]
        );
        assert!(run(&mut restarted, &dst, 1, 0).is_err());
        run(&mut restarted, &dst, 3, 2).unwrap();
        assert_eq!(
            answer(&mut restarted, &poll),
            Event::ForkRan(
                a,
                3,
                [
                    3u64.to_le_bytes().as_slice(),
                    &1u32.to_le_bytes(),
                    &job(3, 2, a)[36..],
                    &1u32.to_le_bytes(),
                    b"x"
                ]
                .concat()
            )
        );
        assert_eq!(
            fs::read(groups.path(&dst.name).unwrap().join("observed")).unwrap(),
            [2]
        );
    }
}
