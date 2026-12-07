//! The provider's handle tables. Units on every slot thread issue on one
//! provider at once, so the tables sit behind one lock, held only for the
//! lookup or update and never across a syscall that can wait.
use super::{Installed, Listing, OsProvider};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    sync::{MutexGuard, atomic::Ordering::Relaxed},
};

#[derive(Default)]
pub(super) struct Tables {
    pub(super) directories: BTreeMap<u64, OwnedFd>,
    pub(super) files: BTreeMap<u64, OpenFile>,
    pub(super) listings: BTreeMap<u64, Listing>,
    /// The directory and file handles at or below a `SimDir` root.
    pub(super) sim: BTreeSet<u64>,
    /// A `SimDir` entry's host inode and the number it reports, in first-seen order.
    pub(super) sim_inodes: BTreeMap<u64, u64>,
}

/// Directory descriptors installed by a Unix endpoint grant.
#[derive(Default)]
pub struct UnixRoots(Option<Installed<BTreeMap<String, OwnedFd>>>);

impl UnixRoots {
    pub fn insert(&mut self, name: String, directory: OwnedFd) {
        self.0
            .get_or_insert_with(|| Installed::new(BTreeMap::new()))
            .insert(name, directory);
    }

    pub(crate) fn get(&self, name: &str) -> Option<&OwnedFd> {
        self.0.as_ref()?.get(name)
    }
}

pub(super) struct OpenFile {
    fd: Option<OwnedFd>,
    peer_wait: bool,
    /// Whether writes wait for room first (`host::file::takes_room`).
    room: bool,
    /// Whether this descriptor currently holds an advisory flock acquired
    /// through `OsProvider`.
    locked: bool,
}

impl OpenFile {
    #[expect(
        clippy::unwrap_used,
        reason = "only close and drop, which consume the file, take fd"
    )]
    pub(super) fn raw_fd(&self) -> i32 {
        self.fd.as_ref().unwrap().as_raw_fd()
    }

    fn unlock(&mut self) -> io::Result<()> {
        if !self.locked {
            return Ok(());
        }
        let fd = self.raw_fd();
        // Release the flock before closing the descriptor. io-wq may still
        // hold a reference to the open file description after close.
        let result = loop {
            // SAFETY: this OpenFile still owns fd.
            if unsafe { libc::flock(fd, libc::LOCK_UN) } == 0 {
                break Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                break Err(error);
            }
        };
        self.locked = false;
        result
    }

    pub(super) fn close(mut self) -> io::Result<()> {
        let unlock = self.unlock();
        #[expect(
            clippy::unwrap_used,
            reason = "only close and drop, which consume the file, take fd"
        )]
        let close = super::path::close_file(self.fd.take().unwrap());
        unlock.and(close)
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        let _ = self.unlock();
    }
}

#[cfg(feature = "unit-check")]
impl OsProvider {
    pub fn file_descriptor(&self, handle: u64) -> i32 {
        self.file(handle)
    }

    pub fn adopt_file(&mut self, fd: OwnedFd) -> u64 {
        self.insert_file(fd)
    }

    pub fn adopt_directory(&mut self, fd: OwnedFd) -> u64 {
        self.insert_directory(fd)
    }
}

impl OsProvider {
    pub(super) fn id(&self) -> u64 {
        let id = self.next.fetch_add(1, Relaxed);
        if id == u64::MAX {
            hirsel_rt_kernel::run_stop::stop_static(b"HostHandles");
        }
        id
    }
    pub(super) fn tables(&self) -> MutexGuard<'_, Tables> {
        self.tables
            .get_or_init(|| Installed::new(std::sync::Mutex::default()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }
    /// The descriptor behind a live directory handle. Directories stay open
    /// until the run ends, so the number outlives the lock.
    pub(super) fn directory(&self, handle: u64) -> i32 {
        self.tables().directories[&handle].as_raw_fd()
    }
    /// The descriptor behind a live file handle. The issuing unit owns the
    /// handle, so no other unit closes it while this operation runs.
    pub(super) fn file(&self, handle: u64) -> i32 {
        self.tables().files[&handle].raw_fd()
    }
    /// The file's descriptor, whether its writes take the ring, and whether
    /// they wait for room first.
    pub(super) fn write_target(&self, handle: u64) -> std::io::Result<(i32, bool, bool)> {
        let (fd, peer, room) = {
            let tables = self.tables();
            let file = &tables.files[&handle];
            (file.raw_fd(), file.peer_wait, file.room)
        };
        Ok((fd, !peer && crate::host::write_ring()?, room))
    }

    pub(super) fn peer_file(&self, handle: u64) -> bool {
        self.tables().files[&handle].peer_wait
    }

    pub(super) fn set_file_locked(&self, handle: u64, locked: bool) {
        if let Some(file) = self.tables().files.get_mut(&handle) {
            file.locked = locked;
        }
    }

    pub(super) fn insert_file(&self, fd: OwnedFd) -> u64 {
        let id = self.id();
        let peer_wait = (crate::host::TIED_FILE_WRITES || hirsel_rt_kernel::unit::untied())
            && super::metadata::file_stat(fd.as_fd())
                .map_or(true, |stat| stat.st_mode & libc::S_IFMT != libc::S_IFREG);
        let room = crate::host::file::takes_room(fd.as_raw_fd());
        self.tables().files.insert(
            id,
            OpenFile {
                fd: Some(fd),
                peer_wait,
                room,
                locked: false,
            },
        );
        id
    }
    pub(super) fn remove_file(&self, handle: u64) -> Option<OpenFile> {
        let mut tables = self.tables();
        tables.sim.remove(&handle);
        tables.files.remove(&handle)
    }
    pub(super) fn insert_directory(&self, fd: OwnedFd) -> u64 {
        let id = self.id();
        self.tables().directories.insert(id, fd);
        id
    }
}
