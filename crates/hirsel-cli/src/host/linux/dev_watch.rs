use crate::request::launch::dev::notifications::{Names, Wake};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags as R, WatchFlags as W};
use std::{collections::BTreeMap, io, path::PathBuf, time::Duration};
use std::{
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
};

pub(crate) struct Watch {
    fd: OwnedFd,
    missing: bool,
    names: BTreeMap<i32, (PathBuf, Names)>,
}

impl Watch {
    pub(crate) fn open(dirs: BTreeMap<PathBuf, Names>, missing: bool) -> io::Result<Self> {
        let fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        let mut watched = BTreeMap::<i32, (PathBuf, Names)>::new();
        let flags = W::ONLYDIR
            | W::ATTRIB
            | W::MODIFY
            | W::CLOSE_WRITE
            | W::CREATE
            | W::DELETE
            | W::MOVE
            | W::MOVE_SELF
            | W::DELETE_SELF;
        for (dir, names) in dirs {
            match inotify::add_watch(&fd, &dir, flags) {
                Ok(wd) => {
                    let (_, entries) = watched.entry(wd).or_insert_with(|| (dir, Names::new()));
                    for (name, kind) in names {
                        entries
                            .entry(name)
                            .and_modify(|k| *k = kind.max(*k))
                            .or_insert(kind);
                    }
                }
                Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Self {
            fd,
            missing,
            names: watched,
        })
    }

    pub(crate) fn wait(&mut self, timeout: Duration) -> io::Result<Wake> {
        let mut poll = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
        // SAFETY: poll borrows one live descriptor for this call.
        let ready = unsafe { libc::poll(&mut poll, 1, ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        if ready <= 0 {
            return Ok(Wake::Timeout);
        }
        let mut buf = [MaybeUninit::uninit(); 8192];
        let mut events = inotify::Reader::new(&self.fd, &mut buf);
        let mut wake = Wake::Timeout;
        loop {
            let event = match events.next() {
                Ok(event) => event,
                Err(rustix::io::Errno::AGAIN) => break,
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            };
            if event.events().intersects(
                R::QUEUE_OVERFLOW | R::IGNORED | R::MOVE_SELF | R::DELETE_SELF | R::UNMOUNT,
            ) {
                return Ok(Wake::Reconcile);
            }
            if self.missing && event.events().intersects(R::CREATE | R::MOVED_TO) {
                wake = Wake::Reconcile;
            }
            if let Some(name) = event.file_name()
                && let Some((dir, names)) = self.names.get(&event.wd())
                && let name = std::ffi::OsStr::from_bytes(name.to_bytes())
                && let Some(kind) = names.get(name)
            {
                let membership = event.events().intersects(R::DELETE | R::MOVED_FROM)
                    || (event.events().intersects(R::MOVED_TO | R::CREATE)
                        && dir.join(name).is_symlink());
                wake = wake.max(if membership { Wake::Reconcile } else { *kind });
            }
            // Bound a drain to one read. The descriptor stays readable
            // if more events arrived and the quiet deadline still applies.
            if events.is_buffer_empty() {
                break;
            }
        }
        Ok(wake)
    }
}
