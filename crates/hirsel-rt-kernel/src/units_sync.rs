//! The worker pool's synchronisation and sleeping calls, in one place. An
//! ordinary build re-exports the standard and libc items themselves, so the
//! pool compiles to the same code as when it named them directly. A test
//! build swaps in the interleaving checker's stand-ins, which make every call
//! a scheduling point inside a checker run and pass straight through outside
//! one (see `units_check.rs`).
#[cfg(not(feature = "unit-check"))]
pub(crate) use crate::tasks::clock::monotonic_ns;
/// A slot's wait on its readiness set; an error reports no events.
#[cfg(not(feature = "unit-check"))]
#[inline(always)]
pub(crate) fn wait(
    handle: hirsel_rt_reactor::ready::Handle,
    events: &mut [hirsel_rt_reactor::ready::Event],
    timeout_ns: Option<u64>,
) -> usize {
    handle.wait(events, timeout_ns).unwrap_or(0)
}
#[cfg(not(feature = "unit-check"))]
#[inline(always)]
pub(crate) fn wake(waker: hirsel_rt_reactor::ready::Waker) {
    waker.wake()
}

#[cfg(feature = "unit-check")]
pub(crate) use super::check::seam::*;
