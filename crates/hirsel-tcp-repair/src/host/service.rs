//! The host supervisor supplies two fresh Unix socket pairs. stdin is its
//! private control connection, stdout is the paired HBC1 endpoint. The
//! supervisor holds the traffic fence independently across helper death.
//! One private, non-rollback state directory per transfer, on durable storage.
use super::repair;
use hirsel_core_net::external_wire::{
    self as wire, Assignment, Client, Digest, Peer, Profile, Service,
};
use hirsel_durable_publish::durable_publish_new;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
struct Provision {
    job: Assignment,
    peer: Peer,
    budget_ms: u32,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn require(ok: bool) -> io::Result<()> {
    if ok { Ok(()) } else { Err(invalid()) }
}

struct Vault<'a> {
    root: &'a Path,
    key: Zeroizing<Digest>,
    job: &'a Assignment,
    _lock: File,
}
impl<'a> Vault<'a> {
    fn lock(root: &'a Path, key: Zeroizing<Digest>, job: &'a Assignment) -> io::Result<Self> {
        let lock = File::open(root)?;
        lock.try_lock().map_err(io::Error::from)?;
        require(
            !root.join("spent").try_exists()?
                && job.sessions.len() == job.plan.count as usize
                && (1..=128 * 1024 * 1024).contains(&job.plan.checkpoint_bytes),
        )?;
        let held = root.join("held").try_exists()?;
        require(
            held == job.held.is_some() && held == (job.identity.profile == Profile::TcpRestore),
        )?;
        Ok(Self {
            root,
            key,
            job,
            _lock: lock,
        })
    }
    fn context(&self) -> io::Result<Vec<u8>> {
        let mut aad = b"HBC1/checkpoint".to_vec();
        serde_json::to_writer(&mut aad, &self.job.plan)?;
        // Bind absence too. Otherwise dropping a trailing record would make
        // the shorter expected prefix match the start of the longer batch.
        aad.extend(wire::hash(&self.prefix()?));
        Ok(aad)
    }
    fn prefix(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        for (index, session) in self.job.sessions.iter().enumerate() {
            if let Some(record) = session {
                require(!record.is_empty())?;
                bytes.extend(self.job.plan.session_context(index as u32));
                bytes.extend((record.len() as u64).to_le_bytes());
                bytes.extend(record);
            }
        }
        Ok(bytes)
    }
    fn publish(&self, bytes: Vec<u8>) -> io::Result<Digest> {
        let sealed = wire::seal(&self.key, &self.context()?, bytes)?;
        require(sealed.len() as u64 <= self.job.plan.checkpoint_bytes)?;
        let mut staged = tempfile::NamedTempFile::new_in(self.root)?;
        staged.write_all(&sealed)?;
        durable_publish_new(staged.path(), &self.root.join("held"))?;
        Ok(wire::hash(&sealed))
    }
    fn consume(&self) -> io::Result<Zeroizing<Vec<u8>>> {
        let held = self.root.join("held");
        let mut bytes = Zeroizing::new(Vec::new());
        File::open(&held)?
            .take(self.job.plan.checkpoint_bytes + 1)
            .read_to_end(&mut bytes)?;
        require(
            bytes.len() as u64 <= self.job.plan.checkpoint_bytes
                && Some(wire::hash(&bytes)) == self.job.held,
        )?;
        let clear = wire::open(&self.key, &self.context()?, &mut bytes)?;
        let prefix = self.prefix()?;
        let data = Zeroizing::new(
            clear
                .strip_prefix(prefix.as_slice())
                .ok_or_else(invalid)?
                .to_vec(),
        );
        // No socket creation, even in repair mode, until the tombstone is durable.
        durable_publish_new(&held, &self.root.join("spent"))?;
        Ok(data)
    }
}

fn batch(job: &Assignment, mut bytes: &[u8], end: Instant) -> io::Result<Vec<OwnedFd>> {
    let mut fds = Vec::new();
    for _ in 0..job.plan.count {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        fds.push(repair::restore(&mut bytes, end)?);
    }
    require(bytes.is_empty())?;
    Ok(fds)
}

/// Only called from the single-threaded service. The worker has no subprocess
/// path. It owns neither supervisor connection. Wait for exit before forwarding.
fn worker(
    job: &Assignment,
    bytes: &[u8],
    end: Instant,
    service: Service,
    control: UnixStream,
) -> io::Result<(Vec<OwnedFd>, Service, UnixStream)> {
    let (a, b) = UnixStream::pair()?;
    // SAFETY: getters take no pointers.
    let peer = Peer {
        pid: unsafe { libc::getpid() },
        uid: unsafe { libc::geteuid() },
    };
    let mut identity = job.identity;
    identity.attempt = wire::nonce()?;
    // SAFETY: the single-threaded binary forks before starting any threads.
    // The child exits directly and cannot run any parent cleanup.
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        drop(a);
        drop(service);
        drop(control);
        // SAFETY: these are the two inherited supervisor endpoints.
        unsafe {
            libc::close(0);
            libc::close(1);
        }
        let result = Service::accept(b, peer, identity, job.plan, end, || Ok(()))
            .and_then(|service| service.restore(batch(job, bytes, end)?))
            .and_then(|release| release.released());
        // SAFETY: terminate only this worker without touching parent state.
        unsafe { libc::_exit(i32::from(result.is_err())) };
    }
    drop(b);
    let result = (|| -> io::Result<_> {
        let (fds, pending) = Client::begin(a, peer, identity, job.plan, end)?.restore()?;
        pending.release()?;
        Ok(fds)
    })();
    let mut status = 0;
    loop {
        // SAFETY: wait only for the worker just created.
        if unsafe { libc::waitpid(pid, &mut status, 0) } == pid {
            break;
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
    require(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0)?;
    Ok((result?, service, control))
}

fn read_control(control: &mut UnixStream, mut buf: &mut [u8], end: Instant) -> io::Result<()> {
    while !buf.is_empty() {
        let left = end
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        control.set_read_timeout(Some(left))?;
        let n = control.read(buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
    }
    Ok(())
}

pub fn run() -> io::Result<()> {
    // SAFETY: disable crash dumps before receiving private state.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let channel = UnixStream::from(io::stdout().as_fd().try_clone_to_owned()?);
    let startup = Duration::from_secs(5);
    let start = Instant::now() + startup;
    control.set_write_timeout(Some(startup))?;
    let mut len = [0; 4];
    read_control(&mut control, &mut len, start)?;
    let len = u32::from_le_bytes(len) as usize;
    require(len <= 8 * 1024 * 1024)?;
    let mut buf = vec![0; len];
    read_control(&mut control, &mut buf, start)?;
    let Provision {
        job,
        peer,
        budget_ms,
    } = serde_json::from_slice(&buf)?;
    let mut key = Zeroizing::new([0; 32]);
    // Both socket pairs must come from the supervisor that started us.
    // SAFETY: getppid has no pointer arguments.
    require(peer.pid == unsafe { libc::getppid() })?;
    peer.check(&control)?;
    read_control(&mut control, &mut *key, start)?;
    let end = Instant::now() + Duration::from_millis(budget_ms.into());
    let vault = Vault::lock(Path::new("."), key, &job)?;
    let service = Service::accept(channel, peer, job.identity, job.plan, end, || {
        repair::probe()?;
        // A fresh acknowledgement on the private control socket attests
        // traffic isolation before any descriptor changes hands.
        control.write_all(&job.plan.transfer)?;
        let mut isolated = [0; 16];
        read_control(&mut control, &mut isolated, end)?;
        require(isolated == job.plan.transfer)
    })?;
    match job.identity.profile {
        Profile::TcpExport => {
            let (fds, receipt) = service.export()?;
            let mut bytes = vault.prefix()?;
            for fd in fds {
                if Instant::now() >= end {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                repair::checkpoint(fd, &mut bytes, job.plan.checkpoint_bytes as usize)?;
            }
            receipt.held(vault.publish(bytes)?)
        }
        Profile::TcpRestore => {
            let bytes = vault.consume()?;
            drop(vault);
            let (fds, service, mut control) = worker(&job, &bytes, end, service, control)?;
            let release = service.restore(fds)?;
            control.write_all(&job.identity.attempt)?;
            let mut released = [0; 16];
            read_control(&mut control, &mut released, end)?;
            require(released == job.identity.attempt)?;
            release.released()
        }
    }
}

#[cfg(test)]
mod tests;
