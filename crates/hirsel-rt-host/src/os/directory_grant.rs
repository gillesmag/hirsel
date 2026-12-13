//! Resolve a launch directory and retain the authority needed to create it later.
use std::{
    ffi::{CStr, CString},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path},
};

pub enum Directory {
    Open(OwnedFd),
    Missing {
        parent: OwnedFd,
        names: Vec<CString>,
    },
}

pub fn open(path: &Path) -> io::Result<OwnedFd> {
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(path)
        .map(Into::into)
}

/// Open `path` with `base` as the directory a relative path starts from.
/// Without a base that is the process's working directory.
pub(crate) fn open_in(base: Option<BorrowedFd<'_>>, path: &Path) -> io::Result<OwnedFd> {
    open_directory_at(base, path, libc::O_RDONLY | libc::O_DIRECTORY)
}

pub(crate) fn open_directory_at(
    base: Option<BorrowedFd<'_>>,
    path: &Path,
    flags: i32,
) -> io::Result<OwnedFd> {
    let dir = base.map_or(libc::AT_FDCWD, |fd| fd.as_raw_fd());
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the caller holds the base and the path through openat.
    let fd = unsafe { libc::openat(dir, path.as_ptr(), flags | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The installation root of the running image: the directory that holds the image file this
/// process runs (a linked executable, or a development slab's script), as the kernel or the
/// slab host recorded it. Never argv, the environment or the working directory. The root
/// must still hold that same file under its name, so a bundle moved or replaced after the
/// start refuses rather than resolving elsewhere.
pub(crate) fn installation_root() -> io::Result<(std::path::PathBuf, OwnedFd)> {
    let (image, held) = match hirsel_rt_kernel::running_image::slab() {
        Some((path, dev, ino)) => (path.to_owned(), Some((dev, ino))),
        None => crate::host::running_image()?,
    };
    let (Some(root), Some(name)) = (image.parent(), image.file_name()) else {
        return Err(io::Error::from_raw_os_error(libc::ENOENT));
    };
    let fd = open(root)?;
    if let Some((dev, ino)) = held {
        let name = CString::new(name.as_bytes())?;
        let mut found = std::mem::MaybeUninit::<libc::stat>::zeroed();
        // SAFETY: fstatat writes one `struct stat`; the root and name are live for the call.
        let status = unsafe {
            libc::fstatat(
                fd.as_raw_fd(),
                name.as_ptr(),
                found.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        // SAFETY: on success fstatat initialized `found`.
        let found = (status == 0).then(|| unsafe { found.assume_init() });
        if !found.is_some_and(|found| found.st_dev as u64 == dev && found.st_ino as u64 == ino) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the running image no longer lies in its installation",
            ));
        }
    }
    Ok((root.to_owned(), fd))
}

/// Open the read-only grant `InstalledDir(path)` beneath `root`, following no symbolic link
/// and never leaving the root. `path` is `.` or a checked root-relative path.
pub(crate) fn open_installed(root: BorrowedFd<'_>, path: &str) -> io::Result<OwnedFd> {
    if hirsel_core_ids::launch::installed_path_problem(path).is_some() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let path = CString::new(path)?;
    hirsel_core_net::unix::open_beneath(root, &path, libc::O_RDONLY | libc::O_DIRECTORY)
}

/// Open the regular file `path` beneath the installation root `root`, following no symbolic
/// link and never leaving the root. `path` is a checked root-relative path.
pub(crate) fn open_installed_file(root: BorrowedFd<'_>, path: &str) -> io::Result<OwnedFd> {
    if path == "." || hirsel_core_ids::launch::installed_path_problem(path).is_some() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let path = CString::new(path)?;
    hirsel_core_net::unix::open_beneath(root, &path, libc::O_RDONLY)
}

/// Open the read-only grant `path`. A relative path whose first component the staged asset
/// tree `assets` holds opens in that tree and only there, so a grant at, under or above a
/// staged root reads the generation its start was given and never a workdir directory a
/// release dropped or a sibling of a staged root; any other path opens in `base` as
/// [`open_in`]. With a tree, a relative path naming `..` is refused: it could leave the
/// tree for the workdir. An absolute path never consults the tree.
// Hirsel gap: only read-only grants naming a path consult the tree, so a staged root reached
// through `Dir(".")` or a writable grant is not served, and a read-only grant above a staged
// root sees only the tree's contents there, not the workdir's.
pub fn open_read_only(
    base: Option<BorrowedFd<'_>>,
    assets: Option<BorrowedFd<'_>>,
    path: &Path,
) -> io::Result<OwnedFd> {
    if let Some(tree) = assets
        && let Some(staged) = open_staged(tree, path)?
    {
        return Ok(staged);
    }
    open_in(base, path)
}

/// Why the read-only grant `path` failed when the staged asset tree `assets` owns it: the
/// generation that tree belongs to and the staged root the path is under, or the `..` it
/// names. `None` when the path opens in the workdir.
pub fn staged_owner(assets: Option<BorrowedFd<'_>>, path: &Path) -> Option<String> {
    let tree = assets?;
    let names = match staged_names(path) {
        Ok(names) => names?,
        Err(_) => {
            return Some(
                "a start handed staged assets refuses a relative grant naming `..`".to_owned(),
            );
        }
    };
    drop(open_component(tree.as_raw_fd(), &names[0]).ok()?);
    let generation =
        crate::host::path::canonicalize(Path::new(&format!("/dev/fd/{}", tree.as_raw_fd())))
            .ok()
            .and_then(|tree| Some(tree.parent()?.file_name()?.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "?".to_owned());
    Some(format!(
        "staged asset generation {generation} holds the root `{}` but not this path",
        names[0].to_string_lossy()
    ))
}

/// The components of a relative grant path; `None` for an absolute path or `.`, which
/// never consult the tree, and `EINVAL` for a path naming `..`.
fn staged_names(path: &Path) -> io::Result<Option<Vec<CString>>> {
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => names.push(CString::new(name.as_bytes())?),
            Component::CurDir => {}
            Component::ParentDir => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
            Component::RootDir | Component::Prefix(_) => return Ok(None),
        }
    }
    Ok((!names.is_empty()).then_some(names))
}

/// `path` walked one component at a time beneath `tree`, following no link; `None` when
/// the path is absolute or `.` or the tree does not hold its first component. Once that
/// component resolves, the tree owns the path: a later missing component is an error.
fn open_staged(tree: BorrowedFd<'_>, path: &Path) -> io::Result<Option<OwnedFd>> {
    let Some(names) = staged_names(path)? else {
        return Ok(None);
    };
    let mut dir = tree.try_clone_to_owned()?;
    for (depth, name) in names.iter().enumerate() {
        match open_component(dir.as_raw_fd(), name) {
            Ok(next) => dir = next,
            Err(error) if depth == 0 && error.kind() == io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(Some(dir))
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
    pub fn prepare(path: &Path) -> io::Result<Self> {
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

        let parent = match base {
            Some(base) if !path.is_absolute() => base.try_clone_to_owned()?,
            _ => open(Path::new(if path.is_absolute() { "/" } else { "." }))?,
        };
        Self::walk(parent, path)
    }

    pub(crate) fn prepare_beneath(parent: BorrowedFd<'_>, path: &Path) -> io::Result<Self> {
        if path.is_absolute() {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Self::walk(parent.try_clone_to_owned()?, path)
    }

    fn walk(mut parent: OwnedFd, path: &Path) -> io::Result<Self> {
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

    pub fn finish(self) -> io::Result<OwnedFd> {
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

/// Walk `(st_dev, st_ino)` parent chain from an opened directory fd to filesystem root.
/// Uses only `fstat` and search handles opened relative to the current descriptor so
/// symlinks, bind mounts, and relative hops resolve strictly through kernel descriptors.
pub fn ancestor_identities(dir_fd: i32) -> io::Result<Vec<(u64, u64)>> {
    let mut chain = Vec::new();
    let first = fstat_dev_ino(dir_fd)?;
    chain.push(first);
    let mut current_fd = dir_fd;
    let mut owned: Option<OwnedFd> = None;
    let dotdot = c"..";
    for _ in 0..4096 {
        // SAFETY: `current_fd` is an open directory fd and `dotdot` is NUL-terminated.
        let parent = unsafe {
            libc::openat(
                current_fd,
                dotdot.as_ptr(),
                crate::host::path::DIRECTORY_HANDLE | libc::O_CLOEXEC,
            )
        };
        if parent < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `openat` returned a fresh descriptor.
        let parent_fd = unsafe { OwnedFd::from_raw_fd(parent) };
        let id = fstat_dev_ino(parent_fd.as_raw_fd())?;
        if Some(&id) == chain.last() {
            return Ok(chain);
        }
        chain.push(id);
        current_fd = parent_fd.as_raw_fd();
        owned = Some(parent_fd);
    }
    drop(owned);
    Err(io::Error::other(
        "directory ancestry exceeds the lookup limit",
    ))
}

fn fstat_dev_ino(fd: i32) -> io::Result<(u64, u64)> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: `fd` is an open descriptor and `st` is writable.
    if unsafe { libc::fstat(fd, st.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded and initialized `st`.
    let st = unsafe { st.assume_init() };
    Ok((st.st_dev as u64, st.st_ino as u64))
}

/// Pin the source once and establish its directory ancestry from that descriptor.
pub fn pin_secret_file(path: &Path) -> io::Result<(File, Vec<(u64, u64)>)> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    // A second hard link would have an unobserved ancestor.
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::other(
            "Secret source must be a singly linked regular file",
        ));
    }
    let path = crate::host::path::file_path(&file)?;
    let parent = open(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let name = CString::new(
        path.file_name()
            .ok_or(io::ErrorKind::InvalidInput)?
            .as_bytes(),
    )?;
    let mut st = std::mem::MaybeUninit::uninit();
    // SAFETY: parent is pinned, name is terminated and st is writable.
    if unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatat succeeded. A concurrent rename/replacement fails closed.
    let st = unsafe { st.assume_init() };
    if st.st_nlink != 1 || (st.st_dev as u64, st.st_ino as u64) != (meta.dev(), meta.ino()) {
        return Err(io::Error::other("Secret source identity changed"));
    }
    let mut chain = ancestor_identities(parent.as_raw_fd())?;
    chain.push((meta.dev(), meta.ino()));
    Ok((file, chain))
}

/// The identities of a Secret's source file and of every directory above it,
/// or `None` when the file cannot be resolved (its binding then refuses it).
/// A Dir grant whose root is in this chain exposes the Secret's bytes (TLS-5).
pub fn secret_source_chain(path: &Path) -> Option<Vec<(u64, u64)>> {
    secret_source_chain_in(None, path)
}

pub(crate) fn secret_source_chain_in(
    base: Option<BorrowedFd<'_>>,
    path: &Path,
) -> Option<Vec<(u64, u64)>> {
    let file = if let Some(base) = base.filter(|_| path.is_relative()) {
        let opened = open_directory_at(Some(base), path, libc::O_RDONLY | libc::O_NONBLOCK).ok()?;
        crate::host::path::canonicalize(Path::new(&format!("/dev/fd/{}", opened.as_raw_fd())))
            .ok()?
    } else {
        crate::host::path::canonicalize(path).ok()?
    };
    let parent = open(file.parent()?).ok()?;
    let source = std::fs::metadata(&file).ok()?;
    let mut chain = vec![(source.dev(), source.ino())];
    chain.extend(ancestor_identities(parent.as_raw_fd()).ok()?);
    Some(chain)
}

/// The first Secret in `sources` whose source file is the directory `dir` or
/// lies below it, by its position.
pub fn exposed_secret(dir: RawFd, sources: &[Vec<(u64, u64)>]) -> io::Result<Option<usize>> {
    let id = fstat_dev_ino(dir)?;
    Ok(sources.iter().position(|chain| chain.contains(&id)))
}

impl super::OsProvider {
    /// Replace a startup-only parent's descriptor with the completed grant.
    pub(crate) fn create_directory(&mut self, handle: u64, names: Vec<CString>) -> io::Result<()> {
        let Some(parent) = self.tables().directories.remove(&handle) else {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        };
        let directory = Directory::Missing { parent, names }.finish()?;
        self.tables().directories.insert(handle, directory);
        Ok(())
    }
}
