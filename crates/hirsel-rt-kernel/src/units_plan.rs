//! Fund the untied scheduler's resources before it starts any units.
use super::Unit;
pub use crate::host::envelope::HostEnvelope;
use crate::host::envelope::{HAS_IO_URING, min_limit};
use hirsel_rt_reactor::{Fallback, RESERVED_UNIT, ReactorPlan, UdpBackend, ready::Event};

pub const KIB: usize = 1024;
pub const MIB: usize = KIB * KIB;
const THREAD_HEADROOM: usize = 4;
/// The heap-held run of a parked Unit, as the plan charges it.
const PARKED_RUN_BYTES: usize = 2 * KIB;
/// The most Units that may be off the CPU on a stack at once (PACK-18),
/// where the host's envelope allows that many.
const STACKFUL_UNITS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReactorChoice {
    Auto,
    /// Readiness pollers, and why.
    Readiness(Fallback),
    IoUring,
}

impl ReactorChoice {
    pub(super) fn configured() -> std::io::Result<Self> {
        Ok(match hirsel_rt_reactor::udp_backend()? {
            UdpBackend::IoUring if HAS_IO_URING => Self::IoUring,
            UdpBackend::Auto if HAS_IO_URING => Self::Auto,
            _ => Self::Readiness(Fallback::Planned),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UntiedPlan {
    pub(super) initial_units: usize,
    pub(super) workers: usize,
    pub(super) root_limit: u64,
    pub worker_stack_bytes: usize,
    pub host_stack_bytes: usize,
    pub memory_stack_bytes: usize,
    pub unit_stack_bytes: usize,
    /// Units that may wait or sit queued while they hold a stack.
    pub stackful_units: usize,
    pub logical_units_hint: u64,
    pub max_units: u32,
    pub(super) physical_unit_limit: bool,
    pub host_thread_capacity: usize,
    pub max_host_threads: usize,
    pub(super) kept_host_threads: usize,
    pub reserved_system_threads: usize,
    pub(super) host_idle_ms: u64,
    pub reactor: ReactorPlan,
    pub retained_bytes: usize,
    pub reclaim_bytes: usize,
    pub reclaim_slots: usize,
    pub ready_scratch_bytes: usize,
    pub(super) idle_release_ms: u64,
    pub(super) fixed_memory_bytes: usize,
    pub pinned_ring_bytes: usize,
    pub fixed_threads: usize,
}

fn reactor_plan(
    w: usize,
    host: HostEnvelope,
    choice: ReactorChoice,
    foreign_threads: usize,
) -> Result<(ReactorPlan, usize, usize), String> {
    let readiness = |why| (ReactorPlan::readiness(why), 0, 0);
    if let ReactorChoice::Readiness(why) = choice {
        return Ok(readiness(why));
    }

    let page = host.page_bytes;
    let round = |bytes: usize| bytes.div_ceil(page) * page;
    let Some((mut reactor, pinned)) = [128, 64, 32].into_iter().find_map(|batch| {
        let plan = ReactorPlan::for_batch(batch);
        let ring = |cq| round(cq as usize * 16) + page + round(plan.sq_entries as usize * 64);
        // Each ring's provided-buffer ring: the kernel pins its entries, and
        // the receive buffers behind them are ordinary memory.
        let entries = round(plan.recv_buffers as usize * 16);
        let buffers = round(plan.recv_buffers as usize * plan.recv_buffer_bytes as usize);
        let pinned = w
            * (ring(plan.readiness_cq)
                + ring(plan.completion_cq)
                + ring(plan.sq_entries)
                + entries);
        host.memlock_limit
            .is_none_or(|m| pinned as u64 <= m / 2)
            .then_some((plan, pinned + w * buffers))
    }) else {
        return match choice {
            ReactorChoice::IoUring => Err(format!(
                "untied plan for {w} workers exceeds RLIMIT_MEMLOCK"
            )),
            _ => Ok(readiness(Fallback::Memlock)),
        };
    };

    let base = w + 1 + THREAD_HEADROOM + foreign_threads;
    if let Some(limit) = host.thread_limit {
        if base + 2 * w + 1 > limit {
            return match choice {
                ReactorChoice::IoUring => Err(format!(
                    "untied io_uring plan for {w} workers exceeds pids.max/RLIMIT_NPROC ({limit})"
                )),
                _ => Ok(readiness(Fallback::Memlock)),
            };
        }
        if base + 3 * w + (2 * w).min(4) > limit {
            reactor.iowq_bounded = 1;
        }
    }
    let io_workers = w * (reactor.iowq_bounded + reactor.iowq_unbounded) as usize;
    Ok((reactor, pinned, io_workers))
}

impl UntiedPlan {
    pub fn derive(
        k: usize,
        w: usize,
        root_limit: u64,
        host: HostEnvelope,
        choice: ReactorChoice,
    ) -> Result<Self, String> {
        Self::with_foreign(k, w, root_limit, host, choice, Default::default())
    }

    pub(super) fn with_foreign(
        k: usize,
        w: usize,
        root_limit: u64,
        host: HostEnvelope,
        choice: ReactorChoice,
        foreign: crate::foreign::Reservation,
    ) -> Result<Self, String> {
        if k > RESERVED_UNIT as usize || w == 0 || w > usize::MAX / (4 * MIB) {
            return Err(format!("invalid untied plan for {k} roots and {w} workers"));
        }
        let page = host.page_bytes;
        let worker_stack = MIB;
        let host_stack = MIB;
        let memory_stack = 256 * KIB;
        let unit_stack = MIB;
        let commit = crate::fiber::commit_for_page(page);
        let (reactor, pinned, io_workers) = reactor_plan(w, host, choice, foreign.threads)?;
        let fixed_threads = w + 1 + io_workers + foreign.threads;
        let occupied = fixed_threads + THREAD_HEADROOM;
        if let Some(limit) = host.thread_limit
            && occupied + 1 > limit
        {
            return Err(format!(
                "untied plan for {w} workers needs {fixed_threads} fixed threads and {} spare, pids.max/RLIMIT_NPROC allows {limit}",
                THREAD_HEADROOM + 1
            ));
        }

        let poll_events = w * (2 * reactor.poll_batch as usize) * size_of::<Event>();
        let stack_total = |bytes: usize| {
            bytes
                .checked_add(foreign.stack_bytes)
                .ok_or_else(|| "foreign helpers: combined stack reservations overflow".to_owned())
        };
        let fixed_memory =
            stack_total(w * (worker_stack + commit + page) + memory_stack + pinned + poll_events)?;
        let fixed_physical =
            stack_total(w * (2 * commit + page) + 64 * KIB + pinned + poll_events)?;
        for (limit, bytes, name) in [
            (host.address_space_limit, fixed_memory, "RLIMIT_AS"),
            (host.memory_limit, fixed_physical, "memory.max/RLIMIT_DATA"),
        ] {
            if let Some(limit) = limit
                && bytes as u64 > limit
            {
                return Err(format!(
                    "untied plan for {w} workers needs {bytes} bytes, {name} allows {limit}"
                ));
            }
        }

        let memory_left = host
            .memory_limit
            .map(|m| m.saturating_sub(fixed_physical as u64) as usize);
        let address_left = host
            .address_space_limit
            .map(|a| a.saturating_sub(fixed_memory as u64) as usize);
        let memory_threads = address_left
            .map(|a| a / (4 * host_stack))
            .or_else(|| memory_left.map(|m| m / (8 * 128 * KIB)));
        let host_thread_capacity = host.thread_limit.map_or(usize::MAX, |t| t - occupied);
        let max_host_threads = (8 * w)
            .clamp(16, 256)
            .min(host_thread_capacity)
            .min(memory_threads.unwrap_or(usize::MAX))
            .max(1);
        // A Unit that waits on a stack holds its turn stack and its run's
        // task stack. The budget takes at most a quarter of the envelope, and
        // every root is one such Unit.
        let stackful_units = min_limit(
            memory_left.map(|m| m / 4 / (2 * commit)),
            address_left.map(|a| a / 4 / (2 * (unit_stack + page))),
        )
        .unwrap_or(usize::MAX)
        .min(STACKFUL_UNITS)
        .max(k);
        let memory_left = memory_left.map(|m| m.saturating_sub(stackful_units * 2 * commit));
        let address_left =
            address_left.map(|a| a.saturating_sub(stackful_units * 2 * (unit_stack + page)));
        // A parked Unit holds no stack (PACK-18): its record and its run's
        // heap state are all it is charged.
        let physical_units = min_limit(
            memory_left.map(|m| m / (size_of::<Unit>() + PARKED_RUN_BYTES)),
            address_left.map(|a| a / (size_of::<Unit>() + PARKED_RUN_BYTES)),
        )
        .unwrap_or(usize::MAX);
        if physical_units < k {
            return Err(format!(
                "untied plan for {k} roots fits only {physical_units} units in the host memory envelope"
            ));
        }
        // Replay starts historical streams together and flow can use extra
        // engine units, so the per-helper charge only sizes the directory.
        let logical_units_hint = (k as u64).saturating_add(root_limit / 288);
        let max_units = physical_units.min(RESERVED_UNIT as usize) as u32;
        let physical_unit_limit = physical_units < RESERVED_UNIT as usize;

        let scale = host.memory_limit.map_or(root_limit, |m| root_limit.min(m));
        let worker_retention = (64 * MIB)
            .saturating_add((16 * MIB).saturating_mul(w))
            .min(256 * MIB);
        let host_retention = memory_left.map_or(usize::MAX, |m| m / 4);
        let retained = ((scale / 8) as usize)
            .clamp(2 * MIB, worker_retention)
            .min(host_retention);
        let retained = retained / page * page;
        let reclaim = if retained == 0 {
            0
        } else {
            (retained / 4).max(2 * unit_stack).min(host_retention / 2)
        };
        let reclaim_slots = if reclaim == 0 {
            0
        } else {
            (reclaim / crate::heap::SLAB).clamp(64, 4096)
        };
        Ok(Self {
            initial_units: k,
            workers: w,
            root_limit,
            worker_stack_bytes: worker_stack,
            host_stack_bytes: host_stack,
            memory_stack_bytes: memory_stack,
            unit_stack_bytes: unit_stack,
            stackful_units,
            logical_units_hint,
            max_units,
            physical_unit_limit,
            host_thread_capacity,
            max_host_threads,
            kept_host_threads: (2 * w).min(max_host_threads).min(16),
            reserved_system_threads: if max_host_threads >= 4 { 2 } else { 0 },
            host_idle_ms: 10_000,
            reactor,
            retained_bytes: retained,
            reclaim_bytes: reclaim,
            reclaim_slots,
            ready_scratch_bytes: 2
                * reactor.poll_batch as usize
                * size_of::<crate::readiness::arms::ReadyArm>(),
            idle_release_ms: 100,
            fixed_memory_bytes: fixed_memory,
            pinned_ring_bytes: pinned,
            fixed_threads,
        })
    }
}
