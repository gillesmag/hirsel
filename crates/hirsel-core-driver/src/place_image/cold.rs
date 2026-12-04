//! Cold streaming inputs and read-only validation map for Place module assembly.
use super::*;

pub(super) enum ColdBytes {
    Raw(Arc<[u8]>),
    Entry(crate::store::Entry),
    Read(Vec<u8>),
}

impl AsRef<[u8]> for ColdBytes {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Raw(bytes) => bytes,
            Self::Entry(entry) => entry.as_ref(),
            Self::Read(bytes) => bytes,
        }
    }
}

pub(super) enum ColdInput {
    Raw(Arc<[u8]>, bool),
    Blob(crate::store::Bare),
    Prepared(crate::native::object_product::LinkRange),
}

impl ColdInput {
    pub(super) fn from_place_member(member: place_objects::PlaceMember) -> Self {
        match member {
            place_objects::PlaceMember::Loaded(loaded) => Self::Raw(loaded.raw_bytes(), true),
            place_objects::PlaceMember::Blob(bare) => Self::Blob(bare),
        }
    }
}

pub(super) enum PlaceInputs {
    Cold(Vec<ColdInput>),
    Members(Vec<place_objects::PlaceMember>),
}

/// Read-only private file mapping used to validate a freshly streamed `.hirsel-mod`
/// without allocating a second whole-module heap buffer (counted against `RLIMIT_DATA`).
#[cfg(unix)]
pub(super) struct ReadOnlyMap {
    at: *mut libc::c_void,
    len: usize,
}

#[cfg(unix)]
impl ReadOnlyMap {
    pub(super) fn open(file: &std::fs::File) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| std::io::Error::other("module file exceeds address space"))?;
        if len == 0 {
            return Ok(Self {
                at: std::ptr::null_mut(),
                len: 0,
            });
        }
        // SAFETY: read-only private mapping of `len > 0` bytes of an open file
        // that we have finished writing and flushing.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { at, len })
    }

    pub(super) fn bytes(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            // SAFETY: `self.at` is valid for `self.len` immutable bytes until `Drop`.
            unsafe { std::slice::from_raw_parts(self.at.cast::<u8>(), self.len) }
        }
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyMap {
    fn drop(&mut self) {
        if self.len != 0 {
            // SAFETY: `self.at` and `self.len` come from `Self::open`'s `mmap`.
            unsafe {
                libc::munmap(self.at, self.len);
            }
        }
    }
}

#[cfg(not(unix))]
pub(super) struct ReadOnlyMap(Vec<u8>);

#[cfg(not(unix))]
impl ReadOnlyMap {
    pub(super) fn open(file: &std::fs::File) -> std::io::Result<Self> {
        use std::io::{Read, Seek};
        let mut file = file.try_clone()?;
        file.seek(std::io::SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Self(bytes))
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}
