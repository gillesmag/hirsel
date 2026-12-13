//! A finished file's bytes, read through a read-only private mapping.
//!
//! A whole-file heap copy is a private writable mapping that `RLIMIT_DATA`
//! counts, and mimalloc keeps such a mapping counted after it frees it
//! (docs/implementation/release-memory.md). A read-only file mapping is
//! counted by neither: its pages are the page cache's and come back from the
//! file. Map only a file no one writes again; unlinking it keeps the mapping.

#[cfg(unix)]
pub(crate) struct ReadOnlyMap {
    at: *mut libc::c_void,
    len: usize,
}

// SAFETY: the mapping is read-only and owned; `bytes` only reads it.
#[cfg(unix)]
unsafe impl Send for ReadOnlyMap {}
// SAFETY: as above, shared access only reads.
#[cfg(unix)]
unsafe impl Sync for ReadOnlyMap {}

#[cfg(unix)]
impl ReadOnlyMap {
    pub(crate) fn open(file: &std::fs::File) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| std::io::Error::other("file exceeds address space"))?;
        if len == 0 {
            return Ok(Self {
                at: std::ptr::null_mut(),
                len: 0,
            });
        }
        // SAFETY: read-only private mapping of `len > 0` bytes of an open file
        // that its writer has finished.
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

    pub(crate) fn bytes(&self) -> &[u8] {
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
pub(crate) struct ReadOnlyMap(Vec<u8>);

#[cfg(not(unix))]
impl ReadOnlyMap {
    pub(crate) fn open(file: &std::fs::File) -> std::io::Result<Self> {
        use std::io::{Read, Seek};
        let mut file = file.try_clone()?;
        file.seek(std::io::SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Self(bytes))
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}
