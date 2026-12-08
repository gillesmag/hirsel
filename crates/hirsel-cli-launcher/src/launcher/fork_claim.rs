//! Preserve only issuer-authorized holder exports across launcher restarts.
use super::fork_job::{private_child, publish_synced_at};
use super::session::{Child, Group, Reader, Wire, Writer, malformed};
use crate::host::spawn::open_beneath;
use rustix::fs::{Mode, OFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[derive(PartialEq)]
struct CaptureClaim {
    child: Child,
    expected: (u64, u64),
    bytes: u64,
}

impl Wire for CaptureClaim {
    fn put(&self, w: &mut Writer) {
        self.child.put(w);
        w.u64(self.expected.0);
        w.u64(self.expected.1);
        w.u64(self.bytes);
    }

    fn get(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(Self {
            child: Child::get(r)?,
            expected: (r.u64()?, r.u64()?),
            bytes: r.u64()?,
        })
    }
}

fn read(root: &File, name: &str) -> io::Result<Option<Vec<u8>>> {
    let fd = match rustix::fs::openat(
        root,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = vec![];
    File::from(fd).take(257).read_to_end(&mut bytes)?;
    if bytes.len() > 256 {
        return Err(malformed("oversized fork capture claim"));
    }
    Ok(Some(bytes))
}

fn record(root: &File, name: &str, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = File::from(rustix::fs::openat(
        root,
        "claim.tmp",
        OFlags::WRONLY | OFlags::CREATE | OFlags::TRUNC | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::from_raw_mode(0o600),
    )?);
    tmp.write_all(bytes)?;
    tmp.sync_all()?;
    publish_synced_at(root, "claim.tmp", root, name)
}

// Leave a non-export directory at the holder's old name. A duplicate capture
// already queued on its lifecycle stream can neither replace it nor allocate
// another export. After a crash the hard link proves whether the swap occurred.
fn adopt(state: &Path, job: &File, group: &Group, attempt: &[u8; 16]) -> io::Result<()> {
    use rustix::fs::{AtFlags, RenameFlags};
    match open_beneath(job.as_fd(), "capture") {
        Ok(_) => return job.sync_all(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let scratch = open_beneath(File::open(state)?.as_fd(), "scratch")?;
    let holder = File::from(open_beneath(scratch.as_fd(), group_scratch(group))?);
    let name = format!("backup-fork-{}", hirsel_core_ids::hex::encode(attempt));
    let export = File::from(open_beneath(holder.as_fd(), &name)?);
    let swap = private_child(job, "capture-swap")?;
    // The marker is exposed in holder scratch. It must not alias any receipt or scope data.
    let anchor = File::from(rustix::fs::openat(
        job,
        "swap-anchor",
        OFlags::CREATE | OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::from_raw_mode(0o400),
    )?);
    anchor.sync_all()?;
    job.sync_all()?;
    let identity = rustix::fs::fstat(&anchor)?;
    let marked = |dir: &File| -> io::Result<bool> {
        match rustix::fs::statat(dir, "capture-transferred", AtFlags::SYMLINK_NOFOLLOW) {
            Ok(marker) if marker.st_dev == identity.st_dev && marker.st_ino == identity.st_ino => {
                Ok(true)
            }
            Ok(_) => Err(malformed("foreign capture swap marker")),
            Err(rustix::io::Errno::NOENT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    };
    if !marked(&export)? {
        if !marked(&swap)? {
            rustix::fs::linkat(
                job,
                "swap-anchor",
                &swap,
                "capture-transferred",
                AtFlags::empty(),
            )?;
            swap.sync_all()?;
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "swap a synced marker for the synced holder export between retained descriptors, then sync both parents"
        )]
        rustix::fs::renameat_with(job, "capture-swap", &holder, &name, RenameFlags::EXCHANGE)?;
    }
    holder.sync_all()?;
    job.sync_all()?;
    publish_synced_at(job, "capture-swap", job, "capture")
}

fn claim_in(root: &File) -> io::Result<Option<CaptureClaim>> {
    read(root, "issuer")?
        .map(|v| CaptureClaim::decode(&v))
        .transpose()
}

pub(super) fn group_scratch(g: &Group) -> String {
    format!(
        "{}-{}",
        hirsel_core_ids::hex::encode(g.name.as_bytes()),
        g.incarnation
    )
}

// With no helper outstanding the Catalog can redeliver the capture command after
// losing the launcher's reply. Bind the issuer before sending it to the holder.
pub(super) fn begin(
    state: &Path,
    child: &Child,
    expected: (u64, u64),
    nonce: &[u8; 16],
    amount: u64,
    serving: bool,
) -> io::Result<Option<u64>> {
    super::fork_job::class_tag(&child.group)?;
    if !matches!(child.role, super::session::Role::Serving(_)) {
        return Err(malformed("fork capture requires a serving child"));
    }
    let (forks, _lease) = super::fork_job::worker_lease(state)?;
    let name = hirsel_core_ids::hex::encode(nonce);
    let root = if serving {
        private_child(&forks, &name)?
    } else {
        File::from(open_beneath(forks.as_fd(), &name)?)
    };
    let scope = CaptureClaim {
        child: child.clone(),
        expected,
        bytes: amount,
    };
    match claim_in(&root)? {
        Some(saved) if saved != scope => return Err(malformed("fork capture issuer changed")),
        Some(_) => (),
        None if serving => record(&root, "issuer", &scope.encode())?,
        None => return Err(malformed("no fork capture issuer")),
    }
    if let Some(head) = read(&root, "captured-head")? {
        let v = u64::from_le_bytes(
            head.try_into()
                .map_err(|_| malformed("invalid fork capture head"))?,
        );
        adopt(state, &root, &child.group, nonce)?;
        return Ok(Some(v));
    }
    Ok(None)
}

pub(super) fn received(
    state: &Path,
    child: &Child,
    expected: (u64, u64),
    nonce: &[u8; 16],
    head: u64,
) -> io::Result<()> {
    let (forks, _lease) = super::fork_job::worker_lease(state)?;
    let root = File::from(open_beneath(
        forks.as_fd(),
        hirsel_core_ids::hex::encode(nonce),
    )?);
    let claim = claim_in(&root)?.ok_or_else(|| malformed("unsolicited fork capture"))?;
    if &claim.child != child || claim.expected != expected {
        return Err(malformed("foreign fork capture issuer"));
    }
    match read(&root, "captured-head")? {
        Some(old) if old != head.to_le_bytes() => {
            return Err(malformed("fork capture head changed"));
        }
        Some(_) => (),
        None => {
            let scratch = open_beneath(File::open(state)?.as_fd(), "scratch")?;
            let parent = open_beneath(scratch.as_fd(), group_scratch(&child.group))?;
            let name = format!("backup-fork-{}", hirsel_core_ids::hex::encode(nonce));
            let _export = open_beneath(parent.as_fd(), name)?;
            record(&root, "captured-head", &head.to_le_bytes())?;
        }
    }
    adopt(state, &root, &child.group, nonce)
}

pub(super) fn check_worker(root: &File, source: &Group, job: &[u8]) -> io::Result<()> {
    // Older launchers moved their first capture under the durable RunFork scope.
    if let Some(claim) = claim_in(root)? {
        if &claim.child.group != source
            || job.get(36..44) != Some(&claim.expected.0.to_le_bytes())
            || job.get(44..52) != Some(&claim.expected.1.to_le_bytes())
            || job.get(16..24) != Some(&claim.bytes.to_le_bytes())
            || read(root, "captured-head")?.is_none()
        {
            return Err(malformed("Directory founder capture owner"));
        }
    }
    Ok(())
}

pub(super) fn issued(root: &File) -> io::Result<bool> {
    Ok(claim_in(root)?.is_some())
}

pub(super) fn may_reap(root: &File, source: &Child, expected: (u64, u64)) -> io::Result<bool> {
    Ok(claim_in(root)?.is_none_or(|claim| &claim.child == source && claim.expected == expected))
}

// The startup state lock and lifecycle recovery have fenced old serving children.
// Keep only names tied to synced capture commands. A symlink never qualifies.
pub(super) fn reset_scratch(state: &Path) -> io::Result<()> {
    let mut keep: BTreeMap<OsString, BTreeSet<OsString>> = BTreeMap::new();
    let state = File::open(state)?;
    let scratch = private_child(&state, "scratch")?;
    let forks = match open_beneath(state.as_fd(), "forks") {
        Ok(forks) => Some(File::from(forks)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if let Some(forks) = forks {
        for entry in rustix::fs::Dir::read_from(&forks)? {
            let entry = entry?;
            let name = entry.file_name().to_bytes();
            if name.len() != 32
                || !name
                    .iter()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            {
                continue;
            }
            let name = std::str::from_utf8(name).unwrap();
            let root = File::from(open_beneath(forks.as_fd(), name)?);
            if let Some(scope) = claim_in(&root)? {
                keep.entry(group_scratch(&scope.child.group).into())
                    .or_default()
                    .insert(format!("backup-fork-{name}").into());
            }
        }
    }
    for entry in rustix::fs::Dir::read_from(&scratch)? {
        let entry = entry?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        if let Some(names) = keep.get(name) {
            let group = open_beneath(scratch.as_fd(), name)?;
            for item in rustix::fs::Dir::read_from(&group)? {
                let item = item?;
                let leaf = OsStr::from_bytes(item.file_name().to_bytes());
                if leaf == "." || leaf == ".." {
                    continue;
                }
                if names.contains(leaf) && open_beneath(group.as_fd(), leaf).is_ok() {
                    continue;
                }
                super::group_dir::remove_entry(group.as_fd(), leaf)?;
            }
        } else {
            super::group_dir::remove_entry(scratch.as_fd(), name)?;
        }
    }
    Ok(())
}

impl<I: super::Images> super::Launcher<I> {
    pub(super) fn capture_request(
        &self,
        child: &Child,
        cmd: &super::session::HostCommand,
    ) -> Option<super::session::HostReply> {
        use super::session::{HostCommand, HostReply};
        let HostCommand::CaptureForkDirectory(hi, lo, attempt, amount) = cmd else {
            return None;
        };
        match begin(
            &self.forks.state,
            child,
            (*hi, *lo),
            attempt,
            *amount,
            self.supervisor.may_hold_fork_capture(child),
        ) {
            Ok(Some(head)) => Some(HostReply::ForkCaptured(*attempt, *hi, *lo, head)),
            Err(_) => Some(cmd.missing_endpoint()),
            Ok(None) => None,
        }
    }

    pub(super) fn capture_answer(
        &self,
        child: &Child,
        reply: super::session::HostReply,
    ) -> super::session::HostReply {
        use super::session::HostReply;
        if let HostReply::ForkCaptured(attempt, hi, lo, head) = &reply
            && received(&self.forks.state, child, (*hi, *lo), attempt, *head).is_err()
        {
            return HostReply::ForkRefused(*attempt, vec![5]);
        }
        reply
    }
}
