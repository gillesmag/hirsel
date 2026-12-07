//! How a release unit is cut into partitions and how many of them lower at
//! once, with the settings a test puts in their place.

#[cfg(any(test, feature = "native-test-fixtures"))]
std::thread_local! {
    pub static RELEASE_LOWERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The partition bound in place of [`partition_instructions`]: a test
    /// lowers a small unit in partitions.
    ///
    /// [`partition_instructions`]: hirsel_llvm_lazy::core::partition_instructions
    pub static RELEASE_PARTITION: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The jobs in place of [`hirsel_guard::jobs`], and the memory left in
    /// place of the limit's: a test builds a unit on one worker, on several,
    /// and on as many as a small budget holds.
    pub static RELEASE_JOBS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    pub static RELEASE_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// The most partitions any build lowered and optimised at once.
    pub static RELEASE_PEAK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The memory one partition takes at its peak, in the O3 pipeline: about
/// 450 MiB for a partition at the bound
/// ([`hirsel_llvm_lazy::core::partition_instructions`]). Code generation's
/// own workers hold far less (64 MiB each in `parts.cpp`).
pub const PARTITION_PEAK: u64 = 450 << 20;

/// The memory one compute partition takes at its peak, from construction
/// through `default<O2>` and object emission, at the bound
/// ([`hirsel_llvm_lazy::core::compute::COMPUTE_PARTITION_INSTRUCTIONS`]) (V2 P3).
pub(crate) const COMPUTE_PARTITION_PEAK: u64 = 192 << 20;

/// How many partitions lower and optimise at once: the build's jobs, and no
/// more than the memory the limit leaves holds at [`PARTITION_PEAK`] each,
/// so a wide machine stays within the limit. Always at least one, which is
/// the serial build.
pub(super) fn partition_workers() -> usize {
    workers(PARTITION_PEAK)
}

/// [`partition_workers`] for a compute module's partitions, at
/// [`COMPUTE_PARTITION_PEAK`] each.
pub(crate) fn compute_partition_workers() -> usize {
    workers(COMPUTE_PARTITION_PEAK)
}

fn workers(peak: u64) -> usize {
    let jobs = hirsel_guard::jobs();
    let left = hirsel_guard::limit()
        .map(|limit| limit.saturating_sub(hirsel_guard::data_used().unwrap_or(0)));
    #[cfg(any(test, feature = "native-test-fixtures"))]
    let (jobs, left) = (
        RELEASE_JOBS.get().unwrap_or(jobs),
        RELEASE_BUDGET.get().or(left),
    );
    let held = left.map_or(usize::MAX, |left| {
        usize::try_from(left / peak).unwrap_or(usize::MAX)
    });
    jobs.min(held).max(1)
}

/// The size above which the direct release unit lowers in partitions
/// ([`hirsel_llvm_lazy::core::partition_instructions`]), or a test's.
pub(super) fn partition_bound() -> usize {
    #[cfg(any(test, feature = "native-test-fixtures"))]
    if let Some(bound) = RELEASE_PARTITION.get() {
        return bound;
    }
    hirsel_llvm_lazy::core::partition_instructions()
}
