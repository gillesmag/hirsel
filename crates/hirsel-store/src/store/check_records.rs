//! Package edits need the authority result for each complete graph. Keep its
//! intermediate compiler records in one request-local spool. Large checks spill
//! to an unlinked file and release it with the last body that can read it.
use super::packs::Name;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Mutex};

pub(super) struct Records(Mutex<Spool>);

struct Spool {
    file: tempfile::SpooledTempFile,
    entries: HashMap<Name, (u64, usize)>,
}

impl Records {
    pub fn new() -> Self {
        Self(Mutex::new(Spool {
            file: tempfile::spooled_tempfile(4 << 20),
            entries: HashMap::new(),
        }))
    }

    pub fn write(&self, name: Name, bytes: Arc<[u8]>) -> io::Result<()> {
        let mut spool = self.0.lock().unwrap();
        let start = spool.file.seek(SeekFrom::End(0))?;
        spool.file.write_all(&bytes)?;
        spool.entries.insert(name, (start, bytes.len()));
        Ok(())
    }

    pub fn read(&self, name: Name) -> io::Result<Option<Arc<[u8]>>> {
        let mut spool = self.0.lock().unwrap();
        let Some(&(start, len)) = spool.entries.get(&name) else {
            return Ok(None);
        };
        spool.file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0; len];
        spool.file.read_exact(&mut bytes)?;
        Ok(Some(bytes.into()))
    }

    pub fn remove(&self, name: Name) {
        self.0.lock().unwrap().entries.remove(&name);
    }
}
