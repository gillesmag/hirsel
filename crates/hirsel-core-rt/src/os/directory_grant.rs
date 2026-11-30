//! Resolve a launch directory and retain the authority needed to create it later.
use std::{
    ffi::{CStr, CString},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Component, Path},
};

pub(crate) enum Directory {
    Open(OwnedFd),
    Missing {
        parent: OwnedFd,
        names: Vec<CString>,
    },
}

pub(crate) fn open(path: &Path) -> io::Result<OwnedFd> {
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(path)
        .map(Into::into)
}

/// Open `path` with `base` as the directory a relative path starts from.
/// Without a base that is the process's working directory.
pub(crate) fn open_in(base: Option<BorrowedFd<'_>>, path: &Path) -> io::Result<OwnedFd> {
    let Some(base) = base else {
        return open(path);
    };
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the caller holds the base and the path through openat.
    let fd = unsafe {
        libc::openat(
            base.as_raw_fd(),
            path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn open_component(parent: RawFd, name: &CStr) -> io::Result<OwnedFd> {
    // SAFETY: the caller holds the parent and name through openat.
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

impl Directory {
    pub(crate) fn prepare(path: &Path) -> io::Result<Self> {
        Self::prepare_in(None, path)
    }

    /// `prepare` with `base` as the directory a relative path starts from.
    pub(crate) fn prepare_in(base: Option<BorrowedFd<'_>>, path: &Path) -> io::Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        match open_in(base, path) {
            Ok(fd) => return Ok(Self::Open(fd)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let mut parent = match base {
            Some(base) if !path.is_absolute() => base.try_clone_to_owned()?,
            _ => open(Path::new(if path.is_absolute() { "/" } else { "." }))?,
        };
        let names = path
            .components()
            .filter_map(|component| match component {
                Component::RootDir | Component::CurDir => None,
                Component::Normal(name) => {
                    Some(CString::new(name.as_bytes()).map_err(io::Error::from))
                }
                _ => Some(Err(io::Error::from_raw_os_error(libc::EINVAL))),
            })
            .collect::<io::Result<Vec<_>>>()?;
        for (index, name) in names.iter().enumerate() {
            match open_component(parent.as_raw_fd(), name) {
                Ok(fd) => parent = fd,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Self::Missing {
                        parent,
                        names: names.into_iter().skip(index).collect(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Self::Open(parent))
    }

    pub(crate) fn finish(self) -> io::Result<OwnedFd> {
        match self {
            Self::Open(fd) => Ok(fd),
            Self::Missing { mut parent, names } => {
                for name in names {
                    match crate::host::path::mkdir_at(parent.as_raw_fd(), &name, 0o700) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                    parent = open_component(parent.as_raw_fd(), &name)?;
                }
                Ok(parent)
            }
        }
    }
}

impl super::OsProvider {
    /// Replace a startup-only parent's descriptor with the completed grant.
    pub(crate) fn create_directory(&mut self, handle: u64, names: Vec<CString>) -> io::Result<()> {
        let parent = self.tables().directories.remove(&handle).unwrap();
        let directory = Directory::Missing { parent, names }.finish()?;
        self.tables().directories.insert(handle, directory);
        Ok(())
    }
}
