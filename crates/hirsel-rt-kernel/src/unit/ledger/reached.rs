//! The receiver owns these detached arrivals until their take. The newest
//! node links back to the oldest so one pointer owns the FIFO.
use super::{Arrival, ArrivalRef, Chain};
use std::ptr::{self, NonNull};

#[derive(Default)]
pub(super) struct Queue {
    tail: Option<NonNull<Arrival>>,
}

impl Queue {
    pub(super) fn is_empty(&self) -> bool {
        self.tail.is_none()
    }

    pub(super) fn push_back(&mut self, arrival: ArrivalRef) {
        let node = arrival.into_raw();
        // SAFETY: the owner has detached this node from its port. All other
        // nodes in the circle also belong exclusively to this queue.
        unsafe {
            if let Some(tail) = self.tail {
                (*node).next = (*tail.as_ptr()).next;
                (*tail.as_ptr()).next = node;
            } else {
                (*node).next = node;
            }
            self.tail = NonNull::new(node);
        }
    }

    pub(super) fn pop_front(&mut self) -> Option<ArrivalRef> {
        let tail = self.tail?.as_ptr();
        // SAFETY: a nonempty circle contains the oldest node at tail.next.
        unsafe {
            let node = (*tail).next;
            if node == tail {
                self.tail = None;
            } else {
                (*tail).next = (*node).next;
            }
            (*node).next = ptr::null_mut();
            Some(ArrivalRef::from_raw(node))
        }
    }

    pub(super) fn drain(&mut self) -> Chain {
        let Some(tail) = self.tail.take() else {
            return Chain(ptr::null_mut());
        };
        // SAFETY: opening the circle transfers the entire FIFO to Chain.
        unsafe {
            Chain(std::mem::replace(
                &mut (*tail.as_ptr()).next,
                ptr::null_mut(),
            ))
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        drop(self.drain());
    }
}
