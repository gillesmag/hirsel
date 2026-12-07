//! Place directories (launch.md "Group directories", 9424 §3.3). The launcher opens
//! `STATE/places` once and derives every seated Place's working directory as
//! `STATE/places/<P>/<I>/`, where `P` is the Place number and `I` its seat incarnation
//! (both nonzero decimal integers with no leading zero). No request carries a path.
//! Every level is opened beneath its parent without following any symbolic link, so a
//! link planted at either level refuses the start, and removing an entry unlinks a link
//! rather than following it.
use super::group_dir::remove_entry;
use crate::host::spawn::open_beneath;
use rustix::fs::{AtFlags, Mode, OFlags};
use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The open `STATE/places` directory.
#[derive(Clone)]
pub(crate) struct PlaceDirs {
    root: Arc<OwnedFd>,
    path: PathBuf,
}

fn validate(place: u64, incarnation: u64) -> io::Result<()> {
    if place == 0 || incarnation == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a Place directory needs a nonzero Place number and seat incarnation",
        ));
    }
    Ok(())
}

/// Parse a canonical nonzero decimal `u64` (no leading zero, ASCII digits only).
fn parse_incarnation(raw: &[u8]) -> Option<u64> {
    if raw.is_empty() || raw[0] == b'0' || !raw.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(raw)
        .ok()?
        .parse::<u64>()
        .ok()
        .filter(|&n| n > 0)
}

impl PlaceDirs {
    /// Create and open `state/places`.
    pub(crate) fn open(state: &Path) -> io::Result<Self> {
        let path = state.join("places");
        std::fs::create_dir_all(&path)?;
        let root = rustix::fs::open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        Ok(Self {
            root: Arc::new(root),
            path,
        })
    }

    /// Where `(place, incarnation)`'s directory is, for messages only: never opened.
    pub(crate) fn path(&self, place: u64, incarnation: u64) -> io::Result<PathBuf> {
        validate(place, incarnation)?;
        Ok(self
            .path
            .join(place.to_string())
            .join(incarnation.to_string()))
    }

    /// Open `STATE/places/<place>/<incarnation>/`, creating both levels if missing and
    /// refusing any symbolic link at either level.
    ///
    /// Scans `STATE/places/<place>/` first: an entry that is not a canonical nonzero
    /// decimal number, or is numbered above `incarnation`, refuses the start. Every entry
    /// numbered below `incarnation` for which `is_live(place, old)` is false is removed
    /// relative to the open root; entries still in use by a live child are returned so
    /// the supervisor can remove each when its last live child exits.
    pub(crate) fn create(
        &self,
        place: u64,
        incarnation: u64,
        is_live: impl Fn(u64, u64) -> bool,
    ) -> io::Result<(OwnedFd, Vec<u64>)> {
        validate(place, incarnation)?;
        let p = place.to_string();
        let i = incarnation.to_string();
        match rustix::fs::mkdirat(self.root.as_fd(), p.as_str(), Mode::from_raw_mode(0o777)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        let place_dir = open_beneath(self.root.as_fd(), &p)?;
        let mut older = Vec::new();
        for entry in rustix::fs::Dir::read_from(&place_dir)? {
            let entry = entry?;
            let raw = entry.file_name().to_bytes();
            if raw == b"." || raw == b".." {
                continue;
            }
            let Some(existing) = parse_incarnation(raw) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Place {place} directory holds a non-incarnation entry"),
                ));
            };
            if existing > incarnation {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Place {place} directory holds incarnation {existing} above {incarnation}"
                    ),
                ));
            }
            if existing < incarnation {
                older.push((existing, OsStr::from_bytes(raw).to_owned()));
            }
        }
        match rustix::fs::mkdirat(place_dir.as_fd(), i.as_str(), Mode::from_raw_mode(0o777)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        let leaf = open_beneath(place_dir.as_fd(), &i)?;
        let mut deferred = Vec::new();
        for (old, name) in older {
            if is_live(place, old) {
                deferred.push(old);
            } else {
                remove_entry(place_dir.as_fd(), &name)?;
            }
        }
        Ok((leaf, deferred))
    }

    /// Remove `STATE/places/<place>/<incarnation>` and everything beneath it relative to
    /// the open root, unlinking a link rather than following it, and then remove
    /// `STATE/places/<place>` when it is empty. A leaf already gone succeeds; a link at
    /// `STATE/places/<place>` or an I/O failure returns an error without removing any
    /// bystander.
    pub(crate) fn remove(&self, place: u64, incarnation: u64) -> io::Result<()> {
        validate(place, incarnation)?;
        let p = place.to_string();
        let i = incarnation.to_string();
        let place_dir = match open_beneath(self.root.as_fd(), &p) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        remove_entry(place_dir.as_fd(), OsStr::new(&i))?;
        drop(place_dir);
        match rustix::fs::unlinkat(self.root.as_fd(), p.as_str(), AtFlags::REMOVEDIR) {
            Ok(())
            | Err(
                rustix::io::Errno::NOENT | rustix::io::Errno::NOTEMPTY | rustix::io::Errno::EXIST,
            ) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_incarnation;

    #[test]
    fn incarnation_names_are_canonical_nonzero_decimals() {
        assert_eq!(parse_incarnation(b"1"), Some(1));
        assert_eq!(parse_incarnation(b"41"), Some(41));
        assert_eq!(parse_incarnation(b"18446744073709551615"), Some(u64::MAX));
        for bad in [
            &b""[..],
            b"0",
            b"01",
            b"00",
            b"-1",
            b"+1",
            b"1a",
            b"abc",
            b".",
            b"..",
            b"\xff",
            b"18446744073709551616",
        ] {
            assert_eq!(parse_incarnation(bad), None, "{bad:?} must be refused");
        }
    }
}
