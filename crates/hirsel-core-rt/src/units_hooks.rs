//! Pool callbacks: the tied scheduler reaches the unit pool only through
//! these, so an executable that never enables the pool keeps none of it.
use super::host_calls::{HostCall, run_off_slot};
use super::{
    POOL, Pool, Ready, SharedMemory, cur, park_unit, pool_memory, reply, wake_unit_by_id,
    yield_unit_if_needed,
};
use hirsel_rt_kernel::fiber::Stack;
use hirsel_rt_kernel::unit::untied;
use std::sync::OnceLock;

pub(super) struct PoolHooks {
    pub(super) memory: fn() -> Option<&'static dyn SharedMemory>,
    pub(super) take_root_stack: fn() -> Option<Stack>,
    pub(super) return_root_stack: fn(Stack) -> Result<(), Stack>,
    pub(super) park: fn(Option<u64>),
    pub(super) maybe_yield: fn(),
    pub(super) off_slot: fn(HostCall, &mut (dyn FnMut() + Send)) -> bool,
    pub(super) take_ready: fn(&mut dyn FnMut(u64, Ready)),
    pub(super) file_poller: fn() -> Option<&'static hirsel_core_net::Poller>,
    pub(super) file_request: unsafe fn(hirsel_core_net::FileEntry) -> std::io::Result<i32>,
}

static POOL_HOOKS: OnceLock<PoolHooks> = OnceLock::new();

pub(super) fn install_pool(pool: Pool) {
    let _ = POOL_HOOKS.set(PoolHooks {
        memory: pool_memory,
        take_root_stack: take_unit_root_stack,
        return_root_stack: return_unit_root_stack,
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
        unit: wake_unit_by_id,
        receiver: |id| super::unit_ref(id).map(|unit| std::ptr::NonNull::from(unit).cast()),
        spin_peer: |peer, ready| {
            // SAFETY: port wake targets are run-pinned records in this pool.
            super::spin_connection(unsafe { peer.cast::<super::Unit>().as_ref() }, ready)
        },
        park_receiver: || park_unit(None),
        stop: super::host_calls::stop_installed_pool,
    });
    // Publish the stop callback before the pool can be observed by another thread.
    let _ = POOL.set(pool);
}

// A launcher installs these callbacks before any worker starts. A tied
// scheduler does not name the pool's records or queues through its wait path.
pub(super) fn pool_hooks() -> &'static PoolHooks {
    POOL_HOOKS.get().unwrap()
}

pub(crate) fn take_xready(mut each: impl FnMut(u64, Ready)) {
    (pool_hooks().take_ready)(&mut each);
}

pub(crate) fn take_root_stack() -> Option<Stack> {
    untied().then(|| (pool_hooks().take_root_stack)()).flatten()
}

/// The stacks the tied scheduler shares with the installed unit pool.
pub(crate) struct PoolStacks;
pub(crate) type Stock = hirsel_rt_kernel::fiber::stock::Stock<PoolStacks>;

impl hirsel_rt_kernel::fiber::stock::PoolStacks for PoolStacks {
    #[inline]
    fn memory() -> Option<&'static dyn hirsel_rt_kernel::fiber::stock::StackStock> {
        super::memory().map(|memory| memory as _)
    }

    #[inline]
    fn return_root(stack: Stack) -> Result<(), Stack> {
        if untied() {
            (pool_hooks().return_root_stack)(stack)
        } else {
            Err(stack)
        }
    }
}

fn take_unit_root_stack() -> Option<Stack> {
    let u = cur();
    // SAFETY: called on the running unit's stack.
    (!u.is_null())
        .then(|| unsafe { (*(*u).stack.get()).root.take() })
        .flatten()
}

fn return_unit_root_stack(stack: Stack) -> Result<(), Stack> {
    let u = cur();
    if u.is_null() {
        return Err(stack);
    }
    // SAFETY: called on the running unit's stack; `root` is owned by `u`.
    let slot = unsafe { &mut (*(*u).stack.get()).root };
    if slot.is_none() {
        *slot = Some(stack);
        Ok(())
    } else {
        Err(stack)
    }
}
