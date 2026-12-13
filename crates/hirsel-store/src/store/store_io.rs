use std::error::Error;
use std::ffi::CString;
use std::fmt;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub(super) fn failed(root: &Path, path: &Path, error: io::Error) -> io::Error {
    if error.get_ref().is_some() {
        return error;
    }
    let space = (error.kind() == io::ErrorKind::StorageFull)
        .then(|| space(path))
        .flatten();
    on(root, path, error, space)
}

pub(super) fn on(root: &Path, path: &Path, error: io::Error, space: Option<Space>) -> io::Error {
    let full = space.map(exhausted);
    io::Error::new(
        error.kind(),
        PathError {
            path: path.to_owned(),
            root: root.to_owned(),
            full,
            source: error,
        },
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Exhausted {
    Inodes { inodes: u64, free_bytes: u64 },
    Blocks { free_inodes: u64 },
    Both,
    Neither { free_bytes: u64, free_inodes: u64 },
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Space {
    pub(super) fragment: u64,
    pub(super) blocks_free: u64,
    pub(super) inodes: u64,
    pub(super) inodes_free: u64,
}

/// btrfs reports `f_files == 0` (no inode table), so only nonzero `f_files` with none free is inode exhaustion.
pub(super) fn exhausted(space: Space) -> Exhausted {
    let free_bytes = space.blocks_free.saturating_mul(space.fragment);
    let no_inodes = space.inodes > 0 && space.inodes_free == 0;
    match (space.blocks_free == 0, no_inodes) {
        (true, true) => Exhausted::Both,
        (true, false) => Exhausted::Blocks {
            free_inodes: space.inodes_free,
        },
        (false, true) => Exhausted::Inodes {
            inodes: space.inodes,
            free_bytes,
        },
        (false, false) => Exhausted::Neither {
            free_bytes,
            free_inodes: space.inodes_free,
        },
    }
}

fn space(path: &Path) -> Option<Space> {
    path.ancestors().find_map(|at| {
        let at = CString::new(at.as_os_str().as_bytes()).ok()?;
        // SAFETY: an all-zero `statvfs` is a valid value of the plain C struct.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `at` is NUL-terminated and `stat` is writable for the call.
        (unsafe { libc::statvfs(at.as_ptr(), &mut stat) } == 0).then(|| Space {
            fragment: u64::from(stat.f_frsize),
            blocks_free: u64::from(stat.f_bavail),
            inodes: u64::from(stat.f_files),
            inodes_free: u64::from(stat.f_favail),
        })
    })
}

#[derive(Debug)]
pub(super) struct PathError {
    path: PathBuf,
    root: PathBuf,
    full: Option<Exhausted>,
    source: io::Error,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.display();
        let Some(full) = self.full else {
            return write!(f, "{path}: {}", self.source);
        };
        write!(f, "{path}: no space left on device: ")?;
        match full {
            Exhausted::Inodes { inodes, free_bytes } => write!(
                f,
                "its filesystem has no free inodes (0 of {inodes}), though {} of disk space is free",
                Bytes(free_bytes)
            )?,
            Exhausted::Blocks { free_inodes: 0 } => {
                write!(f, "its filesystem has no free disk space")?
            }
            Exhausted::Blocks { free_inodes } => write!(
                f,
                "its filesystem has no free disk space ({free_inodes} inodes are free)"
            )?,
            Exhausted::Both => write!(
                f,
                "its filesystem has no free disk space and no free inodes"
            )?,
            Exhausted::Neither {
                free_bytes,
                free_inodes,
            } => write!(
                f,
                "its filesystem reports {} of disk space and {free_inodes} inodes free, so a quota or reserve refused the write",
                Bytes(free_bytes)
            )?,
        }
        match hirsel_config_schema::user_config::CacheRoot::get() {
            Ok(cache) if cache.contains(&self.root) => write!(
                f,
                ". Hirsel's user cache is {cache}; run `hirsel cache gc` or `hirsel cache clean`, or set XDG_CACHE_HOME to a directory on another filesystem",
            ),
            _ => write!(
                f,
                ". The store directory is {}; remove files there or place the store on another filesystem",
                self.root.display()
            ),
        }
    }
}

impl Error for PathError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

struct Bytes(u64);

impl fmt::Display for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
        if self.0 < 1024 {
            return write!(f, "{} B", self.0);
        }
        let (mut tenths, mut unit) = (u128::from(self.0) * 10 / 1024, 0);
        while tenths >= 10 * 1024 && unit + 1 < UNITS.len() {
            tenths /= 1024;
            unit += 1;
        }
        write!(f, "{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
    }
}
