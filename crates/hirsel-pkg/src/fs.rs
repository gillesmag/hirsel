use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

#[cfg(hirsel_fault_laws)]
mod lock_law;
#[cfg(hirsel_fault_laws)]
pub use lock_law::{arm_lock_faults, atomic_write_lock};

#[cfg(hirsel_fault_laws)]
pub(crate) enum WriteLaw<'a> {
    DevState(fn() -> io::Result<()>),
    PackageLock(&'a hirsel_test_platform::fault::Armed),
}

/// Replace `path` with `bytes` so that a crash or power loss at any point
/// leaves either the old file or the new one, and once this returns, the new
/// one. The steps follow POSIX: a fsync of the temporary file makes its bytes
/// durable before the rename names them. The rename replaces the entry
/// atomically, and only a fsync of the parent directory makes that entry
/// durable.
///
/// On Apple platforms both barriers use `fcntl(F_FULLFSYNC)`.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_with(
        path,
        |file| file.write_all(bytes),
        #[cfg(hirsel_fault_laws)]
        None,
    )
}

#[cfg(hirsel_fault_laws)]
pub fn atomic_write_dev_state(
    path: &Path,
    bytes: &[u8],
    before_rename: fn() -> io::Result<()>,
) -> io::Result<()> {
    atomic_write_with(
        path,
        |file| file.write_all(bytes),
        Some(WriteLaw::DevState(before_rename)),
    )
}

pub(crate) fn atomic_write_with(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
    #[cfg(hirsel_fault_laws)] law: Option<WriteLaw<'_>>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    write(file.as_file_mut())?;
    #[cfg(hirsel_fault_laws)]
    if let Some(WriteLaw::PackageLock(controller)) = law {
        lock_law::sync_file(file.as_file(), controller)?;
    } else {
        durability_barrier(file.as_file())?;
    }
    #[cfg(not(hirsel_fault_laws))]
    durability_barrier(file.as_file())?;
    let temp = file.into_temp_path();
    #[cfg(hirsel_fault_laws)]
    if let Some(WriteLaw::DevState(before_rename)) = law {
        before_rename()?;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the staged file is synced above and the parent directory is synced below"
    )]
    fs::rename(&temp, path)?;
    temp.keep()?;
    let directory = File::open(parent)?;
    #[cfg(hirsel_fault_laws)]
    if let Some(WriteLaw::PackageLock(controller)) = law {
        return lock_law::sync_directory(&directory, path, controller);
    }
    durability_barrier(&directory)
}

#[cfg(target_vendor = "apple")]
fn durability_barrier(file: &File) -> io::Result<()> {
    rustix::io::retry_on_intr(|| rustix::fs::fcntl_fullfsync(file)).map_err(Into::into)
}

#[cfg(not(target_vendor = "apple"))]
fn durability_barrier(file: &File) -> io::Result<()> {
    file.sync_all()
}
