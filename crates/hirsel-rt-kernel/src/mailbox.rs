//! Cross-unit funding posts. Only the domain owner drains the mailbox.
use crate::{funding::Payer, limit::LimitRecord};
use std::{
    ptr::{self, NonNull},
    sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering},
};

/// The posting charge or zero pin retains this slot until delivery.
pub struct Refund {
    pub payer: NonNull<LimitRecord>,
    pub bytes: u64,
    pub finish_reservation: Option<fn(Payer, u64)>,
    #[cfg(feature = "record")]
    pub retirement: Option<crate::recording::Retirement>,
    #[cfg(feature = "record")]
    pub from: Option<usize>,
    /// It releases a counted charge: its `refund` take says so.
    #[cfg(feature = "record")]
    pub counted: bool,
}

struct Post {
    refund: Refund,
    next: *mut Post,
}

const CLOSED: *mut Post = ptr::without_provenance_mut(1);
const _: () = assert!(align_of::<Post>() > 1);

#[derive(Default)]
pub struct Mailbox {
    head: AtomicPtr<Post>,
    posters: AtomicUsize,
}

impl Mailbox {
    /// On a closed mailbox the posting unit still owns its charge and settles
    /// it under the retirement lock. On success the receiving unit owns it.
    pub fn post(&self, pending: &AtomicBool, refund: Refund) -> bool {
        self.posters.fetch_add(1, Ordering::SeqCst);
        let post = Box::into_raw(Box::new(Post {
            refund,
            next: ptr::null_mut(),
        }));
        let mut head = self.head.load(Ordering::Acquire);
        loop {
            if head == CLOSED {
                // SAFETY: the node was never published.
                drop(unsafe { Box::from_raw(post) });
                self.posters.fetch_sub(1, Ordering::Release);
                return false;
            }
            // SAFETY: only this producer can access the node until the CAS succeeds.
            unsafe { (*post).next = head };
            match self
                .head
                .compare_exchange_weak(head, post, Ordering::SeqCst, Ordering::Acquire)
            {
                Ok(_) => break,
                Err(now) => head = now,
            }
        }
        pending.store(true, Ordering::SeqCst);
        self.posters.fetch_sub(1, Ordering::Release);
        true
    }

    #[inline(always)]
    pub fn pending(&self) -> bool {
        !self.head.load(Ordering::Acquire).is_null()
    }

    /// A later push either appears in this recheck or raises the flag itself.
    pub fn publish_pending(&self, pending: &AtomicBool, queued: bool) {
        pending.store(queued, Ordering::SeqCst);
        if !self.head.load(Ordering::SeqCst).is_null() {
            pending.store(true, Ordering::Relaxed);
        }
    }

    /// # Safety
    /// Only the running owner takes a batch, before retirement closes the mailbox.
    pub unsafe fn take(&self) -> Batch {
        let batch = self.head.swap(ptr::null_mut(), Ordering::Acquire);
        debug_assert!(batch != CLOSED, "a drain after retirement");
        Batch(batch)
    }

    /// # Safety
    /// The retiring owner holds the retirement lock and closes exactly once.
    pub unsafe fn close(&self) -> Batch {
        let batch = self.head.swap(CLOSED, Ordering::AcqRel);
        let mut spins = 0u32;
        while self.posters.load(Ordering::Acquire) != 0 {
            spins += 1;
            if spins < 64 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
            }
        }
        Batch(batch)
    }
}

/// Detached posts in reverse publication order.
#[must_use]
pub struct Batch(*mut Post);

impl Batch {
    /// Deliver the original posting order with no second allocation per refund.
    pub fn fold(self, mut deliver: impl FnMut(Refund)) {
        let mut head = self.0;
        let mut fifo = ptr::null_mut();
        while !head.is_null() {
            // SAFETY: the swap transferred the entire intrusive list to this batch.
            unsafe {
                let next = (*head).next;
                (*head).next = fifo;
                fifo = head;
                head = next;
            }
        }
        while !fifo.is_null() {
            // SAFETY: these distinct boxes came from the publishing workers.
            let post = unsafe { Box::from_raw(fifo) };
            fifo = post.next;
            deliver(post.refund);
        }
    }
}
