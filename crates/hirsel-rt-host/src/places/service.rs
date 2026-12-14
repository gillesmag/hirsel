//! The run's attachment and its link table: ends by ordinal and the Tier 1 pump threads
//! the run's end stops and joins.
use super::{carrier, link};
use std::sync::{Arc, Mutex};

/// The run's one attachment and its HC-6 links. Dropping the last designation closes it.
pub(crate) struct Service {
    pub(super) link: Arc<link::Link>,
    links: Mutex<Links>,
}

/// The run's link ends by ordinal. Opens and accepts share one counter from 1; an ordinal
/// is never reused, and its end lives until both halves close or the run ends. The pump
/// threads of its Tier 1 ends stay here until they exit, so the run's end joins them.
#[derive(Default)]
struct Links {
    last: u64,
    ends: std::collections::HashMap<u64, Arc<carrier::Endpoint>>,
    pumps: Vec<carrier::Pump>,
}

impl Service {
    pub(super) fn new(link: Arc<link::Link>) -> Self {
        Self {
            link,
            links: Mutex::default(),
        }
    }

    /// The next ordinal, naming `end`. Assigned as the op retires, never by a helper.
    pub(super) fn bind(&self, mut end: carrier::Endpoint) -> u64 {
        let mut links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut at = 0;
        while at < links.pumps.len() {
            if links.pumps[at].finished() {
                links.pumps.swap_remove(at).join();
            } else {
                at += 1;
            }
        }
        if let Some(pump) = end.take_pump() {
            links.pumps.push(pump);
        }
        links.last += 1;
        let ordinal = links.last;
        links.ends.insert(ordinal, Arc::new(end));
        ordinal
    }

    pub(super) fn end(&self, ordinal: u64) -> Option<Arc<carrier::Endpoint>> {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.ends.get(&ordinal).cloned()
    }

    /// Close the requested half(es) (`1 = IN`, `2 = OUT`, `3 = BOTH`) of `ordinal`.
    /// Frees the slot immediately once both halves have been closed. Idempotent on
    /// unknown or already-closed ordinals; zero heap allocations.
    pub(super) fn close_link(&self, ordinal: u64, mask: u8) {
        let mask = mask & carrier::CLOSE_BOTH;
        if mask == 0 {
            return;
        }
        let (end, removed) = {
            let mut links = self
                .links
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(end) = links.ends.get(&ordinal).cloned() else {
                return;
            };
            let both_closed = end.mark_closed(mask);
            let removed = if both_closed {
                links.ends.remove(&ordinal)
            } else {
                None
            };
            (end, removed)
        };
        end.apply_close(mask);
        drop(removed);
        drop(end);
    }

    #[cfg(feature = "unit-check")]
    pub(super) fn has_link(&self, ordinal: u64) -> bool {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.ends.contains_key(&ordinal)
    }

    #[cfg(feature = "unit-check")]
    pub(super) fn link_count(&self) -> usize {
        let links = self
            .links
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        links.ends.len()
    }
}

impl Drop for Service {
    /// The run's end: every link closes without waiting on its peer, and every pump
    /// thread is joined, so each end's charge is refunded before the run's limits retire.
    fn drop(&mut self) {
        let links = std::mem::take(
            self.links
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for pump in &links.pumps {
            pump.stop();
        }
        drop(links.ends);
        for pump in links.pumps {
            pump.join();
        }
        self.link.close();
    }
}
