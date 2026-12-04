//! Ownership of the file, listing and server ends of a served port.
use super::*;

#[cfg(feature = "record")]
impl Registry {
    /// Move a served end to its home stream so further server waits and the
    /// drop go through that stream. Its registry ownership stays the same.
    pub fn retarget_served(&self, key: u64, provider: Provider, handle: u64) {
        let Some(mut owned) = self.owned.existing() else {
            return;
        };
        if let Some(file) = owned.live.as_mut().and_then(|live| live.files.get_mut(key)) {
            debug_assert_eq!(file.close_op, CLOSE_SERVED);
            file.provider = provider;
            file.handle = handle;
        }
    }
}

#[cfg(feature = "record")]
unsafe extern "Rust" {
    #[link_name = "hirsel_rt_recording_served_dir"]
    safe fn recorded_dir(provider: &Provider, handle: u64) -> bool;
}

/// A dropped served file or listing queues a Released notice.
pub(super) fn close_op(provider: &Provider, request: &Request) -> u8 {
    let served = hirsel_rt_kernel::cell::owns(provider);
    #[cfg(feature = "record")]
    let served = served || recorded_dir(provider, request.handle);
    if served {
        RELEASE
    } else if request.operation == ENTRIES {
        CLOSE_ENTRIES
    } else {
        CLOSE
    }
}
