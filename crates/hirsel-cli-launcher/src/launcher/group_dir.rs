//! Group directories (launch.md "Group directories"). The launcher opens `STATE/groups`
//! once and derives every group's directory beneath it from the group's name; no request
//! carries a path the launcher opens, creates or deletes. The leaf is an injective encoding of
//! the name over an alphabet that a case- or normalization-insensitive file system keeps
//! distinct, so no two groups share a leaf and no leaf is `.`, `..` or holds a separator. A
//! leaf is opened without following any symbolic link: a link planted at a leaf is refused, and
//! deleting that leaf removes the link, never its target.
use crate::host::spawn::open_beneath;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The longest leaf a directory entry holds (`NAME_MAX`). A longer encoding is refused, never
/// truncated.
const NAME_MAX: usize = 255;

/// Group `name`'s existing directory beneath `state/groups`, for an offline reader (a cold
/// group's backup): the directory the launcher hands the group's children,
/// opened the same way, never one a catalog string names. A link at the leaf is refused.
pub fn open_existing(state: &Path, name: &str) -> io::Result<std::fs::File> {
    let leaf = leaf(name)?;
    let root = rustix::fs::open(
        state.join("groups"),
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(open_beneath(root.as_fd(), &leaf)?.into())
}

/// The open `STATE/groups` directory.
#[derive(Clone)]
pub(crate) struct GroupDirs {
    root: Arc<OwnedFd>,
    path: PathBuf,
}

/// The leaf of group `name`: each of `a-z`, `0-9`, `-` and `_` stands for itself, and every
/// other byte is `=` followed by its two lowercase hex digits. Since `=` always escapes, the
/// encoding is injective; since `.` and `/` always escape, no leaf is `.` or `..` or names
/// a deeper path. An empty name has no leaf.
pub fn leaf(name: &str) -> io::Result<String> {
    if name.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a group directory needs a group name",
        ));
    }
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_' {
            out.push(char::from(b));
        } else {
            out.push('=');
            out.push_str(&format!("{b:02x}"));
        }
    }
    if out.len() > NAME_MAX {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the group name {name:?} is too long for a directory name"),
        ));
    }
    Ok(out)
}

impl GroupDirs {
    /// Create and open `state/groups`.
    pub fn open(state: &Path) -> io::Result<Self> {
        let path = state.join("groups");
        std::fs::create_dir_all(&path)?;
        let root = rustix::fs::open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            root: Arc::new(root),
            path,
        })
    }

    /// Where the group's directory is, for messages only: never opened.
    pub fn path(&self, name: &str) -> io::Result<PathBuf> {
        Ok(self.path.join(leaf(name)?))
    }

    /// The group's existing directory; a link at the leaf is refused.
    pub fn existing(&self, name: &str) -> io::Result<OwnedFd> {
        open_beneath(self.root.as_fd(), leaf(name)?)
    }

    /// The directory an admission reads the group's Exec policy files beneath, opened as a
    /// start opens it but never made: `None` while the group has none, and its path for
    /// refusals. A link at the leaf is refused.
    pub(crate) fn policy_dir(&self, name: &str) -> Result<(Option<OwnedFd>, PathBuf), String> {
        let path = self.path(name).map_err(|why| why.to_string())?;
        match self.existing(name) {
            Ok(dir) => Ok((Some(dir), path)),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok((None, path)),
            Err(why) => Err(format!("the group's directory {}: {why}", path.display())),
        }
    }

    /// The group's directory, made if it is missing.
    pub fn create(&self, name: &str) -> io::Result<OwnedFd> {
        let leaf = leaf(name)?;
        match rustix::fs::mkdirat(self.root.as_fd(), leaf.as_str(), Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        open_beneath(self.root.as_fd(), &leaf)
    }

    /// The group's `recordings/` directory, made private beneath its leaf if missing. A recorded
    /// serving start writes its tape there as `<recording ID hex>.tape`.
    pub fn recordings(&self, name: &str) -> io::Result<PathBuf> {
        let dir = self.create(name)?;
        match rustix::fs::mkdirat(&dir, "recordings", Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        Ok(self.path(name)?.join("recordings"))
    }

    /// The group's Store directory, made if missing, refused on a Windows-backed WSL mount.
    pub(crate) fn create_store(&self, name: &str) -> io::Result<OwnedFd> {
        let dir = self.create(name)?;
        let file = std::fs::File::from(dir);
        crate::host::wsl_storage::reject_opened(&self.path(name)?, "Store", &file)?;
        Ok(file.into())
    }

    /// Persist the group's directory entry before reporting a verified fork foundation.
    pub(crate) fn reserve_store(&self, name: &str) -> io::Result<OwnedFd> {
        let dir = self.create_store(name)?;
        rustix::fs::fsync(self.root.as_fd())?;
        Ok(dir)
    }

    /// Remove the group's directory and everything beneath it, relative to the open root.
    /// A link at the leaf is removed itself; a leaf already gone is removed.
    pub fn remove(&self, name: &str) -> io::Result<()> {
        let leaf = leaf(name)?;
        remove_entry(self.root.as_fd(), OsStr::new(&leaf))
    }
}

/// Remove `name` beneath `dir` without following a link: a directory after its contents,
/// anything else by unlinking it. Entry names are carried as raw bytes, so a name a child
/// wrote that is not UTF-8 is removed like any other.
pub(in crate::launcher) fn remove_entry(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
    let stat = match rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if FileType::from_raw_mode(stat.st_mode as _) != FileType::Directory {
        return match rustix::fs::unlinkat(dir, name, AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
        };
    }
    let child = open_beneath(dir, name)?;
    // A directory left read-only (an asset generation's tree, a child's module cache) is
    // made writable through its own descriptor before it is emptied.
    let owner = Mode::from_raw_mode(stat.st_mode as _);
    if !owner.contains(Mode::WUSR | Mode::XUSR) {
        rustix::fs::fchmod(&child, owner | Mode::RWXU)?;
    }
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(&child)? {
        let entry = entry?;
        let entry = entry.file_name().to_bytes();
        if entry != b"." && entry != b".." {
            names.push(OsStr::from_bytes(entry).to_owned());
        }
    }
    for entry in &names {
        remove_entry(child.as_fd(), entry)?;
    }
    match rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::leaf;

    /// Distinct names never share a leaf, and no leaf is a dot name, holds a separator or
    /// differs from another only in case (a case-insensitive file system would merge them).
    /// The oracle is the hand-derived leaves below and a pairwise check over adversarial
    /// names that collide under every plausible simpler encoding.
    #[test]
    fn leaves_are_injective_and_single_components() {
        assert_eq!(leaf("hub").unwrap(), "hub");
        assert_eq!(leaf("A").unwrap(), "=41");
        assert_eq!(leaf(".").unwrap(), "=2e");
        assert_eq!(leaf("..").unwrap(), "=2e=2e");
        assert_eq!(leaf("a/b").unwrap(), "a=2fb");
        assert_eq!(leaf("=41").unwrap(), "=3d41");
        assert!(leaf("").is_err());
        assert!(leaf(&"x".repeat(256)).is_err());
        assert!(leaf(&"/".repeat(86)).is_err());
        let names = [
            "a", "A", "=41", "a/b", "a=2fb", ".", "..", "=2e", "-", "_", "é", "e\u{301}", "../a",
            "a/..", "x.y", "x=2ey", "c0", "C0",
        ];
        let mut seen = std::collections::BTreeMap::new();
        for name in names {
            let l = leaf(name).unwrap();
            assert!(l != "." && l != ".." && !l.contains('/') && !l.contains('\0'));
            let folded = l.to_ascii_lowercase();
            assert_eq!(folded, l, "{name:?} leaf has upper case");
            assert!(
                seen.insert(folded, name).is_none(),
                "{name:?} shares a leaf"
            );
        }
    }
}
