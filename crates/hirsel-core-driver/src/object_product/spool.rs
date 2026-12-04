use crate::{
    Store,
    store::{WRITE_CHUNK, checksum},
};
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Verified native bytes kept for the duration of a release request. The
/// compiler unlinks the file on open and retains it through each reference.
pub(in crate::native) struct Spool {
    directory: PathBuf,
    writer: Mutex<Option<(Arc<File>, u64)>>,
}

impl Spool {
    pub(in crate::native) fn new(store: &Store) -> Self {
        Self {
            directory: store.root().to_owned(),
            writer: Mutex::new(None),
        }
    }

    pub(in crate::native) fn put_debug(
        &self,
        debug: hirsel_core_ir::source::NativeDebug,
    ) -> io::Result<LinkRange> {
        let bytes = crate::encode(&debug)?;
        self.put(&bytes, checksum(&bytes))
    }

    /// Stage bytes in a private range independently of their Store identity.
    pub(in crate::native) fn put(&self, bytes: &[u8], check: u64) -> io::Result<LinkRange> {
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if writer.is_none() {
            *writer = Some((Arc::new(tempfile::tempfile_in(&self.directory)?), 0));
        }
        let (file, end) = writer.as_mut().expect("the release spool is open");
        let offset = *end;
        let next = offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("release spool exceeds file offsets"))?;
        let mut at = offset;
        for chunk in bytes.chunks(WRITE_CHUNK) {
            file.write_all_at(chunk, at)?;
            at += chunk.len() as u64;
        }
        *end = next;
        Ok(LinkRange {
            file: Arc::clone(file),
            offset,
            len: bytes.len(),
            check,
        })
    }
}

/// An authenticated range for one object or one deferred bitcode input.
#[derive(Clone)]
pub(in crate::native) struct LinkRange {
    file: Arc<File>,
    offset: u64,
    len: usize,
    check: u64,
}

impl LinkRange {
    pub(in crate::native) fn read(&self) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; self.len];
        self.read_into(&mut bytes)?;
        Ok(bytes)
    }

    pub(in crate::native) fn debug(&self) -> io::Result<hirsel_core_ir::source::NativeDebug> {
        hirsel_core_ids::encoding::read_fixed(&self.read()?)
    }

    pub(in crate::native) fn len(&self) -> usize {
        self.len
    }

    pub(in crate::native) fn read_into(&self, bytes: &mut [u8]) -> io::Result<()> {
        if bytes.len() != self.len {
            return Err(io::Error::other("release spool range length mismatch"));
        }
        self.file.read_exact_at(bytes, self.offset)?;
        if checksum(bytes) != self.check {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "release spool range checksum mismatch",
            ));
        }
        Ok(())
    }
}
