use super::packs::Name;
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub(super) struct Records {
    spool: Mutex<Spool>,
    damaged: AtomicBool,
}

struct Spool {
    file: tempfile::SpooledTempFile,
    entries: HashMap<Name, (u64, usize)>,
}

impl Records {
    pub fn new() -> Self {
        Self {
            spool: Mutex::new(Spool {
                file: tempfile::spooled_tempfile(4 << 20),
                entries: HashMap::new(),
            }),
            damaged: AtomicBool::new(false),
        }
    }

    pub fn write(&self, name: Name, bytes: Arc<[u8]>) -> io::Result<()> {
        let mut spool = self.spool.lock().unwrap();
        let start = spool.file.seek(SeekFrom::End(0))?;
        spool.file.write_all(&bytes)?;
        spool.entries.insert(name, (start, bytes.len()));
        Ok(())
    }

    pub fn read(&self, name: Name) -> io::Result<Option<Arc<[u8]>>> {
        let mut spool = self.spool.lock().unwrap();
        let Some(&(start, len)) = spool.entries.get(&name) else {
            return Ok(None);
        };
        spool.file.seek(SeekFrom::Start(start))?;
        let mut bytes = vec![0; len];
        spool.file.read_exact(&mut bytes)?;
        Ok(Some(bytes.into()))
    }

    pub fn retire_head(&self, name: Name) -> io::Result<()> {
        self.damaged.store(true, Ordering::Relaxed);
        self.write(name, Arc::from(&[][..]))
    }

    pub fn damaged(&self) -> bool {
        self.damaged.load(Ordering::Relaxed)
    }

    pub fn contains(&self, name: Name) -> bool {
        self.spool.lock().unwrap().entries.contains_key(&name)
    }

    pub fn remove(&self, name: Name) {
        self.spool.lock().unwrap().entries.remove(&name);
    }
}
