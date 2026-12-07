//! Starting a launcher child on Darwin: `posix_spawn`, never `fork`
//! (launch.md, "macOS"). The spawn closes every descriptor that no slot names,
//! starts a new session, defaults every signal and clears the mask; the
//! working directory is an `fchdir` action. Darwin executes by path only, so
//! a verified image is executed from a private clone of exactly that file,
//! which the child also receives as its image slot.
use std::ffi::{CString, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::launcher::spawn::{IMAGE_FD, Prepared, pointers};
use hirsel_core_net::darwin_spawn::{self, Actions, Attributes};

#[cfg(test)]
pub(crate) const PENDING_EXEC: bool = false;

/// A started child, pinned by its PID until it is reaped: the launcher is its
/// parent and reaps it only through `wait_pid`.
pub(crate) struct Spawned {
    pid: libc::pid_t,
    /// The private directory holding the clone the child executes. It lives
    /// as long as the child, whose image check reads the running image's path.
    _image: Option<PrivateImage>,
}

impl Spawned {
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.pid
    }

    /// Send `signal` to the child; a kill reaches its whole process group,
    /// which its new session made. A child that has exited is not an error.
    pub(crate) fn signal(&self, signal: i32) -> io::Result<()> {
        let target = if signal == libc::SIGKILL {
            -self.pid
        } else {
            self.pid
        };
        // SAFETY: the child is unreaped, so its PID and group are still ours.
        if unsafe { libc::kill(target, signal) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Whether the child has exited, without waiting or reaping it.
    pub(crate) fn exited(&self) -> bool {
        // SAFETY: an all-zero siginfo is a valid output record.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: waitid writes one record and WNOWAIT leaves the child unreaped.
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                self.pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        rc == 0 && info.si_pid == self.pid
    }

    /// The child's exit source for a readiness set: `EVFILT_PROC` on its PID,
    /// a one-shot registration nothing removes.
    pub(crate) fn exit_source(&self) -> (hirsel_rt_reactor::ready::Child<'_>, Option<RawFd>) {
        (hirsel_rt_reactor::ready::Child::new(self.pid), None)
    }
}

/// A 0700 directory holding one executable clone, removed with it.
struct PrivateImage {
    directory: PathBuf,
    path: PathBuf,
}

impl PrivateImage {
    /// Clone `image` (an APFS clone where the volume allows, else a copy) into a new
    /// private directory, and open the clone for the child's image slot.
    fn of(image: RawFd) -> io::Result<(Self, File)> {
        let mut template = std::env::temp_dir()
            .join("hirsel-image-XXXXXX")
            .into_os_string()
            .into_vec();
        template.push(0);
        // SAFETY: the template is NUL-terminated and writable.
        if unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null() {
            return Err(io::Error::last_os_error());
        }
        template.pop();
        let directory = PathBuf::from(OsString::from_vec(template));
        let private = Self {
            path: directory.join("image"),
            directory,
        };
        let parent = File::open(&private.directory)?;
        // SAFETY: both descriptors and the name are live for the call.
        let cloned =
            unsafe { libc::fclonefileat(image, parent.as_raw_fd(), c"image".as_ptr(), 0) } == 0;
        if !cloned {
            // SAFETY: dup returns a fresh descriptor or fails.
            let duplicate = unsafe { libc::dup(image) };
            if duplicate < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the duplicate is owned here and read from its start.
            let mut source = unsafe { File::from_raw_fd(duplicate) };
            std::io::Seek::rewind(&mut source)?;
            let mut copy = File::create_new(&private.path)?;
            io::copy(&mut source, &mut copy)?;
        }
        std::fs::set_permissions(
            &private.path,
            std::os::unix::fs::PermissionsExt::from_mode(0o500),
        )?;
        let file = File::open(&private.path)?;
        Ok((private, file))
    }
}

impl Drop for PrivateImage {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.directory);
    }
}

/// Result of polling a pending child's exec acknowledgement (Linux only; Darwin
/// completes synchronously inside `posix_spawn`).
pub(crate) enum ExecPoll {
    Pending,
    Ready(Spawned),
    Failed(io::Error),
}

/// Outcome of beginning a child spawn.
pub(crate) enum StartOutcome {
    Started(Spawned),
    #[allow(dead_code)]
    Pending(PendingSpawn),
}

/// Uninhabited on Darwin because `posix_spawn` reports exec errors synchronously.
pub(crate) struct PendingSpawn(std::convert::Infallible);

impl PendingSpawn {
    pub(crate) fn error_fd(&self) -> RawFd {
        match self.0 {}
    }

    pub(crate) fn exit_source(&self) -> (hirsel_rt_reactor::ready::Child<'_>, Option<RawFd>) {
        match self.0 {}
    }

    pub(crate) fn signal(&self, _: i32) -> io::Result<()> {
        match self.0 {}
    }

    pub(crate) fn poll_exec(&mut self) -> ExecPoll {
        match self.0 {}
    }

    pub(crate) fn reap_until(&mut self, _deadline: std::time::Instant) -> io::Result<()> {
        match self.0 {}
    }

    pub(crate) fn leave_for_recovery(self) {
        match self.0 {}
    }

    pub(crate) fn kill_and_reap(self) {
        match self.0 {}
    }
}

/// Open `path` as a working directory for [`begin`].
pub(crate) fn open_cwd(path: &Path) -> io::Result<OwnedFd> {
    Ok(hirsel_pkg::package_files::open_directory(path)?.into())
}

pub(crate) fn begin(
    prepared: &Prepared,
    cwd: BorrowedFd<'_>,
    cgroup: Option<&File>,
    serving: bool,
) -> io::Result<StartOutcome> {
    start(prepared, cwd, cgroup, serving).map(StartOutcome::Started)
}

pub(crate) fn start(
    prepared: &Prepared,
    cwd: BorrowedFd<'_>,
    cgroup: Option<&File>,
    serving: bool,
) -> io::Result<Spawned> {
    if cgroup.is_some() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let image = prepared.layout.image().map(PrivateImage::of).transpose()?;
    let program = match &image {
        Some((private, _)) => CString::new(private.path.as_os_str().as_bytes())?,
        None => prepared.program.clone(),
    };
    let argv = pointers(&prepared.argv);
    // The child's PID does not exist until the spawn returns, so a serving
    // child's activation names its parent, the launcher (net.md, "Inherited listener").
    let activation = serving
        .then(|| CString::new(format!("LISTEN_PID={}", std::process::id())))
        .transpose()?;
    let mut envp = pointers(&prepared.env);
    if let Some(activation) = &activation {
        envp.insert(envp.len() - 1, activation.as_ptr());
    }
    let mut actions = Actions::new()?;
    // Change directory and install the clone before any target can overwrite their sources.
    actions.add_fchdir(cwd.as_raw_fd())?;
    if let Some((_, file)) = &image {
        actions.add_dup2(file.as_raw_fd(), IMAGE_FD)?;
    }
    for (source, target) in prepared.layout.mappings() {
        if image.is_some() && target == IMAGE_FD {
            continue;
        }
        actions.add_dup2(source, target)?;
    }
    let attributes = Attributes::new(false)?;
    // SAFETY: the program, argv and envp are NUL-terminated and pinned through
    // the call; the referenced descriptors stay live through the spawn.
    let pid = unsafe { darwin_spawn::spawn(&program, &actions, &attributes, &argv, &envp) }?;
    Ok(Spawned {
        pid,
        _image: image.map(|(private, _)| private),
    })
}

fn lower_rlimit(resource: libc::c_int, soft: u64, hard: u64) -> io::Result<()> {
    let mut current = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit writes one initialized record.
    if unsafe { libc::getrlimit(resource, &mut current) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let next = libc::rlimit {
        rlim_cur: soft.min(current.rlim_cur),
        rlim_max: hard.min(current.rlim_max),
    };
    // SAFETY: setrlimit reads one initialized record.
    if unsafe { libc::setrlimit(resource, &next) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Apply kernel bounds to a Source publish child between `fork` and `exec`:
/// `RLIMIT_CPU` (soft = `cpu_seconds`, hard = `cpu_seconds + 1`) and zero core dumps.
pub(crate) fn confine_publish_child(cpu_seconds: u64) -> io::Result<()> {
    lower_rlimit(libc::RLIMIT_CPU, cpu_seconds, cpu_seconds.saturating_add(1))?;
    lower_rlimit(libc::RLIMIT_CORE, 0, 0)
}

/// Whether child `pid` has exited, without reaping it.
pub(crate) fn child_exited(pid: libc::pid_t) -> io::Result<bool> {
    // SAFETY: an all-zero siginfo is valid output storage for waitid.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: waitid inspects our own child without reaping it.
    let rc = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if rc == 0 {
        Ok(info.si_pid != 0)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Open the directory `leaf` beneath `dir`, refusing any link on the way.
pub(crate) fn open_beneath(
    dir: BorrowedFd<'_>,
    leaf: impl AsRef<std::ffi::OsStr>,
) -> io::Result<OwnedFd> {
    let name = CString::new(leaf.as_ref().as_bytes()).map_err(io::Error::other)?;
    // SAFETY: `dir` is an open descriptor and `name` a NUL-terminated string.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW_ANY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a new descriptor this call owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
