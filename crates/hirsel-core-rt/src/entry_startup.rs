//! Startup refusals: what stops a run before main, and their `not started: ` lines.
use super::{CRED, Grant, OsProvider, Provider, SECRET, View, bytes, io};
use hirsel_core_ids::launch::{FIRST_INHERITED_FD, INHERITED_SLOT, XDG_FORMS, xdg_slot};
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;

pub(super) fn prepare_host() -> io::Result<()> {
    // Arm the parent-death notification before acquiring store authority.
    if let Some(parent) = std::env::var_os("HIRSEL_HOST_PID") {
        let expected = parent
            .to_str()
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
            // A contained serving child has the container init as parent.
            .filter(|pid| *pid > 0)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        crate::host::sys::exit_with_parent(expected)?;
    }
    crate::host::sys::raise_fd_limit();
    Ok(())
}

pub(crate) enum StartupError {
    Io(io::Error),
    /// A directory grant that could not be opened: its path as configured,
    /// and the path it resolves to when that is relative.
    Directory(std::path::PathBuf, io::Error),
    /// Every grant main's parameters need and the run cannot give, in
    /// parameter order: the run names them all at once.
    Missing(Vec<Missing>),
    NetRules,
    UnixProbe(io::Error),
    EnvPatterns,
    EnvSecretOverlap(String),
    UnsupportedHostOpenat2(io::Error),
    Exec(String),
    /// A process argument that is not UTF-8, by its index in the process
    /// argv: the program name is 0 and private options are counted.
    NonUtf8Arg(usize),
    /// A launcher-resolved directory with no base or an invalid name: its line.
    Xdg(String),
}
/// One parameter of main that the run cannot grant, by its index.
#[derive(Clone, Copy)]
pub(crate) enum Missing {
    /// The run's configuration has no grant for it.
    Grant(usize),
    /// Its Secret grant has no readable nonempty source.
    Secret(usize),
}
impl From<io::Error> for StartupError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl StartupError {
    pub(super) fn into_io(self) -> io::Error {
        match self {
            Self::Io(error)
            | Self::Directory(_, error)
            | Self::UnsupportedHostOpenat2(error)
            | Self::UnixProbe(error) => error,
            Self::Exec(reason) | Self::Xdg(reason) => io::Error::other(reason),
            Self::NonUtf8Arg(_) => io::Error::from_raw_os_error(libc::EILSEQ),
            Self::Missing(_) | Self::NetRules | Self::EnvPatterns | Self::EnvSecretOverlap(_) => {
                io::Error::from_raw_os_error(libc::EACCES)
            }
        }
    }
}

pub(crate) unsafe fn report_startup(error: StartupError, stderr: i32, names: *const View) {
    let mut line = b"not started: ".to_vec();
    match error {
        StartupError::UnixProbe(error) => {
            line.extend_from_slice(format!("{error}\n").as_bytes());
        }
        StartupError::NetRules => {
            line.extend_from_slice(b"Net requires --grant ");
            line.extend_from_slice(hirsel_core_net::RULE_SYNTAX.as_bytes());
            line.push(b'\n');
        }
        StartupError::EnvPatterns => {
            line.extend_from_slice(hirsel_core_net::EnvPatterns::SYNTAX.as_bytes());
            line.push(b'\n');
        }
        StartupError::EnvSecretOverlap(name) => {
            line.extend_from_slice(
                format!("Env grant covers Secret source variable {name:?}\n").as_bytes(),
            );
        }
        StartupError::Missing(missing) => {
            // One line per missing grant, each with the `not started: ` prefix.
            line.clear();
            for missing in missing {
                let (index, reason): (_, &[u8]) = match missing {
                    Missing::Grant(index) => (index, b"is not in the run's configuration"),
                    Missing::Secret(index) => (index, b"[secret] has no readable nonempty source"),
                };
                line.extend_from_slice(b"not started: grant `");
                // SAFETY: emitter supplies one valid UTF-8 name per main parameter.
                line.extend_from_slice(unsafe { bytes(*names.add(index)) });
                line.extend_from_slice(b"` ");
                line.extend_from_slice(reason);
                line.push(b'\n');
            }
        }
        StartupError::UnsupportedHostOpenat2(_) => {
            line.extend_from_slice(
                b"Dir requires openat2 (Linux 5.6 or later, permitted by the sandbox)\n",
            );
        }
        StartupError::Exec(reason) | StartupError::Xdg(reason) => {
            line.extend_from_slice(reason.as_bytes());
            line.push(b'\n');
        }
        StartupError::NonUtf8Arg(n) => {
            line.extend_from_slice(format!("argument {n} is not valid UTF-8\n").as_bytes());
        }
        StartupError::Io(error) => {
            line.extend_from_slice(
                format!("host grants could not be configured: {error}\n").as_bytes(),
            );
        }
        StartupError::Directory(path, error) => {
            line.extend_from_slice(b"directory grant `");
            line.extend_from_slice(path.as_os_str().as_bytes());
            line.push(b'`');
            if path.is_relative()
                && let Ok(cwd) = std::env::current_dir()
            {
                line.extend_from_slice(b" (");
                line.extend_from_slice(cwd.join(path).as_os_str().as_bytes());
                line.push(b')');
            }
            line.extend_from_slice(format!(": {error}\n").as_bytes());
        }
    }
    // SAFETY: the configured diagnostic fd and line live through this write.
    unsafe { crate::os::diagnostic(stderr, line.as_ptr(), line.len()) };
}
/// Own the descriptor a launch passed for an inherited slot, and keep it from
/// the run's children. A slot the launch did not pass is EBADF.
pub(crate) fn take_inherited(fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: fcntl only marks the descriptor; ownership is taken once it is known open.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the launch transferred this slot's descriptor to the run.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
/// A directory grant at startup: open, or a launcher-resolved directory
/// whose path is checked and which is created and opened only after every
/// other grant is (launch.md, Launcher-resolved directories).
pub(crate) enum DirectoryGrant {
    Open(u64),
    Resolved(std::path::PathBuf),
}

/// Open the directory grant `index`, configured as `slot`: a path,
/// [`INHERITED_SLOT`] for the directory the launch passed at its descriptor,
/// or a launcher-resolved directory, which is only resolved and checked here.
pub(crate) fn grant_directory(
    os: &mut OsProvider,
    slot: &[u8],
    index: usize,
) -> Result<DirectoryGrant, StartupError> {
    if slot == INHERITED_SLOT.as_bytes() {
        let fd = FIRST_INHERITED_FD + index as i32;
        return take_inherited(fd)
            .and_then(|dir| os.adopt(dir))
            .map(DirectoryGrant::Open)
            .map_err(|error| StartupError::Directory(format!("/dev/fd/{fd}").into(), error));
    }
    if let Some(xdg) = xdg_slot(slot) {
        let xdg = xdg.map_err(|()| {
            StartupError::Xdg("a launcher-resolved directory grant names no known form".into())
        })?;
        let (_, variable, default) = XDG_FORMS[xdg.form];
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(std::path::PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let base = absolute(variable)
            .or_else(|| absolute("HOME").map(|home| home.join(default)))
            .ok_or_else(|| {
                StartupError::Xdg(format!(
                    "directory grant `{xdg}` needs ${variable} or $HOME set to an absolute path"
                ))
            })?;
        let path = base.join(xdg.app);
        check_resolved(&path).map_err(|error| StartupError::Directory(path.clone(), error))?;
        return Ok(DirectoryGrant::Resolved(path));
    }
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(slot));
    os.grant(path)
        .map(DirectoryGrant::Open)
        .map_err(|error| StartupError::Directory(path.to_owned(), error))
}

/// Each existing component of a resolved directory, symlinks followed, is a
/// directory; a dangling symlink is refused, so nothing is created through it.
fn check_resolved(path: &std::path::Path) -> io::Result<()> {
    for prefix in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match std::fs::symlink_metadata(prefix) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            Ok(_) if !std::fs::metadata(prefix)?.is_dir() => {
                return Err(io::Error::from_raw_os_error(libc::ENOTDIR));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Create a resolved directory's missing components, mode 0700 (an existing
/// one is success), and open it. The last step before main.
pub(crate) fn create_resolved(
    os: &mut OsProvider,
    path: &std::path::Path,
) -> Result<u64, StartupError> {
    let refused = |error| StartupError::Directory(path.to_owned(), error);
    for prefix in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let name = std::ffi::CString::new(prefix.as_os_str().as_bytes())
            .map_err(|_| refused(io::Error::from_raw_os_error(libc::EINVAL)))?;
        // SAFETY: the name is a live NUL-terminated path.
        if unsafe { libc::mkdirat(libc::AT_FDCWD, name.as_ptr(), 0o700) } != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::EEXIST) {
                return Err(refused(error));
            }
        }
    }
    os.grant(path).map_err(refused)
}

impl super::OsProcess {
    /// Bind parameters and report every missing grant in declaration order.
    pub(super) fn bind_parameters(
        &mut self,
        requirements: &[super::Requirement],
        unread: Vec<usize>,
        describe_mode: bool,
    ) -> Result<(), StartupError> {
        let mut unread = unread.into_iter().peekable();
        let mut missing = Vec::new();
        for (n, requirement) in requirements.iter().enumerate() {
            if unread.next_if_eq(&n).is_some() {
                missing.push(if requirement.kind == SECRET {
                    Missing::Secret(n)
                } else {
                    Missing::Grant(n)
                });
                continue;
            }
            // SAFETY: the process owns the live capability table in its config.
            match unsafe {
                super::hirsel_core_entry_grant(&self.config, requirement.kind, requirement.index)
            } {
                // A previous unread record can shift a later Cred or Secret's ordinal.
                0 if !describe_mode && matches!(requirement.kind, SECRET | CRED) => {}
                0 => missing.push(Missing::Grant(n)),
                handle => self.grants.push(handle),
            }
        }
        if !missing.is_empty() {
            return Err(StartupError::Missing(missing));
        }
        Ok(())
    }
}

/// The launcher pins the records, including the extent of every view, until
/// startup returns. An absent table or record is a missing grant.
pub(super) unsafe fn bind_record<T>(
    bind: Option<BindRecord<T>>,
    records: *const [View; 3],
    len: usize,
    index: usize,
    bindings: &mut Bindings<T>,
) -> bool {
    let Some(bind) = bind.filter(|_| index < len) else {
        return false;
    };
    // SAFETY: the matching bounds check covers this pinned linker record.
    let parts = unsafe { (*records.add(index)).map(|view| bytes(view)) };
    bind(bindings, parts, index as u64)
}

/// The loader owns the binding's storage. Handles are published after all
/// bindings have been read, so their addresses stay valid until run close.
pub(crate) struct Bindings<T>(Option<crate::installed::Installed<Vec<T>>>);

impl<T> Bindings<T> {
    pub(crate) fn add(&mut self, value: Option<T>) -> bool {
        let Some(value) = value else {
            return false;
        };
        self.0
            .get_or_insert_with(|| crate::installed::Installed::new(Vec::new()))
            .push(value);
        true
    }

    pub(super) fn publish(&self, metadata: &mut Vec<Grant>, kind: u8, provider: *const Provider) {
        let Some(values) = &self.0 else {
            return;
        };
        metadata.reserve(values.len());
        for grant in values.iter() {
            metadata.push(Grant {
                kind,
                provider,
                handle: std::ptr::from_ref(grant) as u64,
                terminal: false,
            });
        }
    }
}

pub(crate) type BindRecord<T> = fn(&mut Bindings<T>, [&[u8]; 3], u64) -> bool;

impl<T> Default for Bindings<T> {
    fn default() -> Self {
        Self(None)
    }
}
