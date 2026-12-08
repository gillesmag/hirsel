//! Common durable storage for caller-owned operation receipts.
use crate::launcher::session::Wire;
use hirsel_cli_output::Failure;
use hirsel_core_ids::hex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

pub fn digest(v: &impl Wire) -> String {
    hex::encode(&Sha256::digest(v.encode()))
}

pub fn operations_dir() -> Result<PathBuf, Failure> {
    let state = hirsel_dirs::state_home()
        .ok_or_else(|| Failure::input("receipt", "an absolute state directory is required"))?;
    Ok(state.join("hirsel/operations"))
}

fn make_dirs(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    make_dirs(parent)?;
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => (),
        Err(e) => return Err(e),
    }
    fs::File::open(parent)?.sync_all()
}
pub fn persist(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let dir = path.parent().unwrap();
    make_dirs(dir)?;
    let m = fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid() != crate::operator::operator_uid() || m.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "operations directory must be private",
        ));
    }
    let mut t = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut t, value)?;
    t.write_all(b"\n")?;
    let (_, staged) = t.into_parts();
    hirsel_durable_publish::durable_publish_new(&staged, path)?;
    staged.keep().map(drop).map_err(|e| e.error)
}
