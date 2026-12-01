//! The runtime's one thread park: wait for an unpark or a monotonic deadline.
//! It waits on the host's address wait (a futex on Linux, `os_sync` on Apple)
//! and stops with a static name on a refused wait. std's `park_timeout` reads
//! its clock through an `io::Error` unwrap, which links that error's Debug
//! formatter into every image.
use std::sync::Arc;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::{Acquire, Release};

const PARKED: u32 = u32::MAX;
const EMPTY: u32 = 0;
const NOTIFIED: u32 = 1;

/// One thread's wake token, as in `std::thread::park`: an unpark before the
/// park makes the next park return at once.
pub struct Parker {
    state: AtomicU32,
}

thread_local! {
    static CURRENT: Arc<Parker> = Arc::new(Parker::new());
}

/// The calling thread's parker, for the threads that wake it.
pub fn current() -> Arc<Parker> {
    CURRENT.with(Arc::clone)
}

/// Park the calling thread on its own parker. See [`Parker::park`].
pub fn park(deadline: Option<u64>) {
    CURRENT.with(|parker| parker.park(deadline));
}

impl Parker {
    pub const fn new() -> Self {
        Self {
            state: AtomicU32::new(EMPTY),
        }
    }

    /// Wait until an unpark, the monotonic `deadline` in nanoseconds, or a
    /// spurious wake. Callers re-check their condition and park again.
    pub fn park(&self, deadline: Option<u64>) {
        // NOTIFIED => EMPTY returns at once; EMPTY => PARKED waits.
        if self.state.fetch_sub(1, Acquire) == NOTIFIED {
            return;
        }
        wait(&self.state, deadline);
        // A swap, not a store: it acquires the unparker's release.
        self.state.swap(EMPTY, Acquire);
    }

    pub fn unpark(&self) {
        if self.state.swap(NOTIFIED, Release) == PARKED {
            wake(&self.state);
        }
    }
}

impl Default for Parker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "linux")]
fn wait(state: &AtomicU32, deadline: Option<u64>) {
    // FUTEX_WAIT_BITSET takes an absolute CLOCK_MONOTONIC deadline, the
    // scheduler's own clock, so no clock is read here.
    let at = deadline.map(|ns| libc::timespec {
        tv_sec: (ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (ns % 1_000_000_000) as libc::c_long,
    });
    // SAFETY: a live futex word and an optional live timespec.
    let r = unsafe {
        libc::syscall(
            libc::SYS_futex,
            state.as_ptr(),
            libc::FUTEX_WAIT_BITSET | libc::FUTEX_PRIVATE_FLAG,
            PARKED,
            at.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            std::ptr::null::<u32>(),
            !0u32,
        )
    };
    // SAFETY: this thread's errno.
    if r < 0
        && !matches!(
            unsafe { *super::sys::errno() },
            libc::EAGAIN | libc::EINTR | libc::ETIMEDOUT
        )
    {
        crate::run_stop::stop_static(b"HostPark");
    }
}

#[cfg(target_os = "linux")]
fn wake(state: &AtomicU32) {
    // SAFETY: a live futex word; waking one waiter never fails.
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            state.as_ptr(),
            libc::FUTEX_WAKE | libc::FUTEX_PRIVATE_FLAG,
            1,
        )
    };
}

#[cfg(target_vendor = "apple")]
fn wait(state: &AtomicU32, deadline: Option<u64>) {
    let address = state.as_ptr().cast();
    let size = size_of::<AtomicU32>();
    let none = libc::OS_SYNC_WAIT_ON_ADDRESS_NONE;
    // SAFETY: a live 4-byte wait word.
    let r = unsafe {
        match deadline {
            None => libc::os_sync_wait_on_address(address, PARKED.into(), size, none),
            Some(at) => {
                let timeout = at.saturating_sub(crate::tasks::clock::monotonic_ns());
                if timeout == 0 {
                    return;
                }
                libc::os_sync_wait_on_address_with_timeout(
                    address,
                    PARKED.into(),
                    size,
                    none,
                    libc::OS_CLOCK_MACH_ABSOLUTE_TIME,
                    timeout,
                )
            }
        }
    };
    // SAFETY: this thread's errno.
    if r < 0
        && !matches!(
            unsafe { *super::sys::errno() },
            libc::EINTR | libc::EFAULT | libc::ETIMEDOUT
        )
    {
        crate::run_stop::stop_static(b"HostPark");
    }
}

#[cfg(target_vendor = "apple")]
fn wake(state: &AtomicU32) {
    // SAFETY: a live 4-byte wait word; no waiter (ENOENT) is not a failure.
    unsafe {
        libc::os_sync_wake_by_address_any(
            state.as_ptr().cast(),
            size_of::<AtomicU32>(),
            libc::OS_SYNC_WAKE_BY_ADDRESS_NONE,
        )
    };
}
