use super::{Store, unlink};
use hirsel_core_ids::ContentHash;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub(super) const LOCK_AGE: Duration = Duration::from_secs(90 * 60);
pub(super) const DISPUTE_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);
pub(super) const DISPUTES: usize = 4096;
const REMOTE: &str = "remote";

#[derive(Default)]
pub struct Passes {
    pub locks: u64,
    pub expired: u64,
    pub disputes: u64,
}

pub(super) fn collect(root: &Path, now: SystemTime) -> io::Result<Passes> {
    let locks = sweep_locks(root, now)?;
    let (expired, disputes) = expire_disputes(root, now)?;
    Ok(Passes {
        locks,
        expired,
        disputes,
    })
}

fn files(directory: &Path) -> io::Result<Vec<(SystemTime, PathBuf)>> {
    let names = match fs::read_dir(directory) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        names => names?,
    };
    let mut files = Vec::new();
    for name in names {
        let name = name?;
        let meta = name.metadata()?;
        if meta.is_file() {
            files.push((meta.modified()?, name.path()));
        }
    }
    Ok(files)
}

fn older(used: SystemTime, now: SystemTime, age: Duration) -> bool {
    now.duration_since(used).is_ok_and(|since| since > age)
}

/// Re-checks age after taking the lock because another run may have used it since.
fn sweep_locks(root: &Path, now: SystemTime) -> io::Result<u64> {
    let mut swept = 0;
    for (used, path) in files(&root.join("locks"))? {
        if !older(used, now, LOCK_AGE) {
            continue;
        }
        let file = match fs::File::open(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            file => file?,
        };
        if super::super::lock(&file, libc::LOCK_EX | libc::LOCK_NB)?
            && older(file.metadata()?.modified()?, now, LOCK_AGE)
            && unlink(&path)?
        {
            swept += 1;
        }
    }
    Ok(swept)
}

fn expire_disputes(root: &Path, now: SystemTime) -> io::Result<(u64, u64)> {
    let top = root.join("disputes");
    let mut disputes = files(&top)?;
    let remote = match fs::read_dir(top.join(REMOTE)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        testers => testers?
            .map(|t| t.map(|t| t.path()))
            .collect::<io::Result<_>>()?,
    };
    // A tester's directory stays: a run may be writing a dispute into it.
    for tester in &remote {
        disputes.extend(files(tester)?);
    }
    disputes.sort_by(|a, b| b.0.cmp(&a.0));
    let expired = disputes
        .iter()
        .enumerate()
        .filter(|(rank, (made, _))| *rank >= DISPUTES || older(*made, now, DISPUTE_AGE))
        .map(|(_, (_, path))| path)
        .collect::<Vec<_>>();
    let vetoed = expired
        .iter()
        .filter(|path| path.parent() == Some(&*top))
        .filter_map(|path| hirsel_core_ids::hex::decode(path.file_name()?.to_str()?))
        .filter_map(|key| Some(ContentHash(key.try_into().ok()?)))
        .collect::<Vec<_>>();
    if !vetoed.is_empty() {
        let store = Store::flat_reader(root);
        for key in vetoed {
            store.put_mutable(key, &[])?;
        }
        store.commit()?;
    }
    let mut gone = 0;
    for path in &expired {
        gone += u64::from(unlink(path)?);
    }
    Ok((gone, disputes.len() as u64 - gone))
}
