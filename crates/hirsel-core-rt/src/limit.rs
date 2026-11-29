//! Scheduler notifications for each task-local limit table.
use hirsel_rt_kernel::region;
pub(crate) struct Scheduler;
pub(crate) static OPERATIONS: &dyn hirsel_rt_kernel::funding::Operations = &Scheduler;
impl Scheduler {
    pub(crate) fn root(capacity: u64) -> hirsel_rt_kernel::funding::Funding {
        // SAFETY: the runtime owns dispatch and lends the table only to the active unit.
        unsafe { hirsel_rt_kernel::funding::Funding::root(capacity, &OPERATIONS) }
    }
}

impl hirsel_rt_kernel::funding::Operations for Scheduler {
    #[cfg(feature = "prof")]
    fn exit_scope(&self, slot: usize, available: u64) {
        crate::mem_prof::slot(slot, available);
        crate::mem_prof::scope_exit(0);
    }
    #[cfg(any(test, feature = "charge-observation", feature = "prof"))]
    fn object_allocated(&self, pointer: *const u8, bytes: usize, _cell: bool) {
        #[cfg(any(test, feature = "charge-observation"))]
        crate::peak::allocated(pointer, bytes);
        #[cfg(feature = "prof")]
        crate::mem_prof::alloc(
            pointer,
            bytes,
            if _cell {
                crate::mem_prof::Backing::CauseCell
            } else {
                crate::mem_prof::Backing::Block
            },
        );
    }
    #[cfg(any(test, feature = "charge-observation", feature = "prof"))]
    fn object_freed(&self, pointer: *const u8, bytes: usize, _profiled: bool) {
        #[cfg(any(test, feature = "charge-observation"))]
        crate::peak::deallocated(pointer);
        #[cfg(feature = "prof")]
        if _profiled {
            crate::mem_prof::free(pointer, bytes);
        }
    }
    #[cfg(any(test, feature = "charge-observation", feature = "prof"))]
    fn region_refill(&self, region: &region::Region, pointer: *const u8, bytes: usize) {
        #[cfg(any(test, feature = "charge-observation"))]
        crate::peak::region_refill(region, bytes);
        #[cfg(feature = "prof")]
        crate::mem_prof::region_refill(region, pointer, bytes);
    }
    #[cfg(feature = "prof")]
    fn region_suspend(&self, region: &region::Region) {
        crate::mem_prof::region_suspend(region);
    }
    #[cfg(feature = "prof")]
    fn region_resume(&self, address: usize) {
        crate::mem_prof::region_resume(address);
    }
    #[cfg(feature = "prof")]
    fn region_free(&self, pointer: *const u8, bytes: usize) {
        crate::mem_prof::free(pointer, bytes);
    }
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
#[path = "pooled_funding_tests.rs"]
mod pooled_funding_tests;
#[cfg(test)]
#[path = "limit_refund_tests.rs"]
mod refund_tests;

#[cfg(test)]
#[path = "limit_bound_tests.rs"]
mod bound_tests;

#[inline]
pub(crate) fn limit_enter(
    task: &mut hirsel_rt_kernel::Context,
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
