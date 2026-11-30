//! Pool callbacks: the tied scheduler reaches the unit pool only through
//! these, so an executable that never enables the pool keeps none of it.
use super::host_calls::{HostCall, run_off_slot};
use super::{
    POOL, Pool, Ready, SharedMemory, cur, park_unit, pool_memory, reply, wake_unit,
    yield_unit_if_needed,
};
use std::sync::OnceLock;

pub(super) struct PoolHooks {
    pub(super) memory: fn() -> Option<&'static dyn SharedMemory>,
    pub(super) heap: fn() -> std::sync::Arc<hirsel_rt_kernel::task_heap::Heap>,
    pub(super) alone: fn() -> *const crate::tasks::Alone,
    pub(super) park: fn(Option<u64>),
    pub(super) maybe_yield: fn(),
    pub(super) off_slot: fn(HostCall, &mut (dyn FnMut() + Send)) -> bool,
    pub(super) take_ready: fn(&mut dyn FnMut(u64, Ready)),
    pub(super) file_poller: fn() -> Option<&'static hirsel_core_net::Poller>,
    pub(super) file_request: unsafe fn(hirsel_core_net::FileEntry) -> std::io::Result<i32>,
}

static POOL_HOOKS: OnceLock<PoolHooks> = OnceLock::new();

pub(super) fn install_pool(pool: Pool) -> Result<(), String> {
    let _ = POOL_HOOKS.set(PoolHooks {
        memory: pool_memory,
        heap: || {
            // SAFETY: the caller is executing this Unit's turn.
            unsafe { (*cur()).local() }
                .heap
                .get_or_init(crate::task_heap::new_heap)
                .clone()
        },
        alone: || {
            // SAFETY: the caller holds the running Unit through its callback.
            unsafe { (*cur()).local() }
                .alone
                .get_or_init(|| crate::tasks::Alone::new(hirsel_rt_kernel::unit::current_key()))
        },
        park: park_unit,
        maybe_yield: yield_unit_if_needed,
        off_slot: run_off_slot,
        take_ready: super::poll::take_ready,
        file_poller: reply::current_file_poller,
        file_request: reply::file_request_pool,
    });
    hirsel_rt_kernel::extent::install_stock(|| {
        pool_memory().map(|memory| memory as &dyn hirsel_rt_kernel::extent::HeapStock)
    });
    hirsel_rt_kernel::unit::install_wake(hirsel_rt_kernel::unit::Wake {
        unit: wake_unit,
        spin_peer: |key, ready| super::spin_connection(key, ready),
        park_receiver: || park_unit(None),
        stop: super::host_calls::wake_execution,
    });
    // Publish the stop callback before the pool can be observed by another thread.
    POOL.set(pool)
        .map_err(|_| "untied pool already installed".to_owned())
}

// A launcher installs these callbacks before any worker starts. A tied
// scheduler does not name the pool's records or queues through its wait path.
pub(super) fn pool_hooks() -> &'static PoolHooks {
    POOL_HOOKS.get().unwrap()
}

pub(crate) fn take_xready(mut each: impl FnMut(u64, Ready)) {
    (pool_hooks().take_ready)(&mut each);
}

/// The stacks the tied scheduler shares with the installed unit pool.
pub(crate) struct PoolStacks;
pub(crate) type Stock = hirsel_rt_kernel::fiber::stock::Stock<PoolStacks>;

impl hirsel_rt_kernel::fiber::stock::PoolStacks for PoolStacks {
    #[inline]
    fn memory() -> Option<&'static dyn hirsel_rt_kernel::fiber::stock::StackStock> {
        super::memory().map(|memory| memory as _)
    }
}
