//! How a release unit is cut into partitions and how many of them lower at
//! once, with the settings a test puts in their place.

#[cfg(test)]
std::thread_local! {
    pub(crate) static RELEASE_LOWERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The partition bound in place of [`partition_instructions`]: a test
    /// lowers a small unit in partitions.
    ///
    /// [`partition_instructions`]: hirsel_llvm_lazy::core::partition_instructions
    pub(crate) static RELEASE_PARTITION: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The jobs in place of [`hirsel_guard::jobs`], and the memory left in
    /// place of the limit's: a test builds a unit on one worker, on several,
    /// and on as many as a small budget holds.
    pub(crate) static RELEASE_JOBS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    pub(crate) static RELEASE_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// The most partitions any build lowered and optimised at once.
    pub(crate) static RELEASE_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The memory one partition takes at its peak, in the O3 pipeline: about
/// 450 MiB for a partition at the bound
/// ([`hirsel_llvm_lazy::core::partition_instructions`]). Code generation's
/// own workers hold far less (64 MiB each in `parts.cpp`).
pub(crate) const PARTITION_PEAK: u64 = 450 << 20;

/// How many partitions lower and optimise at once: the build's jobs, and no
/// more than the memory the limit leaves holds at [`PARTITION_PEAK`] each,
/// so a wide machine stays within the limit. Always at least one, which is
/// the serial build.
pub(super) fn partition_workers() -> usize {
    let jobs = hirsel_guard::jobs();
    let left = hirsel_guard::limit()
        .map(|limit| limit.saturating_sub(hirsel_guard::data_used().unwrap_or(0)));
    #[cfg(test)]
    let (jobs, left) = (
        RELEASE_JOBS.get().unwrap_or(jobs),
        RELEASE_BUDGET.get().or(left),
    );
    let held = left.map_or(usize::MAX, |left| {
        usize::try_from(left / PARTITION_PEAK).unwrap_or(usize::MAX)
    });
    jobs.min(held).max(1)
}

/// The size above which the direct release unit lowers in partitions
/// ([`hirsel_llvm_lazy::core::partition_instructions`]), or a test's.
pub(super) fn partition_bound() -> usize {
    #[cfg(test)]
    if let Some(bound) = RELEASE_PARTITION.get() {
        return bound;
    }
    hirsel_llvm_lazy::core::partition_instructions()
}
