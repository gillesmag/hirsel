//! A packed streamed seat's workspace (docs/spec/packing.md "Packed Places"): the pack
//! host lends the Place's Unit root phase room past the root limit its launch plan
//! admitted, never past the class line's `memory_bytes`.
use super::super::session::Launch;
use hirsel_rt_host::secret::rights::Workspace;
use std::sync::Mutex;

pub(in crate::launcher) struct SeatWorkspace {
    /// The class line's `memory_bytes`; a group that states none has no ceiling.
    ceiling: u64,
    /// The root limit the Place's launch plan admitted.
    root_limit: u64,
    /// The bytes lent past `root_limit` and not yet given back.
    lent: Mutex<u64>,
}

impl SeatWorkspace {
    pub(in crate::launcher) fn new(launch: &Launch, root_limit: u64) -> Self {
        Self {
            ceiling: launch.memory.unwrap_or(u64::MAX),
            root_limit,
            lent: Mutex::new(0),
        }
    }
}

impl Workspace for SeatWorkspace {
    fn lend(&self, bytes: u64) -> Result<u64, u64> {
        let mut lent = self.lent.lock().unwrap_or_else(|e| e.into_inner());
        let room = self
            .ceiling
            .saturating_sub(self.root_limit.saturating_add(*lent));
        if bytes > room {
            return Err(room);
        }
        *lent += bytes;
        Ok(self.ceiling)
    }

    fn repay(&self, bytes: u64) {
        let mut lent = self.lent.lock().unwrap_or_else(|e| e.into_inner());
        // The root may give back bytes of its own limit too; only lent bytes return.
        *lent = lent.saturating_sub(bytes);
    }
}
