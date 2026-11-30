//! A pipe pays for its two frame buffers, receive loan, RFC 6455 control
//! storage and its independently bounded dial inbox until the last owner exits.
use super::dial::{LOCAL_CHUNK, LOCAL_ITEMS, LOCAL_ROOM};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

pub(super) const TERMINAL_TEXT_BYTES: usize = 8192;

pub(crate) struct PipeAccount {
    available: AtomicU64,
    charge: u64,
}

impl PipeAccount {
    pub fn new(bytes: u64, max_frame: u64) -> Result<Arc<Self>, &'static str> {
        let back_inbox = 64 + LOCAL_ITEMS * 24 + LOCAL_ROOM;
        let accept_inbox = 64 + 16;
        let frame_header = 14;
        let control_bytes = 125 + (125 + frame_header);
        let dial_bytes = back_inbox + accept_inbox;
        let fixed = dial_bytes
            + LOCAL_CHUNK as u64
            + frame_header
            + control_bytes
            + TERMINAL_TEXT_BYTES as u64;
        let charge = max_frame
            .checked_mul(2)
            .and_then(|n| n.checked_add(fixed))
            .ok_or("ClientBytesTooSmall")?;
        if max_frame == 0 || bytes < charge {
            return Err("ClientBytesTooSmall");
        }
        Ok(Arc::new(Self {
            available: AtomicU64::new(bytes),
            charge,
        }))
    }

    #[cfg(feature = "embed-gate")]
    pub fn charge(&self) -> u64 {
        self.charge
    }

    pub fn reserve(self: &Arc<Self>) -> Option<PipeLease> {
        self.available
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_sub(self.charge)
            })
            .ok()?;
        Some(PipeLease(self.clone()))
    }
}

pub(crate) struct PipeLease(Arc<PipeAccount>);

impl Drop for PipeLease {
    fn drop(&mut self) {
        self.0.available.fetch_add(self.0.charge, Ordering::Release);
    }
}
