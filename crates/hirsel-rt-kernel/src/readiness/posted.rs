use crate::unit::atomics::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, atomic::Ordering};

/// A port arrival carries its data in the inbox. A provider token or
/// outstanding host job opens the separate queue.
pub struct PostedReadiness {
    queue: Mutex<Option<Box<ProviderQueue>>>,
    pending: AtomicBool,
    port: AtomicBool,
}

#[derive(Default)]
struct ProviderQueue {
    values: Vec<u64>,
    thread: Option<ThreadWake>,
}

struct ThreadWake {
    worker: std::thread::Thread,
    poller: Option<Arc<hirsel_core_net::Poller>>,
}

impl Default for PostedReadiness {
    fn default() -> Self {
        Self {
            queue: Mutex::new(None),
            pending: AtomicBool::new(false),
            port: AtomicBool::new(false),
        }
    }
}

impl PostedReadiness {
    /// Pooled Units follow their directory key. Only a caller bound to an
    /// OS thread keeps that thread and its optional poller.
    pub(super) fn for_thread() -> Self {
        Self {
            queue: Mutex::new(Some(Box::new(ProviderQueue {
                values: Vec::new(),
                thread: Some(ThreadWake {
                    worker: std::thread::current(),
                    poller: None,
                }),
            }))),
            ..Default::default()
        }
    }

    pub(super) fn notify_thread(&self) {
        let queue = self.lock();
        let thread = queue
            .as_ref()
            .and_then(|q| q.thread.as_ref())
            .expect("thread waiter");
        thread.worker.unpark();
        if let Some(poller) = &thread.poller {
            poller.wake();
        }
    }

    pub(super) fn set_thread_poller(&self, poller: Option<Arc<hirsel_core_net::Poller>>) {
        let mut queue = self.lock();
        queue
            .as_mut()
            .and_then(|q| q.thread.as_mut())
            .expect("thread waiter")
            .poller = poller;
    }

    pub(super) fn has_thread_poller(&self) -> bool {
        self.lock()
            .as_ref()
            .and_then(|q| q.thread.as_ref())
            .is_some_and(|t| t.poller.is_some())
    }

    fn lock(&self) -> MutexGuard<'_, Option<Box<ProviderQueue>>> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn reserve(&self, outside: usize) {
        self.lock()
            .get_or_insert_with(Box::default)
            .values
            .reserve(outside);
    }

    #[inline(never)]
    pub fn enqueue(&self, token: u64) {
        self.lock()
            .get_or_insert_with(Box::default)
            .values
            .push(token);
        self.pending.store(true, Ordering::Release);
    }

    pub fn withdraw(&self, token: u64) {
        if let Some(queue) = self.lock().as_mut() {
            queue.values.retain(|&posted| posted != token);
        }
    }

    /// The owner has unregistered its token route and holds no outside job.
    /// A publisher that already owns a pin can still post a real token.
    pub fn release_empty(&self) {
        let mut slot = self.lock();
        if slot
            .as_ref()
            .is_some_and(|q| q.thread.is_none() && q.values.is_empty())
        {
            *slot = None;
        }
    }

    pub fn post_port(&self) {
        self.port.store(true, Ordering::Release);
    }

    pub fn begin_port_drain(&self) {
        self.port.store(false, Ordering::Relaxed);
    }

    pub fn has_pending(&self) -> bool {
        self.tokens_pending() || self.port.load(Ordering::Acquire)
    }

    pub fn tokens_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    pub fn capture(&self, spare: impl FnOnce() -> Vec<u64>) -> Option<Vec<u64>> {
        if !self.pending.swap(false, Ordering::Acquire) {
            return None;
        }
        let spare = spare();
        let mut slot = self.lock();
        let queue = slot.as_mut()?;
        Some(std::mem::replace(&mut queue.values, spare))
    }

    pub fn take_if_pending(&self, token: u64) -> bool {
        self.tokens_pending() && self.take(token)
    }

    pub fn take(&self, token: u64) -> bool {
        self.pending.store(false, Ordering::Release);
        let mut slot = self.lock();
        let Some(queue) = slot.as_mut() else {
            return false;
        };
        let found = queue.values.contains(&token);
        queue.values.clear();
        found
    }

    pub fn clear_alone(&self) {
        self.pending.store(false, Ordering::Release);
        if let Some(queue) = self.lock().as_mut() {
            queue.values.clear();
        }
    }
}
