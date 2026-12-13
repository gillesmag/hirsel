//! How a release unit is cut into partitions and how many of them lower at
//! once, with the settings a test puts in their place.

use hirsel_llvm_lazy::ReleaseSchedule;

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

const PACKED_BOUND: usize = 16_000;
/// A regular packed chunk has at most 16k member instructions
/// (the normal release bound is 250k). Allow a fixed working set for the
/// projection, imported helpers, LLVM passes and one code generator even
/// for the smallest chunks. Indivisible large bodies keep the full share.
const PACKED_PEAK: u64 = 256 << 20;

/// The memory one compute partition takes at its peak, from construction
/// through `default<O2>` and object emission, at the bound
/// ([`hirsel_llvm_lazy::core::compute::COMPUTE_PARTITION_INSTRUCTIONS`]).
pub(crate) const COMPUTE_PARTITION_PEAK: u64 = 192 << 20;

/// An extra codegen worker can need 64 MiB in LLVM and a 16 MiB stack.
/// Matches the worker budget in the LLVM parts bridge.
const EXTRA_CODEGEN_PEAK: u64 = 80 << 20;

/// The partition count and maximum nested codegen width. Under a tight
/// data limit, LLVM's per-pool VmData check can't see the memory that the
/// other pipelines will need when they reach codegen.
pub(super) fn program_workers(bound: usize) -> impl FnOnce(Option<usize>) -> ReleaseSchedule {
    let (jobs, left) = budget();
    let limit = hirsel_guard::limit();
    move |oversized| {
        if bound == PACKED_BOUND
            && let (Some(large), Some(left)) = (oversized, left)
        {
            let schedule = packed_schedule(jobs, left, large);
            crate::meter::trace::count("LLVM partition workers", schedule.workers as u64);
            crate::meter::trace::count(
                "LLVM additional partition workers",
                schedule.grow_after.len() as u64,
            );
            crate::meter::trace::count(
                "LLVM codegen jobs per partition",
                schedule.codegen_jobs as u64,
            );
            return schedule;
        }
        let (workers, codegen) = program_width(jobs, limit, left);
        ReleaseSchedule::fixed(workers, codegen)
    }
}

/// A completed oversized projection gives back the difference between
/// its peak and a small projection's. Recompute the width at each such
/// boundary. An already running code generator cannot give up a thread,
/// so a growing pool spends its spare memory on partition workers alone.
fn packed_schedule(jobs: usize, left: u64, large: usize) -> ReleaseSchedule {
    let (workers, codegen) = packed_width(jobs, left, large);
    let mut schedule = ReleaseSchedule::fixed(workers, codegen);
    let mut width = workers;
    for done in 1..=large {
        if width == jobs {
            break;
        }
        let (next, _) = packed_width(jobs, left, large - done);
        if next > width {
            schedule.grow_after.push(done);
            schedule.codegen_jobs = 1;
            width = next;
        }
    }
    schedule
}

/// The largest partitions start together. Reserve for all the oversized
/// bodies that could run at once before filling the remaining slots with
/// small projections. Give parallelism to independent optimizers first,
/// then split any unused memory equally across their codegen pools.
fn packed_width(jobs: usize, left: u64, large: usize) -> (usize, usize) {
    let full = large.min(width(jobs, Some(left), PARTITION_PEAK));
    let spare = left.saturating_sub(full as u64 * PARTITION_PEAK);
    let small = if full == large {
        (jobs - full).min((spare / PACKED_PEAK) as usize)
    } else {
        0
    };
    let workers = full + small;
    if workers == 0 {
        return (1, 1);
    }
    let spare = spare - small as u64 * PACKED_PEAK;
    let extra = spare / EXTRA_CODEGEN_PEAK / workers as u64;
    (workers, (jobs / workers).min(1 + extra as usize))
}

fn program_width(jobs: usize, limit: Option<u64>, left: Option<u64>) -> (usize, usize) {
    let workers = width(jobs, left, PARTITION_PEAK);
    let Some(left) = left.filter(|_| limit.is_some_and(|cap| cap < hirsel_guard::DEFAULT_LIMIT))
    else {
        return (workers, jobs);
    };
    let spare = left.saturating_sub(workers as u64 * PARTITION_PEAK);
    let extra = spare / EXTRA_CODEGEN_PEAK / workers as u64;
    (workers, (jobs / workers).min(1 + extra as usize))
}

pub(crate) fn compute_partition_workers() -> usize {
    workers(COMPUTE_PARTITION_PEAK)
}

/// What the release std prebuild keeps beside its module workers: the
/// calling thread's run of generated objects before it puts and commits
/// them, LLVM code generation threads, and allocator slack. Without it, 8
/// workers at [`PARTITION_PEAK`] took the whole 3.7 GiB a 4 GiB limit left
/// the platform pack, and LLVM failed to allocate.
pub(crate) const STD_MODULE_RESERVE: u64 = 1 << 30;

/// How many release std modules lower, optimise and generate at once. A
/// module is cut at the partition bound, so it peaks at [`PARTITION_PEAK`]
/// like a partition, in the memory left beyond [`STD_MODULE_RESERVE`].
pub(crate) fn std_module_workers() -> usize {
    let (jobs, left) = budget();
    std_module_width(jobs, left)
}

fn std_module_width(jobs: usize, left: Option<u64>) -> usize {
    width(
        jobs,
        left.map(|left| left.saturating_sub(STD_MODULE_RESERVE)),
        PARTITION_PEAK,
    )
}

fn workers(peak: u64) -> usize {
    let (jobs, left) = budget();
    width(jobs, left, peak)
}

fn budget() -> (usize, Option<u64>) {
    let jobs = hirsel_guard::jobs();
    let left = hirsel_guard::limit()
        .map(|limit| limit.saturating_sub(hirsel_guard::data_used().unwrap_or(0)));
    #[cfg(any(test, feature = "native-test-fixtures"))]
    let (jobs, left) = (
        RELEASE_JOBS.get().unwrap_or(jobs),
        RELEASE_BUDGET.get().or(left),
    );
    (jobs, left)
}

fn width(jobs: usize, left: Option<u64>, peak: u64) -> usize {
    let held = left.map_or(usize::MAX, |left| {
        usize::try_from(left / peak).unwrap_or(usize::MAX)
    });
    jobs.min(held).max(1)
}

pub(super) fn partition_bound(packed: bool) -> usize {
    #[cfg(any(test, feature = "native-test-fixtures"))]
    if let Some(bound) = RELEASE_PARTITION.get() {
        return bound;
    }
    let bound = hirsel_llvm_lazy::core::partition_instructions();
    if packed && !hirsel_core_ids::dev_diag::DevDiag::LlvmPartitionInstructions.is_set() {
        // Keep changes in the set of residual library specializations local
        // to small chunks when compiling consecutive members of a stack.
        bound.min(PACKED_BOUND)
    } else {
        bound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_workers_fund_large_bodies_before_small_projections_and_codegen() {
        let left = PARTITION_PEAK + 3 * PACKED_PEAK;
        assert_eq!(packed_width(32, left, 1), (4, 1));
        assert_eq!(packed_width(32, left - 1, 1), (3, 2));
        assert_eq!(packed_width(32, left, 0), (4, 1));
        assert_eq!(packed_width(32, left, 3), (2, 2));
        assert_eq!(packed_width(2, left, 1), (2, 1));
        assert_eq!(packed_width(32, PACKED_PEAK - 1, 0), (1, 1));
        assert_eq!(packed_width(32, 0, 0), (1, 1));
        assert_eq!(packed_width(32, 0, 1), (1, 1));
    }

    #[test]
    fn oversized_reservations_fund_small_workers_only_after_completion() {
        let fourth = PARTITION_PEAK + 3 * PACKED_PEAK;
        let fifth = 5 * PACKED_PEAK;
        for (left, after) in [
            (fourth - 1, vec![2]),
            (fourth, vec![1]),
            (fifth - 1, vec![1]),
            (fifth, vec![1, 2]),
        ] {
            let schedule = packed_schedule(8, left, 2);
            assert_eq!(schedule.workers, 3);
            assert_eq!(schedule.grow_after, after);
            assert_eq!(schedule.codegen_jobs, 1);
        }
        // Compare every transition with a direct sum over possible live
        // workers, including queues longer than the initial width.
        for jobs in 1..=8 {
            for large in 0..=10 {
                for left in (0..=4096).step_by(13).map(|mib| mib << 20) {
                    let schedule = packed_schedule(jobs, left, large);
                    for done in 0..=large {
                        let width = schedule.workers
                            + schedule.grow_after.iter().filter(|&&at| at <= done).count();
                        let fits = |workers: usize| {
                            (0..workers)
                                .map(|i| {
                                    if i < large - done {
                                        PARTITION_PEAK
                                    } else {
                                        PACKED_PEAK
                                    }
                                })
                                .sum::<u64>()
                                + workers as u64
                                    * (schedule.codegen_jobs - 1) as u64
                                    * EXTRA_CODEGEN_PEAK
                                <= left
                        };
                        let expected = (1..=jobs).rev().find(|&n| fits(n)).unwrap_or(1);
                        assert_eq!(width, expected, "{schedule:?}, {left}, {large}, {done}");
                        assert!(width * schedule.codegen_jobs <= jobs);
                    }
                }
            }
        }
    }

    #[test]
    fn program_workers_reserve_memory_for_sibling_llvm_pipelines() {
        let left = (2048 - 850) << 20;
        assert_eq!(program_width(32, Some(2 << 30), Some(left)), (2, 2));
        assert_eq!(
            program_width(32, Some(2 << 30), Some(2 * PARTITION_PEAK)),
            (2, 1)
        );
        assert_eq!(
            program_width(32, Some(2 << 30), Some(PARTITION_PEAK / 2)),
            (1, 1)
        );
        assert_eq!(program_width(32, None, None), (32, 32));
        assert_eq!(
            program_width(32, Some(hirsel_guard::DEFAULT_LIMIT), Some(left)),
            (2, 32)
        );
    }

    #[test]
    fn std_module_workers_keep_the_reserve() {
        const MIB: u64 = 1 << 20;
        assert_eq!(std_module_width(32, Some((4096 - 370) * MIB)), 6);
        assert_eq!(std_module_width(32, None), 32);
        assert_eq!(std_module_width(32, Some(STD_MODULE_RESERVE)), 1);
        for left in (0..16 << 10).step_by(37).map(|mib| mib * MIB) {
            let width = std_module_width(32, Some(left));
            assert!(
                width == 1 || width as u64 * PARTITION_PEAK + STD_MODULE_RESERVE <= left,
                "{width} workers in {left} bytes"
            );
        }
    }
}
