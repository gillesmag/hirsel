//! Worker-local bindings accessed by unit stacks that can migrate.
//!
//! All hot per-worker execution state (current task, funding binding, active
//! unit, worker slot index, active turn, and per-turn monotonic clock cache)
//! lives in one cache-line-aligned `WorkerState` TLS struct so multi-field
//! lookups read one cache line in one non-inlined call instead of chaining
//! separate `#[inline(never)]` TLS calls across modules.
use std::cell::Cell;
use std::ptr;

/// A thread-local Cell whose every access computes the slot
/// address inside a call that is never inlined, so no per-thread address
/// computed before a unit moves to another worker is used after it. Each
/// static has its own key type, so each gets its own accessors with a direct
/// thread-local read (no shared accessor called through `LocalKey`).
pub trait MovedKey: 'static {
    type T: 'static;
    fn key() -> &'static std::thread::LocalKey<Cell<Self::T>>;
}
pub struct Moved<K>(pub std::marker::PhantomData<K>);
impl<K: MovedKey<T: Copy>> Moved<K> {
    #[inline(never)]
    pub fn get(&'static self) -> K::T {
        K::key().get()
    }
    /// A read on code that cannot cross a stack switch before using it.
    #[inline(always)]
    pub fn get_here(&'static self) -> K::T {
        K::key().get()
    }
}
impl<K: MovedKey> Moved<K> {
    #[inline(never)]
    pub fn set(&'static self, v: K::T) {
        K::key().set(v)
    }
    #[inline(never)]
    pub fn replace(&'static self, v: K::T) -> K::T {
        K::key().replace(v)
    }
    /// `set` and `replace` on code that cannot cross a stack switch
    /// between computing the slot and writing it.
    #[inline(always)]
    pub fn set_here(&'static self, v: K::T) {
        K::key().set(v)
    }
    #[inline(always)]
    pub fn replace_here(&'static self, v: K::T) -> K::T {
        K::key().replace(v)
    }
}
impl<K: MovedKey<T: Default>> Moved<K> {
    #[inline(never)]
    pub fn take(&'static self) -> K::T {
        K::key().take()
    }
}
#[macro_export]
macro_rules! moved_tls {
    (pub(crate) static $name:ident: $t:ty = $init:expr;) => {
        $crate::moved_tls!(@ (pub(crate)) (pub(crate)) $name: $t = $init);
    };
    (static $name:ident: $t:ty = $init:expr;) => {
        $crate::moved_tls!(@ () (pub(super)) $name: $t = $init);
    };
    (@ ($($vis:tt)*) ($($key:tt)*) $name:ident: $t:ty = $init:expr) => {
        #[allow(non_snake_case)]
        $($vis)* mod $name {
            #[allow(unused_imports)]
            use super::*;
            thread_local! { static INNER: std::cell::Cell<$t> = const { std::cell::Cell::new($init) }; }
            $($key)* struct Key;
            impl $crate::worker_tls::MovedKey for Key {
                type T = $t;
                #[inline(always)]
                fn key() -> &'static std::thread::LocalKey<std::cell::Cell<$t>> {
                    &INNER
                }
            }
        }
        $($vis)* static $name: $crate::worker_tls::Moved<$name::Key> = $crate::worker_tls::Moved(std::marker::PhantomData);
    };
}

/// Number of cached internal runtime monotonic reads served before refreshing
/// from `CLOCK_MONOTONIC` within an active Unit turn. Bounds staleness on long
/// CPU-bound turns so `CONC-10` slice accounting and timers never drift.
const TURN_CLOCK_BUDGET: u8 = 8;

/// Unified hot worker-local execution state. The leading 64 bytes fit on one
/// cache line and hold every field touched by hot allocation/free, funding,
/// task dispatch, unit scheduling, and turn-clock checks.
#[repr(C, align(64))]
struct WorkerState {
    current_task: Cell<*mut ()>,
    bound_domain: Cell<*const ()>,
    bound_inbox: Cell<*const ()>,
    unit: Cell<*mut ()>,
    unit_key: Cell<u64>,
    turn: Cell<*const ()>,
    turn_clock_ns: Cell<u64>,
    worker_ix: Cell<u32>,
    turn_clock_uses: Cell<u8>,
    turn_clock_active: Cell<bool>,
    callback_task: Cell<*mut ()>,
    /// Pinned `&Pool` while this OS thread executes `units_launch::run_slot`.
    pool: Cell<*const ()>,
}

impl WorkerState {
    const INIT: Self = Self {
        current_task: Cell::new(ptr::null_mut()),
        bound_domain: Cell::new(ptr::null()),
        bound_inbox: Cell::new(ptr::null()),
        unit: Cell::new(ptr::null_mut()),
        unit_key: Cell::new(u64::MAX),
        turn: Cell::new(ptr::null()),
        turn_clock_ns: Cell::new(0),
        worker_ix: Cell::new(u32::MAX),
        turn_clock_uses: Cell::new(0),
        turn_clock_active: Cell::new(false),
        callback_task: Cell::new(ptr::null_mut()),
        pool: Cell::new(ptr::null()),
    };
}

thread_local! {
    static STATE: WorkerState = const { WorkerState::INIT };
}

#[inline(always)]
fn decode_worker_ix(raw: u32) -> usize {
    if raw == u32::MAX {
        usize::MAX
    } else {
        raw as usize
    }
}

#[inline(always)]
fn encode_worker_ix(ix: usize) -> u32 {
    if ix == usize::MAX {
        u32::MAX
    } else {
        debug_assert!(ix < u32::MAX as usize);
        ix as u32
    }
}

#[inline(never)]
pub(crate) fn current_task() -> *mut () {
    STATE.with(|s| s.current_task.get())
}

#[inline(always)]
pub(crate) fn current_task_here() -> *mut () {
    STATE.with(|s| s.current_task.get())
}

#[inline(never)]
pub(crate) fn set_current_task(task: *mut ()) {
    STATE.with(|s| s.current_task.set(task));
}

#[inline(always)]
pub(crate) fn set_current_task_here(task: *mut ()) {
    STATE.with(|s| s.current_task.set(task));
}

#[inline(never)]
pub(crate) fn replace_current_task(task: *mut ()) -> *mut () {
    STATE.with(|s| s.current_task.replace(task))
}

#[inline(never)]
pub(crate) fn callback_task() -> *mut () {
    STATE.with(|s| s.callback_task.get())
}

#[inline(always)]
pub(crate) fn callback_task_here() -> *mut () {
    STATE.with(|s| s.callback_task.get())
}

#[inline(never)]
pub(crate) fn set_callback_task(task: *mut ()) {
    STATE.with(|s| s.callback_task.set(task));
}

#[inline(never)]
pub(crate) fn replace_callback_task(task: *mut ()) -> *mut () {
    STATE.with(|s| s.callback_task.replace(task))
}

/// Read `current_task` or fall back to `callback_task` in one TLS lookup.
#[inline(never)]
pub(crate) fn active_or_callback_task() -> *mut () {
    STATE.with(|s| {
        let task = s.current_task.get();
        if task.is_null() {
            s.callback_task.get()
        } else {
            task
        }
    })
}

/// Move `task` from `current_task` to `callback_task` across a provider wait callback.
#[inline(never)]
pub(crate) fn enter_callback_task(task: *mut ()) {
    STATE.with(|s| {
        s.callback_task.set(task);
        s.current_task.set(ptr::null_mut());
    });
}

/// Restore `task` from `callback_task` back to `current_task`.
#[inline(never)]
pub(crate) fn leave_callback_task(task: *mut ()) {
    STATE.with(|s| {
        s.current_task.set(task);
        s.callback_task.set(ptr::null_mut());
    });
}

/// Current `(domain, inbox)` binding, or null pointers when unbound.
#[inline(never)]
pub(crate) fn bound() -> (*const (), *const ()) {
    STATE.with(|s| (s.bound_domain.get(), s.bound_inbox.get()))
}

#[inline(always)]
pub(crate) fn bound_domain_here() -> *const () {
    STATE.with(|s| s.bound_domain.get())
}

/// Update `(bound_domain, bound_inbox)` in one call if the bound inbox differs.
/// Returns `None` when already bound to `inbox`, or `Some((prev_domain, prev_inbox))`
/// (with `prev_domain.is_null()` if previously unbound).
#[inline(never)]
pub(crate) fn swap_bound_if_different(
    domain: *const (),
    inbox: *const (),
) -> Option<(*const (), *const ())> {
    STATE.with(|s| {
        let prev_domain = s.bound_domain.get();
        let prev_inbox = s.bound_inbox.get();
        if !prev_domain.is_null() && prev_inbox == inbox {
            return None;
        }
        s.bound_domain.set(domain);
        s.bound_inbox.set(inbox);
        Some((prev_domain, prev_inbox))
    })
}

#[inline(never)]
pub(crate) fn set_bound(domain: *const (), inbox: *const ()) {
    STATE.with(|s| {
        s.bound_domain.set(domain);
        s.bound_inbox.set(inbox);
    });
}

#[inline(never)]
pub(crate) fn take_bound() -> (*const (), *const ()) {
    STATE.with(|s| {
        let domain = s.bound_domain.replace(ptr::null());
        let inbox = s.bound_inbox.replace(ptr::null());
        (domain, inbox)
    })
}

/// Combined snapshot for `Payer::settle` / `settle_counted` / `finish_reserved`:
/// returns `(bound_domain, unit_key, current_task)` in one non-inlined TLS call.
#[inline(never)]
pub(crate) fn settle_snapshot() -> (*const (), u64, *mut ()) {
    STATE.with(|s| (s.bound_domain.get(), s.unit_key.get(), s.current_task.get()))
}

#[inline(never)]
pub(crate) fn unit() -> *mut () {
    STATE.with(|s| s.unit.get())
}

#[inline(never)]
pub(crate) fn unit_key() -> u64 {
    STATE.with(|s| s.unit_key.get())
}

#[inline(always)]
pub(crate) fn bind_unit_here(unit: *mut (), key: u64) {
    STATE.with(|s| {
        s.unit.set(unit);
        s.unit_key.set(key);
    });
}

#[inline(never)]
pub(crate) fn worker_ix() -> usize {
    STATE.with(|s| decode_worker_ix(s.worker_ix.get()))
}

#[inline(always)]
pub(crate) fn set_worker_ix_here(ix: usize) {
    STATE.with(|s| s.worker_ix.set(encode_worker_ix(ix)));
}

#[inline(always)]
pub(crate) fn replace_worker_ix_here(ix: usize) -> usize {
    STATE.with(|s| decode_worker_ix(s.worker_ix.replace(encode_worker_ix(ix))))
}

#[inline(never)]
pub(crate) fn turn() -> *const () {
    STATE.with(|s| s.turn.get())
}

#[inline(always)]
pub(crate) fn set_turn_here(turn: *const ()) {
    STATE.with(|s| s.turn.set(turn));
}

#[inline(never)]
pub(crate) fn pool_ptr() -> *const () {
    STATE.with(|s| s.pool.get())
}

#[inline(always)]
pub(crate) fn set_pool_here(pool: *const ()) {
    STATE.with(|s| s.pool.set(pool));
}

/// Combined snapshot for unit scheduler hot paths (`enqueue`, `yield_unit_if_needed`,
/// `park_unit`, `in_unit`, `here`, `take_ready`): returns `(worker_ix, unit, turn)`
/// in one non-inlined TLS call.
#[inline(never)]
pub(crate) fn unit_turn_snapshot() -> (usize, *mut (), *const ()) {
    STATE.with(|s| {
        (
            decode_worker_ix(s.worker_ix.get()),
            s.unit.get(),
            s.turn.get(),
        )
    })
}

/// Host-stack install of active unit + turn + optional turn-clock seed in one shot.
#[inline(always)]
pub(crate) fn enter_unit_turn_here(
    unit: *mut (),
    key: u64,
    turn: *const (),
    initial_clock: Option<u64>,
    cache_clock: bool,
) {
    STATE.with(|s| {
        s.unit.set(unit);
        s.unit_key.set(key);
        s.turn.set(turn);
        s.turn_clock_active.set(cache_clock);
        if cache_clock && let Some(ns) = initial_clock {
            s.turn_clock_ns.set(ns);
            s.turn_clock_uses.set(TURN_CLOCK_BUDGET);
        } else {
            s.turn_clock_ns.set(0);
            s.turn_clock_uses.set(0);
        }
    });
}

/// Host-stack clear of active unit + turn (keeps turn clock alive through exit `check_slot`).
#[inline(always)]
pub(crate) fn clear_unit_turn_here() {
    STATE.with(|s| {
        s.unit.set(ptr::null_mut());
        s.unit_key.set(u64::MAX);
        s.turn.set(ptr::null());
    });
}

/// Host-stack disable of turn clock cache before `park_slot` / `idle_search`.
#[inline(always)]
pub(crate) fn leave_turn_clock_here() {
    STATE.with(|s| {
        s.turn_clock_active.set(false);
        s.turn_clock_uses.set(0);
    });
}

/// Consume one cached monotonic timestamp if inside an active turn with budget left.
#[inline(never)]
pub(crate) fn take_turn_clock() -> Option<u64> {
    STATE.with(|s| {
        let uses = s.turn_clock_uses.get();
        if uses == 0 {
            return None;
        }
        let ns = s.turn_clock_ns.get();
        if ns == 0 {
            return None;
        }
        s.turn_clock_uses.set(uses - 1);
        Some(ns)
    })
}

/// Refresh the active turn's cached monotonic timestamp from a real `CLOCK_MONOTONIC` read.
#[inline(never)]
pub(crate) fn observe_turn_clock(ns: u64) {
    STATE.with(|s| {
        if s.turn_clock_active.get() {
            s.turn_clock_ns.set(ns);
            s.turn_clock_uses.set(TURN_CLOCK_BUDGET);
        }
    });
}

#[cfg(test)]
pub(crate) fn with_turn_clock_for_test<R>(initial: Option<u64>, f: impl FnOnce() -> R) -> R {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            leave_turn_clock_here();
        }
    }
    STATE.with(|s| {
        s.turn_clock_active.set(true);
        if let Some(ns) = initial {
            s.turn_clock_ns.set(ns);
            s.turn_clock_uses.set(TURN_CLOCK_BUDGET);
        } else {
            s.turn_clock_ns.set(0);
            s.turn_clock_uses.set(0);
        }
    });
    let _guard = Guard;
    f()
}
