use super::*;
use hirsel_rt_reactor::ready::Event;
use std::cell::RefCell;

thread_local! {
    /// The slot thread's event buffer. A wait reports the prefix it wrote,
    /// so the buffer is filled once per thread, not on every poll.
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
}

/// Wake a sleeping worker unless the workers already searching cover the
/// queued units. A handed worker counts as searching before the OS runs it,
/// so a burst wakes several workers at once instead of one wake at a time.
/// When `preferred` is parked, route the wake to it first; otherwise prefer
/// a parked worker with work in its own local queue, then the most recently
/// parked worker.
pub(super) fn notify_worker(p: &Pool, reserved: usize, preferred: Option<usize>) {
    let covered = |p: &Pool| {
        let s = p.searching.load(Ordering::SeqCst) + reserved;
        p.work.queued(Ordering::SeqCst) <= s
    };
    if covered(p) {
        return;
    }
    if p.nsleep.load(Ordering::SeqCst) > 0 {
        let idle = p
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if covered(p) || hand_search(p, idle, preferred) {
            return;
        }
    }
    if p.workers.has_unspawned(p.w) && !covered(p) {
        p.workers.maybe_spawn(p, reserved);
    }
}

/// Wake a parked worker with the search role: `preferred` first if it is
/// parked, then the most recently parked worker with work in its own local
/// queue, otherwise the most recently parked worker.
fn hand_search(
    p: &Pool,
    mut idle: crate::unit::MutexGuard<'_, Vec<usize>>,
    preferred: Option<usize>,
) -> bool {
    let pos = preferred
        .and_then(|target| idle.iter().position(|&w| w == target))
        .or_else(|| {
            idle.iter()
                .rposition(|&w| p.work.local_queued(w, Ordering::Relaxed) > 0)
        });
    let Some(w) = (match pos {
        Some(at) => Some(idle.remove(at)),
        None => idle.pop(),
    }) else {
        return false;
    };
    p.nsleep.fetch_sub(1, Ordering::SeqCst);
    // The woken worker searches on this count.
    p.searching.fetch_add(1, Ordering::SeqCst);
    p.handed[w].store(true, Ordering::Release);
    drop(idle);
    wake_slot(p, w);
    true
}

/// Wake slot `ix`'s thread out of its poller, or make its next wait return
/// at once: a MSG_RING completion on io_uring, the set's own wake otherwise.
pub fn wake_slot(p: &Pool, ix: usize) {
    bump(S_OS_WAKES);
    let io = p.slots[ix].io();
    match io.waker {
        Some(waker) => sync::wake(waker),
        None => io.poller.wake(),
    }
}

/// Poll one slot and return the number of units queued by socket arrivals.
/// `None` waits for an event and `Some(0)` is nonblocking.
pub(super) struct SlotPoll {
    pub(super) published: usize,
    pub(super) events: usize,
    pub(super) preferred: Option<usize>,
}

pub(super) fn poll_slot(p: &Pool, ix: usize, timeout_ns: Option<u64>) -> SlotPoll {
    EVENTS.with_borrow_mut(|evs| {
        evs.resize(2 * p.plan.reactor.poll_batch as usize, Event::EMPTY);
        poll_slot_into(p, ix, timeout_ns, evs)
    })
}

fn poll_slot_into(p: &Pool, ix: usize, timeout_ns: Option<u64>, evs: &mut [Event]) -> SlotPoll {
    let slot = &p.slots[ix];
    let io = slot.io();
    bump(S_GPOLLS);
    if timeout_ns != Some(0) {
        bump(S_GPOLL_BLOCKS);
    }
    let n = if p.pollers.choice().reactor().completes_files() {
        match io.poller.wait_slot(evs, timeout_ns) {
            Ok(n) => n,
            Err(_) => {
                crate::run_stop::record(crate::run_stop::Stop::from_static(b"HostPoll"));
                return SlotPoll {
                    published: 0,
                    events: 0,
                    preferred: None,
                };
            }
        }
    } else {
        let timeout_ns = if io.poller.udp_due() || io.poller.readiness_sends_due() {
            Some(0)
        } else {
            timeout_ns
        };
        let n = sync::wait(
            io.handle,
            &mut evs[..p.plan.reactor.poll_batch as usize],
            timeout_ns,
        );
        slot.last_poll.store(now(), Ordering::Relaxed);
        io.poller.finish_readiness_turn(evs, n)
    };
    let mut published = 0;
    let mut preferred = None;
    // A wake carries nothing; epoll's eventfd is edge-triggered and never read.
    for e in evs.iter().take(n).filter(|e| e.token() != WAKE_TAG) {
        bump(S_GPOLL_EVENTS);
        let tag = e.token();
        let unit = (tag >> hirsel_rt_reactor::SHARED_UNIT_SHIFT) as u32;
        if let Some(u) = unit_ref(unit) {
            let ident = tag & ((1 << hirsel_rt_reactor::SHARED_UNIT_SHIFT) - 1);
            push_arrival(&u, ident, e.ready());
            if mark_ready(&u) {
                #[cfg(feature = "testing")]
                observe::queued(&u);
                // Put arrivals on this slot's queue in event order (or route
                // dedicated Units to their exclusive shard via `push_unit`).
                if push_unit(p, Some(ix), UnitPointer(&*u)) {
                    preferred = u.last_worker(p.w);
                    published += 1;
                }
            }
        }
    }
    SlotPoll {
        published,
        events: n,
        preferred,
    }
}

static ALLOCATOR_COLLECT: std::sync::OnceLock<fn(bool)> = std::sync::OnceLock::new();

/// Register a thread-local allocator collection hook (e.g. `mi_collect`) so
/// pool workers and the memory thread flush cross-thread frees on idle and
/// periodic hold ticks without coupling the kernel to a specific allocator.
pub fn set_allocator_collect_hook(hook: fn(bool)) {
    let _ = ALLOCATOR_COLLECT.set(hook);
}

pub(crate) fn has_allocator_collect_hook() -> bool {
    ALLOCATOR_COLLECT.get().is_some()
}

pub(crate) fn collect_allocator(force: bool) {
    if let Some(hook) = ALLOCATOR_COLLECT.get() {
        hook(force);
    }
}

/// Per-worker allocator collection tracker for periodic turn flushes and
/// idle forced collection in `park_slot`.
pub(crate) struct WorkerCollect {
    dirty: bool,
    turns: u32,
}

impl WorkerCollect {
    pub(crate) const fn new() -> Self {
        Self {
            dirty: false,
            turns: 0,
        }
    }

    #[inline(always)]
    pub(crate) fn on_turn(&mut self) {
        self.dirty = true;
        self.turns = self.turns.wrapping_add(1);
        if self.turns & 0x3ff == 0 {
            collect_allocator(false);
        }
    }
}

/// Wait for a wake, socket readiness, or the earliest timer. A wake sent
/// after the slot joins the idle list stays pending until the poll returns.
/// Return whether a notifier handed this slot the search role.
pub(crate) fn park_slot(p: &Pool, ix: usize, collect: &mut WorkerCollect) -> bool {
    let last = {
        let mut idle = p
            .idle
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sleepers = p.nsleep.fetch_add(1, Ordering::SeqCst) + 1;
        if p.work.queued(Ordering::SeqCst) != 0 || p.stop.load(Ordering::SeqCst) {
            p.nsleep.fetch_sub(1, Ordering::SeqCst);
            return false;
        }
        idle.push(ix);
        sleepers == p.workers.live_count()
    };
    let nt = p.slots[ix].next_timer.load(Ordering::SeqCst);
    let wants_purge = last && (p.memory.has_retained() || crate::task_heap::has_retaining());
    let wants_collect = collect.dirty && has_allocator_collect_hook();
    let before_poll_ns = (wants_purge || wants_collect || nt != u64::MAX).then(now);
    let purge_at = wants_purge.then(|| {
        before_poll_ns
            .unwrap_or_else(now)
            .saturating_add(p.plan.idle_release_ms * 1_000_000)
    });
    let collect_at = wants_collect.then(|| {
        before_poll_ns
            .unwrap_or_else(now)
            .saturating_add(500 * 1_000_000)
    });
    let mut deadline = nt;
    if let Some(at) = purge_at {
        deadline = deadline.min(at);
    }
    if let Some(at) = collect_at {
        deadline = deadline.min(at);
    }
    let timeout =
        (deadline != u64::MAX).then(|| deadline.saturating_sub(before_poll_ns.unwrap_or_else(now)));
    let polled = poll_slot(p, ix, timeout);
    let has_timer = p.slots[ix].next_timer.load(Ordering::SeqCst) != u64::MAX;
    let check_purge = polled.events == 0 && purge_at.is_some();
    let check_collect = polled.events == 0 && collect_at.is_some();
    let wake_now = (check_purge || check_collect || has_timer).then(now);
    // A notifier that already removed the slot gave it the search role.
    let mut idle = p
        .idle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let purge = check_purge
        && purge_at.is_some_and(|at| wake_now.unwrap_or_else(now) >= at)
        && idle.len() == p.workers.live_count()
        && p.work.queued(Ordering::SeqCst) == 0;
    let do_collect =
        check_collect && collect_at.is_some_and(|at| wake_now.unwrap_or_else(now) >= at);
    if let Some(at) = idle.iter().position(|&w| w == ix) {
        idle.swap_remove(at);
        p.nsleep.fetch_sub(1, Ordering::SeqCst);
    }
    drop(idle);
    if purge {
        p.memory.request_idle_purge();
    }
    if do_collect {
        collect.dirty = false;
        collect_allocator(true);
    }
    let handed = p.handed[ix].swap(false, Ordering::AcqRel);
    // This slot can take one arrival. A handed slot already counts as searching.
    if polled.published > 1 {
        notify_worker(p, usize::from(!handed), polled.preferred);
    }
    fire_timers_at(p, ix, wake_now);
    handed
}

/// The running unit and the slot its registrations go to, for the slot
/// pollers' tags: this thread's slot.
pub fn here() -> Option<hirsel_rt_reactor::Here> {
    let (slot, unit_ptr, _) = crate::worker_tls::unit_turn_snapshot();
    if unit_ptr.is_null() {
        return None;
    }
    // This callback runs before the registry can add a descriptor.
    with_pool(|p| {
        if !p.net_used.load(Ordering::Relaxed) {
            p.net_used.store(true, Ordering::Relaxed);
        }
    });
    Some(hirsel_rt_reactor::Here {
        // SAFETY: a live unit record.
        unit: unsafe { (*unit_ptr.cast::<Unit>()).id() },
        slot,
    })
}

/// Socket registrations and armed timers can make units runnable at any
/// point in the turn. They keep the timed slice.
pub(super) fn has_poll_sources(p: &Pool, ix: usize) -> bool {
    p.net_used.load(Ordering::Relaxed) || p.slots[ix].next_timer.load(Ordering::SeqCst) != u64::MAX
}

/// Service this slot's poller and timers when a CPU-bound turn crosses a
/// slice boundary with no other runnable units queued, preventing starvation
/// of parked socket or timer units homed on `ix`. Returns `Some(sample)` if
/// polling published runnable work so the caller proceeds to yield.
pub(super) fn poll_slice_if_due(
    p: &Pool,
    ix: usize,
    turn: &WorkerTurn,
    private: &AtomicPtr<Unit>,
) -> Option<u64> {
    if !has_poll_sources(p, ix) {
        return None;
    }
    let sample = turn_now();
    match turn.slice_start.get() {
        Some(start) if sample.saturating_sub(start) < SLICE_NS => return None,
        None => {
            turn.slice_start.set(Some(sample));
            return None;
        }
        Some(_) => {}
    }
    check_slot(p, ix);
    if p.work.queued(Ordering::Relaxed) == 0 && private.load(Ordering::Relaxed).is_null() {
        turn.slice_start.set(Some(sample));
        return None;
    }
    Some(sample)
}

/// Service a dedicated shard's own poller and timers at slice-boundary cadence
/// without yielding the bound Unit.
pub(super) fn check_slot_if_due_dedicated(p: &Pool, ix: usize, turn: &WorkerTurn) {
    if !has_poll_sources(p, ix) {
        return;
    }
    let sample = turn_now();
    match turn.slice_start.get() {
        Some(start) if sample.saturating_sub(start) < SLICE_NS => return,
        None => {
            turn.slice_start.set(Some(sample));
            return;
        }
        Some(_) => {}
    }
    let _ = poll_slot(p, ix, Some(0));
    fire_timers_at(p, ix, Some(sample));
    turn.slice_start.set(Some(sample));
}

/// The owning thread's check of its slot between units: take whatever its
/// poller holds without blocking (an io_uring ring says so without a
/// syscall; epoll is asked every `POLL_EVERY_NS` once sockets exist), then
/// fire the slot's due timers.
pub fn check_slot(p: &Pool, ix: usize) {
    let mut sampled = None;
    let poller = p.slots[ix].poller();
    let due = if p.pollers.choice().reactor().completes_files() {
        poller.due()
    } else {
        poller.readiness_sends_due()
            || poller.udp_due()
            || (p.net_used.load(Ordering::Relaxed) && {
                let t = turn_now();
                sampled = Some(t);
                t.saturating_sub(p.slots[ix].last_poll.load(Ordering::Relaxed))
                    > super::POLL_EVERY_NS
            })
    };
    if due {
        let polled = poll_slot(p, ix, Some(0));
        if polled.published > 0 {
            notify_worker(p, 0, polled.preferred);
        }
        sampled = None;
    }
    fire_timers_at(p, ix, sampled);
}

pub fn push_arrival(u: &Unit, id: u64, flags: Ready) {
    let ext = u.extensions();
    let mut q = ext
        .arrivals
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    q.queued.push((id, flags));
    ext.pending.store(true, Ordering::Release);
}

/// Push simulated socket edge readiness (`SharedReceive` or transferred socket replay)
/// into the Unit identified by `key`.
#[cfg(feature = "sim-world")]
pub fn push_unit_arrival_by_key(key: crate::unit::UnitKey, id: u64, flags: Ready) -> bool {
    if let Some(u) = unit_ref(key.slot())
        && u.key() == key
    {
        push_arrival(&u, id, flags);
        return true;
    }
    false
}

/// Push simulated socket edge readiness directly into the currently running Unit's
/// `SocketArrivals` queue (used by `CrossedSocket::SimWorld::attach`).
#[cfg(feature = "sim-world")]
pub fn push_current_unit_arrival(id: u64, flags: Ready) -> bool {
    if !untied() {
        return false;
    }
    let u = cur();
    if u.is_null() {
        return false;
    }
    // SAFETY: `cur()` is the active Unit running on this worker thread.
    push_arrival(unsafe { &*u }, id, flags);
    true
}

/// Whether another slot has already queued socket readiness for the running
/// unit. An internal wait (`Reply::wait`, `run_beside`) may have consumed the
/// unit's wake bit without draining its arrivals, so the scheduler checks this
/// before parking or vacating.
pub(super) fn has_ready() -> bool {
    // SAFETY: called by the running unit's scheduler.
    let u = unsafe { &*cur() };
    u.installed_extensions()
        .is_some_and(|ext| ext.pending.load(Ordering::Acquire))
}

/// Readiness queued for the running unit, as (reactor identity, flags), in
/// the order it reached the unit. A push after the check wakes the unit, so
/// it is taken at the unit's next switch. Nobody else takes the readiness of
/// the slot this unit runs on, so each scheduler turn takes it here first
/// rather than going dry, parking and resuming for readiness already there.
pub(super) fn take_ready(each: &mut dyn FnMut(u64, Ready)) {
    let (ix, unit_ptr, _) = crate::worker_tls::unit_turn_snapshot();
    let ready_scratch_bytes = with_pool(|p| {
        if ix < p.total_slots() {
            check_slot(p, ix);
        }
        p.plan.ready_scratch_bytes
    });
    // SAFETY: called by the running unit's scheduler.
    let u = unsafe { &*unit_ptr.cast::<Unit>() };
    let Some(ext) = u.installed_extensions() else {
        return;
    };
    if !ext.pending.load(Ordering::Acquire) {
        return;
    }
    let mut batch = {
        let mut arrivals = ext
            .arrivals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ready = &mut *arrivals;
        ext.pending.store(false, Ordering::Relaxed);
        std::mem::swap(&mut ready.queued, &mut ready.spare);
        std::mem::take(&mut ready.spare)
    };
    for (id, flags) in batch.drain(..) {
        each(id, flags);
    }
    if batch.capacity() <= ready_scratch_bytes / size_of::<(u64, Ready)>() {
        ext.arrivals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .spare = batch;
    }
}
