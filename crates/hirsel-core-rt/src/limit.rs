//! Scheduler notifications for each task-local limit table.
pub(crate) struct Scheduler;
impl Scheduler {
    pub(crate) fn root(capacity: u64) -> hirsel_rt_kernel::funding::Funding {
        // SAFETY: the runtime owns dispatch and lends the table only to the active unit.
        unsafe { hirsel_rt_kernel::funding::Funding::root(capacity, &Self) }
    }
}

impl hirsel_rt_kernel::funding::Operations for Scheduler {
    fn refused(&self, requested: u64, available: u64) -> hirsel_rt_kernel::limit::Capacity {
        crate::tasks::capacity_refused(requested, available)
    }
    fn record_refund(&self, owner: u64, amount: u64) {
        crate::tasks::record_refund(owner, amount);
    }
    fn poll_after_refund(&self) {
        crate::tasks::poll_after_refund();
    }
    #[cfg(feature = "record")]
    fn before_commit(&self) {
        crate::tasks::before_commit();
    }
    #[cfg(feature = "prof")]
    fn slot(&self, slot: usize, available: u64) {
        crate::mem_prof::slot(slot, available);
    }
    #[cfg(feature = "prof")]
    fn forward(&self, original: usize, winner: usize) {
        crate::mem_prof::forward(original, winner);
    }
    #[cfg(any(test, feature = "charge-observation"))]
    fn sample(&self) {
        crate::peak::sample();
    }
    #[cfg(feature = "testing")]
    fn bound_depth(&self) -> usize {
        // SAFETY: the active task owns the admission sweep.
        unsafe { (*crate::tasks::current_context()).bound_depth }
    }
}

#[cfg(feature = "testing")]
#[path = "limit_inject.rs"]
mod inject;

#[cfg(test)]
#[path = "limit_refund_tests.rs"]
mod refund_tests;

#[cfg(test)]
#[path = "limit_bound_tests.rs"]
mod bound_tests;

#[inline]
pub(crate) fn limit_enter(
    task: &mut crate::Context,
    bytes: u64,
) -> Result<(), hirsel_rt_kernel::limit::Capacity> {
    let result = if let Some(slot) = task.current.reusable_slot() {
        // No operation between selecting and consuming the slot can suspend
        // on success. A refused admission does not consume the selected slot.
        let result = unsafe { task.current.enter_reused(bytes, slot) };
        if result.is_ok() {
            task.bound_depth = task.bound_depth.wrapping_add(1);
        }
        result
    } else {
        task.limit_enter(bytes)
    };
    #[cfg(feature = "prof")]
    crate::mem_prof::byte_scope(task.limit_record().addr(), bytes, result.as_ref().err());
    result
}
