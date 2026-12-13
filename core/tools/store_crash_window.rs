use super::{Bridge, Outcome};
use std::ffi::c_void;

const APPEND_WRITE_FAILURE: u8 = 10;
pub(super) const APPEND_COMPLETION_FAILURE: u8 = 11;

pub(super) struct WindowObservation {
    synced_end: usize,
    pending_end: Option<usize>,
}

impl WindowObservation {
    pub(super) fn crosses_block(&self) -> bool {
        self.pending_end
            .is_some_and(|end| self.synced_end / 4096 != (end - 1) / 4096)
    }

    pub(super) fn synced(&mut self) {
        if let Some(end) = self.pending_end.take() {
            self.synced_end = end;
        }
    }
}

impl Bridge {
    pub(super) fn window_write(&mut self, at: usize, bytes: &[u8]) -> Option<Outcome> {
        let window = self.window.as_mut()?;
        if at == 0 {
            assert_eq!(bytes.len(), 72, "segment creation must write only HEADER");
            return None;
        }
        assert!(
            window.pending_end.is_none(),
            "group overlapped a pending append"
        );
        assert_eq!(
            at, window.synced_end,
            "group rewrote or skipped journal bytes"
        );
        let mut frames = bytes;
        while !frames.is_empty() {
            assert_eq!(frames[..2], [0x11, 0], "expected COMMIT");
            let payload = u32::from_le_bytes(frames[4..8].try_into().unwrap()) as usize;
            frames = &frames[16 + payload..];
        }
        window.pending_end = Some(at + bytes.len());
        if self.sync_failure == APPEND_WRITE_FAILURE && window.crosses_block() {
            self.failed_syncs += 1;
            assert_eq!(self.failed_syncs, 1, "store retried a failed append");
            return Some(Self::error(5));
        }
        None
    }
}

/// # Safety
/// `p` is live and quiescent, as for store_crash_floor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn store_crash_window(p: *mut c_void) {
    // SAFETY: the wrapper owns p before any provider callback runs.
    unsafe {
        (*p.cast::<Bridge>()).window = Some(WindowObservation {
            synced_end: 72,
            pending_end: None,
        })
    };
}
