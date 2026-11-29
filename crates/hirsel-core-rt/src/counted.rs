//! Ordered Arc events at the scheduler boundary.
use std::ptr::NonNull;
/// # Safety
/// The emitter initializes a newly allocated PLAIN or GRAPH node, count at 0 and payload at 8.
pub unsafe fn initialize(node: NonNull<u8>, arc: bool) {
    // SAFETY: node has fresh aligned storage for one count word.
    unsafe {
        if arc {
            crate::tasks::before_commit();
        }
        node.cast::<u64>().as_ptr().write(1);
        if arc {
            crate::tasks::event(crate::tasks::ARC_NEW, 0, 1);
        }
    }
}

/// # Safety
/// The caller holds a live holder. Rc operations are task-local; Arc operations
/// occur in the provider's event order. Payload mutation remains forbidden.
#[inline]
pub unsafe fn share(node: NonNull<u8>, arc: bool) {
    // SAFETY: a live holder keeps the initialized count word alive, and only
    // the thread running its unit touches it (CONC-2: an Arc is not cross).
    unsafe {
        if arc {
            crate::tasks::before_commit();
        }
        let count = &mut *node.cast::<u64>().as_ptr();
        // A wrap stops the run before any holder reads the wrapped word.
        *count = count
            .checked_add(1)
            .unwrap_or_else(|| hirsel_rt_kernel::run_stop::stop_static(b"CountOverflow"));
        if arc {
            crate::tasks::event_committed(crate::tasks::ARC_SHARE, 0, *count);
        }
    }
}

/// # Safety
/// The caller holds a live holder and meets share's task/event discipline.
/// A true result transfers exclusive payload custody; the caller moves it out
/// and frees the node. A false result leaves the original holder unchanged.
#[inline]
pub unsafe fn try_unwrap(node: NonNull<u8>, arc: bool) -> bool {
    // SAFETY: the caller's holder pins the initialized count word.
    unsafe {
        if arc {
            crate::tasks::before_commit();
        }
        let unique = node.cast::<u64>().as_ptr().read() == 1;
        if arc {
            crate::tasks::event_committed(crate::tasks::ARC_UNWRAP, 0, u64::from(unique));
        }
        unique
    }
}

/// Consume one holder, returning whether the emitter must run last-release glue.
/// # Safety
/// A live holder is transferred under the Rc/Arc event discipline.
#[inline(always)]
pub unsafe fn decrement(node: NonNull<u8>, arc: bool) -> bool {
    // SAFETY: the transferred holder keeps this node's initialized count alive.
    unsafe {
        if arc {
            crate::tasks::before_commit();
        }
        let count = &mut *node.cast::<u64>().as_ptr();
        *count = count.wrapping_sub(1);
        let last = *count == 0;
        if arc {
            crate::tasks::event_committed(crate::tasks::ARC_RELEASE, 0, u64::from(last));
        }
        last
    }
}
