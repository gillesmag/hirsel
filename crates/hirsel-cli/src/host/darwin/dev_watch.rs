use crate::request::launch::dev::notifications::{Names, Wake};
use std::collections::BTreeSet;
use std::{collections::BTreeMap, io, path::PathBuf, time::Duration};
use std::{
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
};

pub(crate) struct Watch {
    queue: OwnedFd,
    _nodes: Vec<File>,
}

impl Watch {
    pub(crate) fn open(dirs: BTreeMap<PathBuf, Names>, _missing: bool) -> io::Result<Self> {
        // SAFETY: kqueue returns a fresh descriptor on success.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let queue = unsafe { OwnedFd::from_raw_fd(fd) };
        rustix::io::fcntl_setfd(&queue, rustix::io::FdFlags::CLOEXEC)?;
        let mut paths = BTreeSet::new();
        for (dir, names) in dirs {
            // Directory vnodes report replacement; file vnodes report writes.
            paths.extend(names.into_keys().map(|name| dir.join(name)));
            paths.insert(dir);
        }
        let mut nodes = vec![];
        for path in paths {
            let node = match File::options()
                .read(true)
                .custom_flags(libc::O_EVTONLY)
                .open(path)
            {
                Ok(node) => node,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            };
            let change = libc::kevent {
                ident: node.as_raw_fd() as _,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: libc::NOTE_WRITE
                    | libc::NOTE_ATTRIB
                    | libc::NOTE_DELETE
                    | libc::NOTE_RENAME
                    | libc::NOTE_REVOKE,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            // SAFETY: the registered node stays open for the life of the queue.
            if unsafe { libc::kevent(fd, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) }
                < 0
            {
                return Err(io::Error::last_os_error());
            }
            nodes.push(node);
        }
        Ok(Self {
            queue,
            _nodes: nodes,
        })
    }

    pub(crate) fn wait(&mut self, timeout: Duration) -> io::Result<Wake> {
        let ts = libc::timespec {
            tv_sec: timeout.as_secs() as _,
            tv_nsec: timeout.subsec_nanos().into(),
        };
        let mut out = std::mem::MaybeUninit::uninit();
        // SAFETY: the queue is live and out has space for one event.
        let ready = unsafe {
            libc::kevent(
                self.queue.as_raw_fd(),
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                1,
                &ts,
            )
        };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        Ok(if ready > 0 {
            Wake::Reconcile
        } else {
            Wake::Timeout
        })
    }
}
