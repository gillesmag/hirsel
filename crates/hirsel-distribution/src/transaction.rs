//! The prefix writer lock and the named points where tests stop a writer.
use crate::{
    Code, Failure, Result,
    fsx::{self, fs},
    install::{STATE, display_path, forbidden_prefix, unknown},
};
use rustix::{
    fd::OwnedFd,
    fs::{FlockOperation, Mode, OFlags, flock, openat},
    io::Errno,
};
use std::{
    ffi::OsStr,
    io,
    path::{Component, Path, PathBuf},
};

/// A named point in generation publication. Tests stop or fail the writer here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barrier {
    Extract,
    Publish,
    Commit,
}

impl Barrier {
    pub const ALL: [Self; 3] = [Self::Extract, Self::Publish, Self::Commit];

    pub fn name(self) -> &'static str {
        match self {
            Self::Extract => "extract",
            Self::Publish => "publish",
            Self::Commit => "commit",
        }
    }
}

/// Observation points of one writer. `before` failing stands for the
/// step's own operation failing with that error.
pub trait Hooks {
    fn before(&self, _barrier: Barrier) -> io::Result<()> {
        Ok(())
    }
    fn after(&self, _barrier: Barrier) {}
}

impl Hooks for () {}

/// An exclusively locked installation prefix.
pub struct Locked {
    prefix: PathBuf,
    dir: OwnedFd,
    state: OwnedFd,
    _lock: OwnedFd,
}

impl Locked {
    /// Open and lock `prefix`. `create` admits an absent or empty prefix for
    /// a fresh install; otherwise an absent prefix returns `None`.
    pub fn open(prefix: &Path, create: bool) -> Result<Option<Self>> {
        let (prefix, parent) = physical(prefix)?;
        let name = prefix
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| Failure::input("prefix", "install prefix must be UTF-8"))?;
        let dir = match fsx::owned_dir(&parent, name, create.then_some(0o755))? {
            Some(dir) => dir,
            None => return Ok(None),
        };
        let state = match fsx::owned_dir(&dir, STATE, None)? {
            Some(state) => state,
            None if !fsx::entries(&dir)?.is_empty() => {
                return Err(unusable(
                    &prefix,
                    "is not empty and has no Hirsel installer records",
                ));
            }
            None if !create => return Ok(None),
            None => fsx::owned_dir(&dir, STATE, Some(0o700))?.expect("created state"),
        };
        let lock = Self::lock_state(&state, &prefix)?;
        Ok(Some(Self {
            prefix,
            dir,
            state,
            _lock: lock,
        }))
    }

    fn lock_state(state: &OwnedFd, prefix: &Path) -> Result<OwnedFd> {
        let flags =
            OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::CREATE;
        let lock = openat(state, "lock", flags, Mode::from_raw_mode(0o600))
            .map_err(fs("open install lock"))?;
        fsx::check_owned(&lock, "installer lock")?;
        let stat = rustix::fs::fstat(&lock).map_err(fs("inspect install lock"))?;
        if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::RegularFile
            || stat.st_nlink != 1
        {
            return Err(unknown(
                prefix,
                "installer lock is not a regular private file".into(),
            ));
        }
        match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(lock),
            Err(Errno::WOULDBLOCK) => Err(Failure::new(
                Code::Busy,
                format!("another installer is changing {}", display_path(prefix)),
            )),
            Err(error) => Err(Failure::filesystem("lock install prefix", error.into())),
        }
    }

    pub(crate) fn state(&self) -> &OwnedFd {
        &self.state
    }

    pub(crate) fn dir(&self) -> &OwnedFd {
        &self.dir
    }

    pub fn prefix(&self) -> &Path {
        &self.prefix
    }
}

/// Refuse a prefix the installer cannot use and name the command that
/// installs beside it instead.
pub(crate) fn unusable(prefix: &Path, detail: &str) -> Failure {
    let beside = prefix.with_file_name(format!(
        "{}-hirsel",
        prefix.file_name().and_then(OsStr::to_str).unwrap_or("new")
    ));
    Failure {
        next: vec![crate::install::install_command(&beside)],
        ..Failure::new(
            Code::UnownedPrefix,
            format!("{} {detail}", display_path(prefix)),
        )
    }
}

/// Resolve the trusted parent once and bind the physical prefix below it.
pub(crate) fn physical(prefix: &Path) -> Result<(PathBuf, OwnedFd)> {
    let invalid = |detail: &str| Failure::input("prefix", detail.to_owned());
    if !prefix.is_absolute()
        || prefix
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid(
            "install prefix must be an absolute path without . or ..",
        ));
    }
    let name = prefix
        .file_name()
        .ok_or_else(|| invalid("install prefix has no name"))?;
    let parent = prefix
        .parent()
        .ok_or_else(|| invalid("install prefix has no parent"))?
        .canonicalize()
        .map_err(|error| Failure::filesystem("resolve install prefix parent", error))?;
    let physical = parent.join(name);
    if forbidden_prefix(&physical) {
        return Err(invalid(
            "install prefix is reserved, contains a colon or control byte, or is HOME",
        ));
    }
    let fd = rustix::fs::open(&parent, fsx::DIR, Mode::empty())
        .map_err(fs("open install prefix parent"))?;
    Ok((physical, fd))
}
