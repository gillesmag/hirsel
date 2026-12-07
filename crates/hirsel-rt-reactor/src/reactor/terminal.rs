use super::{DescriptorKind, Sockets};
use std::{os::fd::OwnedFd, sync::Arc};

/// A Proc borrows its terminal while either half still owns the reactor slot.
pub struct TerminalMaster {
    slot: usize,
    fd: std::sync::Weak<OwnedFd>,
}

impl TerminalMaster {
    pub fn descriptor<'a>(&self, sockets: &'a Sockets) -> Option<&'a OwnedFd> {
        let record = sockets.slots.get(self.slot)?.record.as_ref()?;
        // A poll registration can outlive the record, and the slot can be reused.
        std::ptr::eq(self.fd.as_ptr(), Arc::as_ptr(&record.fd)).then_some(&record.fd)
    }
}

impl Sockets {
    pub fn insert_terminal(&mut self, fd: OwnedFd) -> Option<(u64, u64, TerminalMaster)> {
        let fd = Arc::new(fd);
        let master = Arc::downgrade(&fd);
        let key = self.insert_fd(fd, DescriptorKind::Terminal, 0)?;
        let terminal = TerminalMaster {
            slot: ((key >> 2) as u32) as usize,
            fd: master,
        };
        let (read, write) = self.split(key);
        Some((read, write, terminal))
    }
}
