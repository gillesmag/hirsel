//! Pool callbacks: the tied scheduler reaches the unit pool only through
//! these, so an executable that never enables the pool keeps none of it.
use super::host_calls::{HostCall, run_off_slot, run_off_slot_charged};
use super::{Pool, Ready, SharedMemory, park_unit, reply, wake_unit, yield_unit_if_needed};
use crate::{run_stop::Stop, unit::ledger::charge::Held};
use std::sync::{Arc, OnceLock};

pub(super) static POOL: std::sync::Mutex<Option<Arc<Pool>>> = std::sync::Mutex::new(None);

pub(super) fn installed_pool() -> Option<Arc<Pool>> {
    POOL.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

#[expect(clippy::expect_used, reason = "a running Unit has its pool")]
pub fn pool() -> Arc<Pool> {
    installed_pool().expect("running Unit pool")
}
pub fn memory() -> Option<Arc<dyn SharedMemory>> {
    super::untied().then(|| (pool_hooks().memory)()).flatten()
}

fn pool_memory() -> Option<Arc<dyn SharedMemory>> {
    let p = installed_pool()?;
    (!p.stop.load(std::sync::atomic::Ordering::Acquire))
        .then(|| p.memory.clone() as Arc<dyn SharedMemory>)
}

pub(super) struct PoolHooks {
    pub(super) memory: fn() -> Option<Arc<dyn SharedMemory>>,
    pub(super) heap: fn() -> std::sync::Arc<crate::task_heap::Heap>,
    pub(super) alone: fn() -> *const crate::tasks::Alone,
    pub(super) park: fn(Option<u64>),
    pub(super) maybe_yield: fn(),
    pub(super) off_slot: fn(HostCall, &mut (dyn FnMut() + Send)) -> bool,
    pub(super) off_slot_charged: fn(Held, &mut (dyn FnMut() + Send)) -> Result<(), Stop>,
    pub(super) abandon_charged_call: fn(),
    pub(super) has_ready: fn() -> bool,
    pub(super) take_ready: fn(&mut dyn FnMut(u64, Ready)),
    pub(super) file_poller: fn() -> Option<Arc<hirsel_rt_reactor::Poller>>,
    pub(super) file_request: unsafe fn(hirsel_rt_reactor::FileEntry) -> std::io::Result<i32>,
}

static POOL_HOOKS: OnceLock<PoolHooks> = OnceLock::new();

pub fn install_pool(pool: Pool) -> Result<(), String> {
    let _ = POOL_HOOKS.set(PoolHooks {
        memory: pool_memory,
        heap: || {
            // SAFETY: the caller is executing this Unit's turn.
            unsafe { (*super::cur()).local() }
                .heap
                .get_or_init(crate::task_heap::executing::new_heap)
                .clone()
        },
        alone: || {
            // SAFETY: the caller holds the running Unit through its callback.
            unsafe { (*super::cur()).local() }
                .alone
                .get_or_init(|| crate::tasks::Alone::new(crate::unit::current_key()))
        },
        park: park_unit,
        maybe_yield: yield_unit_if_needed,
        off_slot: run_off_slot,
        off_slot_charged: run_off_slot_charged,
        abandon_charged_call: || {
            // SAFETY: only the current Unit may tear down its guest stacks.
            if let Some(unit) = unsafe { super::cur().as_ref() }
                && let Some(call) = unit.take_charged_call()
            {
                call.abandon(&self::pool());
            }
        },
        has_ready: super::poll::has_ready,
        take_ready: super::poll::take_ready,
        file_poller: reply::current_file_poller,
        file_request: reply::file_request_pool,
    });
    crate::extent::install_stock(|| {
        pool_memory().map(|memory| memory as Arc<dyn crate::extent::HeapStock>)
    });
    crate::unit::install_wake(crate::unit::Wake {
        unit: wake_unit,
        spin_peer: |key, ready| super::spin_connection(key, ready),
        park_receiver: || park_unit(None),
        stop: super::host_calls::wake_execution,
    });
    // Publish the stop callback before the pool can be observed by another thread.
    let mut slot = POOL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if slot.is_some() {
        return Err("untied pool already installed".into());
    }
    pool.pollers.publish();
    *slot = Some(Arc::new(pool));
    Ok(())
}

// A launcher installs these callbacks before any worker starts. A tied
// scheduler does not name the pool's records or queues through its wait path.
#[expect(clippy::unwrap_used, reason = "launch installs the hooks")]
pub fn pool_hooks() -> &'static PoolHooks {
    POOL_HOOKS.get().unwrap()
}

pub fn has_xready() -> bool {
    (pool_hooks().has_ready)()
}

pub fn take_xready(mut each: impl FnMut(u64, Ready)) {
    (pool_hooks().take_ready)(&mut each);
}

/// The stacks the tied scheduler shares with the installed unit pool.
pub struct PoolStacks;
pub type Stock = crate::fiber::stock::Stock<PoolStacks>;

impl crate::fiber::stock::PoolStacks for PoolStacks {
    #[inline]
    fn memory() -> Option<Arc<dyn crate::fiber::stock::StackStock>> {
        super::memory().map(|memory| memory as _)
    }
}

/// Drain a borrowed helper before releasing the task stacks of a stopped run.
pub(crate) fn abandon_charged_call() {
    if super::untied() {
        (pool_hooks().abandon_charged_call)();
    }
}
