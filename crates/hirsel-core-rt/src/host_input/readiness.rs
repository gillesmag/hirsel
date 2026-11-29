use crate::units::sync::AtomicBool;
use std::sync::{Mutex, MutexGuard, atomic::Ordering};

/// Publishers can wake the owner from any worker. Only the owner detaches the
/// ready tokens or consumes a token at a scheduler-less wait.
pub(crate) struct PostedReadiness {
    tokens: Mutex<Vec<u64>>,
    pending: AtomicBool,
    port: AtomicBool,
}

impl Default for PostedReadiness {
    fn default() -> Self {
        Self {
            tokens: Mutex::new(Vec::new()),
            pending: AtomicBool::new(false),
            port: AtomicBool::new(false),
        }
    }
}

impl PostedReadiness {
    fn lock(&self) -> MutexGuard<'_, Vec<u64>> {
        self.tokens.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn reserve(&self, outside: usize) {
        self.lock().reserve(outside);
    }

    pub(crate) fn enqueue(&self, token: u64) {
        self.lock().push(token);
        self.pending.store(true, Ordering::Release);
    }

    pub(crate) fn withdraw(&self, token: u64) {
        self.lock().retain(|&posted| posted != token);
    }

    pub(crate) fn post_port(&self) {
        self.port.store(true, Ordering::Release);
    }

    pub(crate) fn begin_port_drain(&self) {
        self.port.store(false, Ordering::Relaxed);
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.tokens_pending() || self.port.load(Ordering::Acquire)
    }

    pub(crate) fn tokens_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    pub(crate) fn capture_into(&self, batch: &mut Vec<u64>) -> bool {
        if !self.pending.swap(false, Ordering::Acquire) {
            return false;
        }
        std::mem::swap(batch, &mut *self.lock());
        true
    }

    pub(crate) fn take_if_pending(&self, token: u64) -> bool {
        self.tokens_pending() && self.take(token)
    }

    pub(crate) fn take(&self, token: u64) -> bool {
        self.pending.store(false, Ordering::Release);
        let mut tokens = self.lock();
        let found = tokens.contains(&token);
        tokens.clear();
        found
    }

    pub(crate) fn clear_alone(&self) {
        self.lock().clear();
        self.pending.store(false, Ordering::Release);
    }
}
