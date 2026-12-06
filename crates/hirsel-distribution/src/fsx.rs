//! Descriptor-relative, no-follow filesystem steps used by the prefix writer.
use crate::{Failure, Result};
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{
        AtFlags, FileType, Mode, OFlags, RenameFlags, fstat, mkdirat, openat, readlinkat,
        renameat_with, statat, unlinkat,
    },
    io::Errno,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(crate) const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const RECORD_LIMIT: u64 = 1024 * 1024;

pub(crate) fn fs(phase: &str) -> impl Fn(Errno) -> Failure + '_ {
    move |error| Failure::filesystem(phase, error.into())
}

pub(crate) fn random_hex() -> Result<String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| Failure::filesystem("read random install identity", error))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Flush a descriptor to stable storage. macOS needs `F_FULLFSYNC` for that.
pub(crate) fn sync(fd: impl AsFd) -> std::result::Result<(), Errno> {
    #[cfg(target_vendor = "apple")]
    return rustix::fs::fcntl_fullfsync(fd);
    #[cfg(not(target_vendor = "apple"))]
    rustix::fs::fsync(fd)
}

pub(crate) fn open_dir(
    parent: &impl AsFd,
    name: impl AsRef<Path>,
) -> std::result::Result<OwnedFd, Errno> {
    openat(parent, name.as_ref(), DIR, Mode::empty())
}

/// Open or create a directory that must belong to this user and be closed to
/// group and world writes.
pub(crate) fn owned_dir(
    parent: &impl AsFd,
    name: &str,
    create: Option<u32>,
) -> Result<Option<OwnedFd>> {
    let fd = match open_dir(parent, name) {
        Ok(fd) => fd,
        Err(Errno::NOENT) if create.is_some() => {
            let mode = create.expect("checked");
            match mkdirat(parent, name, Mode::from_raw_mode(mode as _)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => {
                    return Err(Failure::filesystem(
                        "create install directory",
                        error.into(),
                    ));
                }
            }
            open_dir(parent, name).map_err(fs("open install directory"))?
        }
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::NOTDIR | Errno::LOOP) => {
            return Err(Failure::new(
                crate::Code::UnownedPrefix,
                format!("{name} is not an installer directory"),
            ));
        }
        Err(error) => return Err(Failure::filesystem("open install directory", error.into())),
    };
    check_owned(&fd, name)?;
    Ok(Some(fd))
}

pub(crate) fn check_owned(fd: &impl AsFd, name: &str) -> Result<()> {
    let stat = fstat(fd).map_err(fs("inspect install directory"))?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode as u32 & 0o022 != 0 {
        return Err(Failure::new(
            crate::Code::UnownedPrefix,
            format!("{name} has an unexpected owner or is group/world writable"),
        ));
    }
    Ok(())
}

pub(crate) fn link(dir: &impl AsFd, name: impl AsRef<Path>) -> Result<Option<PathBuf>> {
    match readlinkat(dir, name.as_ref(), Vec::new()) {
        Ok(target) => Ok(Some(PathBuf::from(OsStr::from_bytes(target.as_bytes())))),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::INVAL) => Err(Failure::new(
            crate::Code::UnownedPrefix,
            format!("{} is not an installer link", name.as_ref().display()),
        )),
        Err(error) => Err(Failure::filesystem("read installer link", error.into())),
    }
}

pub(crate) fn exists(dir: &impl AsFd, name: impl AsRef<Path>) -> Result<bool> {
    match statat(dir, name.as_ref(), AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(Failure::filesystem("inspect install entry", error.into())),
    }
}

pub(crate) fn read_record<T: DeserializeOwned>(dir: &impl AsFd, name: &str) -> Result<Option<T>> {
    let Some(file) = open_owned_file(dir, name)? else {
        return Ok(None);
    };
    let invalid = || {
        Failure::new(
            crate::Code::UnownedPrefix,
            format!("invalid install record {name}"),
        )
    };
    let stat = file
        .metadata()
        .map_err(io_failure("inspect install record"))?;
    if stat.len() > RECORD_LIMIT {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io_failure("read install record"))?;
    if bytes.len() as u64 > RECORD_LIMIT {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| invalid())
}

pub(crate) fn open_owned_file(dir: &impl AsFd, name: &str) -> Result<Option<File>> {
    let fd = match openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(Failure::filesystem("open install record", error.into())),
    };
    let stat = fstat(&fd).map_err(fs("inspect install record"))?;
    let invalid = || {
        Failure::new(
            crate::Code::UnownedPrefix,
            format!("invalid install record {name}"),
        )
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode as u32 & 0o022 != 0
    {
        return Err(invalid());
    }
    Ok(Some(File::from(fd)))
}

/// The bytes of an owned regular file, or `None` when absent.
pub(crate) fn read_bytes(dir: &impl AsFd, name: &str) -> Result<Option<Vec<u8>>> {
    let fd = match openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(Failure::filesystem("open install file", error.into())),
    };
    let mut bytes = Vec::new();
    File::from(fd)
        .take(RECORD_LIMIT)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::filesystem("read install file", error))?;
    Ok(Some(bytes))
}

/// Replace `name` by a synced temporary sibling, then sync the directory.
pub(crate) fn write_record(dir: &impl AsFd, name: &str, value: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(value).expect("install records serialize");
    bytes.push(b'\n');
    write_bytes(dir, name, &bytes, 0o600)
}

pub(crate) fn write_bytes(dir: &impl AsFd, name: &str, bytes: &[u8], mode: u32) -> Result<()> {
    write_file(dir, name, mode, |file| {
        file.write_all(bytes)
            .map_err(io_failure("write install record"))
    })
}

pub(crate) fn write_file<T>(
    dir: &impl AsFd,
    name: &str,
    mode: u32,
    write: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    let temp = format!(".{name}.{}", random_hex()?);
    let fd = openat(
        dir,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(mode as _),
    )
    .map_err(fs("create install record"))?;
    let mut file = File::from(fd);
    let written = write(&mut file).and_then(|value| {
        sync(&file).map_err(fs("sync install record"))?;
        #[expect(
            clippy::disallowed_methods,
            reason = "durable publish by hand between descriptors: the record is synced above and the directory below"
        )]
        renameat_with(dir, temp.as_str(), dir, name, RenameFlags::empty())
            .map_err(fs("publish install record"))?;
        sync(dir).map_err(fs("sync install directory"))?;
        Ok(value)
    });
    if written.is_err() {
        let _ = unlinkat(dir, temp.as_str(), AtFlags::empty());
    }
    written
}

pub(crate) fn remove(dir: &impl AsFd, name: impl AsRef<Path>) -> Result<()> {
    match unlinkat(dir, name.as_ref(), AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(error) => Err(Failure::filesystem("remove install entry", error.into())),
    }
}

pub(crate) fn remove_dir(
    dir: &impl AsFd,
    name: impl AsRef<Path>,
) -> std::result::Result<bool, Errno> {
    match unlinkat(dir, name.as_ref(), AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(true),
        Err(Errno::NOTEMPTY | Errno::EXIST) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Entries of an open directory, without `.` and `..`.
pub(crate) fn entries(dir: &impl AsFd) -> Result<Vec<(OsString, FileType)>> {
    let fd = openat(dir, ".", DIR, Mode::empty()).map_err(fs("open install directory"))?;
    let mut reader = rustix::fs::Dir::read_from(&fd).map_err(fs("list install directory"))?;
    let mut names = Vec::new();
    while let Some(entry) = reader.next() {
        let entry = entry.map_err(fs("list install directory"))?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name != "." && name != ".." {
            let kind = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW)
                .map(|stat| FileType::from_raw_mode(stat.st_mode))
                .map_err(fs("inspect install directory"))?;
            names.push((name.to_owned(), kind));
        }
    }
    names.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(names)
}

/// Remove a tree this writer created. Never follows links.
pub(crate) fn remove_tree(parent: &impl AsFd, name: &OsStr) -> Result<()> {
    let dir = match open_dir(parent, name) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(()),
        Err(Errno::NOTDIR) => return remove(parent, name),
        Err(error) => return Err(Failure::filesystem("open staged tree", error.into())),
    };
    for (entry, kind) in entries(&dir)? {
        if kind == FileType::Directory {
            remove_tree(&dir, &entry)?;
        } else {
            remove(&dir, &entry)?;
        }
    }
    remove_dir(parent, name).map_err(fs("remove staged tree"))?;
    Ok(())
}

/// Flush every file and directory of a staged tree, children first.
pub(crate) fn sync_tree(dir: &OwnedFd) -> Result<()> {
    for (entry, kind) in entries(dir)? {
        match kind {
            FileType::Directory => {
                sync_tree(&open_dir(dir, &entry).map_err(fs("open staged tree"))?)?
            }
            FileType::RegularFile => {
                let file = openat(
                    dir,
                    entry.as_os_str(),
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .map_err(fs("open staged file"))?;
                sync(&file).map_err(fs("sync staged file"))?;
            }
            _ => {}
        }
    }
    sync(dir).map_err(fs("sync staged directory"))
}

pub(crate) fn io_failure(phase: &str) -> impl Fn(io::Error) -> Failure + '_ {
    move |error| Failure::filesystem(phase, error)
}
