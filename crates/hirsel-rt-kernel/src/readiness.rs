//! Provider arrivals and stop notifications shared by all live waiters.
pub mod arms;
mod posted;
pub(crate) use posted::Extension;
pub mod quiescence;
use quiescence::RunView;
use std::collections::HashMap;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

/// Readiness tokens from `hirsel_core_ready`, which may run on any thread.
pub struct SchedulerWake {
    /// Published last by the one installer. Only a scheduler observes posted
    /// tokens and port arrivals. A ledger bound directly to a pool Unit wakes
    /// its key without enqueuing a token.
    bound: std::sync::atomic::AtomicU8,
    pending: crate::unit::atomics::AtomicBool,
    port: crate::unit::atomics::AtomicBool,
    /// Whether a scheduler's run idles quiet (tasks/quiet.rs).
    pub quiet: quiescence::Quiet,
    /// The scheduling phase of the Unit behind this port, if any.
    pub(crate) phase: crate::unit::atomics::AtomicU8,
    /// Never two workers inside one Unit.
    pub(crate) inside: crate::unit::atomics::AtomicBool,
    /// The kind of dispatch its Unit's claim owner left (units_directory.rs).
    /// Only that owner reads or writes it, so it is not a checked atomic.
    pub(crate) dispatch: std::sync::atomic::AtomicU8,
    /// The worker slot that last ran the Unit behind this port, or `NONE`.
    pub(crate) last_worker: crate::unit::atomics::AtomicU32,
    /// One-based waiter routing slot while registered in `WAITERS`, or 0.
    slot: AtomicU32,
    /// Null until a provider token, an outside job, a thread waiter or its
    /// Unit opens it. Replaced only under this port's Place lock (posted.rs).
    /// Its low bits name the kind of the allocation this wake's port begins.
    queue: std::sync::atomic::AtomicPtr<posted::Extension>,
    unit: std::sync::atomic::AtomicU64,
    /// One strong count of a scheduler's run, or null.
    run: std::sync::atomic::AtomicPtr<RunView>,
}
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<SchedulerWake>() == 40);
const UNBOUND: u8 = 0;
const BINDING: u8 = 1;
const DIRECT: u8 = 2;
const SCHEDULER: u8 = 3;
/// A scheduler handle pins the same port its Unit's publishers address.
#[derive(Clone)]
pub struct Readies(crate::unit::ledger::PortRef);

impl Readies {
    pub fn for_unit(unit: crate::unit::UnitKey) -> Self {
        Self::standalone(unit, None)
    }

    pub fn standalone(unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) -> Self {
        Self(crate::unit::ledger::Port::with_scheduler(
            SchedulerWake::for_scheduler(unit, run),
        ))
    }

    pub fn bind(
        port: crate::unit::ledger::PortRef,
        unit: crate::unit::UnitKey,
        run: Option<Arc<RunView>>,
    ) -> Self {
        port.wake().bind(SCHEDULER, unit, run);
        Self(port)
    }

    pub fn make_language_unit(&self) -> crate::unit::ledger::UnitCtx {
        crate::unit::ledger::UnitCtx::on_port(self.0.clone())
    }
}

impl std::ops::Deref for Readies {
    type Target = SchedulerWake;

    fn deref(&self) -> &Self::Target {
        self.0.scheduler()
    }
}

impl SchedulerWake {
    /// A wake bound before its port is shared.
    fn for_scheduler(unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) -> Self {
        let mut wake = Self::unbound();
        wake.bound = std::sync::atomic::AtomicU8::new(SCHEDULER);
        wake.unit = std::sync::atomic::AtomicU64::new(unit.0);
        let run = run.map_or(std::ptr::null(), Arc::into_raw);
        wake.run = std::sync::atomic::AtomicPtr::new(run.cast_mut());
        if unit == crate::unit::UnitKey::NONE {
            wake.queue =
                std::sync::atomic::AtomicPtr::new(Box::into_raw(posted::Extension::for_thread()));
        }
        wake
    }

    /// The allocation kind, fixed before the port is shared.
    pub(crate) fn of_kind(mut self, kind: usize) -> Self {
        debug_assert!(kind <= posted::KIND);
        let queue = self.queue.get_mut();
        *queue = queue.map_addr(|queue| queue | kind);
        self
    }

    pub(crate) fn kind(&self) -> usize {
        self.queue.load(Ordering::Relaxed).addr() & posted::KIND
    }

    pub(crate) fn unbound() -> Self {
        Self {
            bound: std::sync::atomic::AtomicU8::new(UNBOUND),
            pending: crate::unit::atomics::AtomicBool::new(false),
            port: crate::unit::atomics::AtomicBool::new(false),
            quiet: quiescence::Quiet::default(),
            phase: crate::unit::atomics::AtomicU8::new(0),
            inside: crate::unit::atomics::AtomicBool::new(false),
            dispatch: std::sync::atomic::AtomicU8::new(0),
            last_worker: crate::unit::atomics::AtomicU32::new(crate::unit::NONE),
            slot: AtomicU32::new(0),
            queue: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            unit: std::sync::atomic::AtomicU64::new(crate::unit::UnitKey::NONE.0),
            run: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
        }
    }

    #[inline]
    pub(crate) fn slot_id(&self) -> u32 {
        self.slot.load(Ordering::Acquire)
    }

    fn bind(&self, kind: u8, unit: crate::unit::UnitKey, run: Option<Arc<RunView>>) {
        let claimed =
            self.bound
                .compare_exchange(UNBOUND, BINDING, Ordering::Acquire, Ordering::Relaxed);
        assert!(claimed.is_ok());
        if kind == SCHEDULER && unit == crate::unit::UnitKey::NONE {
            self.lock().install(posted::Extension::for_thread());
        }
        self.unit.store(unit.0, Ordering::Relaxed);
        let published = self.run.load(Ordering::Relaxed);
        if published.is_null() {
            let run = run.map_or(std::ptr::null(), Arc::into_raw);
            self.run.store(run.cast_mut(), Ordering::Relaxed);
        } else {
            // A pooled record published its view with its key.
            debug_assert!(run.is_some_and(|run| std::ptr::eq(&*run, published)));
        }
        self.bound.store(kind, Ordering::Release);
    }

    /// The pool key of the allocation behind this port, written once before
    /// its directory entry makes the port reachable.
    pub(crate) fn publish_key(&self, unit: crate::unit::UnitKey) {
        let unpublished = self.unit.swap(unit.0, Ordering::Relaxed);
        debug_assert_eq!(unpublished, crate::unit::UnitKey::NONE.0);
    }

    /// The view a pooled record runs in, published with its key.
    pub(crate) fn publish_run(&self, run: Arc<RunView>) {
        let unpublished = self
            .run
            .swap(Arc::into_raw(run).cast_mut(), Ordering::Relaxed);
        debug_assert!(unpublished.is_null());
    }

    pub(crate) fn bind_direct(&self, unit: crate::unit::UnitKey) {
        self.bind(DIRECT, unit, None);
    }

    /// This wake once its receiver is bound.
    pub(crate) fn bound(&self) -> Option<&Self> {
        (self.bound.load(Ordering::Acquire) >= DIRECT).then_some(self)
    }

    /// A scheduler's run view.
    pub fn run_view(&self) -> Option<&RunView> {
        // SAFETY: the bound wake owns one strong count until it drops.
        unsafe { self.run.load(Ordering::Relaxed).as_ref() }
    }

    pub fn run(&self) -> Option<Arc<RunView>> {
        let view = self.run.load(Ordering::Relaxed);
        if view.is_null() {
            return None;
        }
        // SAFETY: as in run_view; the caller receives a count of its own.
        unsafe {
            Arc::increment_strong_count(view);
            Some(Arc::from_raw(view))
        }
    }

    pub fn unit_key(&self) -> crate::unit::UnitKey {
        crate::unit::UnitKey(self.unit.load(Ordering::Relaxed))
    }
    fn scheduler(&self) -> bool {
        self.bound.load(Ordering::Relaxed) == SCHEDULER
    }
    /// The port head carries its own arrivals. There is no operation token
    /// to enqueue or capture when the port readies the scheduler.
    pub fn ready_port(&self) {
        self.publish_port_ready(false);
    }

    pub(crate) fn publish_port_ready(&self, owner_takes: bool) {
        if self.scheduler() {
            self.port.store(true, Ordering::Release);
            if owner_takes {
                self.wake_member();
            } else {
                self.notify();
            }
        } else {
            crate::unit::wake_key(self.unit_key());
        }
    }
    pub fn push(&self, token: u64) {
        self.enqueue(token);
        self.notify();
    }
    pub fn notify(&self) {
        self.wake_member();
        let unit = self.unit_key();
        if unit == crate::unit::UnitKey::NONE {
            self.notify_thread();
        } else {
            crate::unit::wake_key(unit);
        }
    }

    pub fn set_thread_poller(&self, poller: Option<Arc<hirsel_rt_reactor::Poller>>) {
        if self.unit_key() == crate::unit::UnitKey::NONE {
            self.set_poller(poller);
        }
    }

    pub fn has_thread_poller(&self) -> bool {
        self.unit_key() == crate::unit::UnitKey::NONE && self.has_poller()
    }
    #[cfg(feature = "unit-check")]
    pub fn has_outside(&self) -> bool {
        self.outside()
    }
    #[cfg(feature = "unit-check")]
    pub fn take_for_test(&self, token: u64) -> bool {
        self.take(token)
    }
}
/// Token layout (64 bits):
/// - Bit 63:      `CHANNEL_TOKEN_TAG` (0 for provider tokens, 1 for channel deadlines)
/// - Bits 43..63: one-based waiter routing slot (20 bits, up to 1,048,575 live waiters)
/// - Bits 0..43:  monotonic global sequence (43 bits, 1..=(1<<43)-1)
const SEQ_BITS: u32 = 43;
const SEQ_MASK: u64 = (1u64 << SEQ_BITS) - 1;
const SLOT_BITS: u32 = 20;
const MAX_SLOT_ID: u32 = (1u32 << SLOT_BITS) - 1;
const _: () = assert!(SEQ_BITS + SLOT_BITS == 63);
const _: () = assert!((1u64 << (SEQ_BITS + SLOT_BITS)) == arms::CHANNEL_TOKEN_TAG);

static TOKENS: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_token_seq() -> u64 {
    let seq = TOKENS.fetch_add(1, Ordering::AcqRel);
    if seq > SEQ_MASK {
        crate::run_stop::stop_static(b"HostHandles");
    }
    seq
}

/// Issue a provider operation token that routes `hirsel_core_ready(token)`
/// directly to `waiter` in O(1) without touching the global waiter registry.
#[inline]
pub fn operation_token_for(waiter: &Readies) -> u64 {
    let slot_id = waiter.slot_id();
    let seq = next_token_seq();
    (u64::from(slot_id) << SEQ_BITS) | seq
}

const CHUNK_SIZE: usize = 64;
const CHUNKS_PER_GROUP: usize = 128;
const MAX_GROUPS: usize = 128;
const _: () = assert!(CHUNK_SIZE * CHUNKS_PER_GROUP * MAX_GROUPS >= MAX_SLOT_ID as usize);

struct SlotEntry {
    waiter: Option<Readies>,
    /// Minimum `TOKENS` sequence valid for the current occupant of this slot.
    /// Any token from a prior occupant was issued before its unregister and has
    /// `seq < min_seq`, so a stale ready after slot reuse is dropped in O(1).
    min_seq: u64,
}

impl SlotEntry {
    const EMPTY: Self = Self {
        waiter: None,
        min_seq: 0,
    };
}

struct WaiterChunk(Mutex<[SlotEntry; CHUNK_SIZE]>);

impl WaiterChunk {
    fn new() -> Box<Self> {
        Box::new(Self(Mutex::new([SlotEntry::EMPTY; CHUNK_SIZE])))
    }
}

type ChunkGroup = [OnceLock<Box<WaiterChunk>>; CHUNKS_PER_GROUP];

/// O(1) waiter lookup with a lock per chunk indexed by `slot_idx = slot_id - 1`.
// Each group is published under REGISTRY's lock and lives for the process.
// The all-zero table occupies no space in the executable file.
static WAITERS: [std::sync::atomic::AtomicPtr<ChunkGroup>; MAX_GROUPS] =
    [const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; MAX_GROUPS];

#[inline]
fn chunk_coords(slot_idx: usize) -> (usize, usize, usize) {
    let chunk = slot_idx / CHUNK_SIZE;
    let group = chunk / CHUNKS_PER_GROUP;
    (group, chunk % CHUNKS_PER_GROUP, slot_idx % CHUNK_SIZE)
}

#[inline]
fn get_chunk(slot_idx: usize) -> Option<(&'static WaiterChunk, usize)> {
    let (group, chunk, offset) = chunk_coords(slot_idx);
    let chunks = WAITERS.get(group)?.load(Ordering::Acquire);
    // SAFETY: publication pins each initialized group for the process lifetime.
    let chunks = unsafe { chunks.as_ref() }?;
    Some((chunks[chunk].get()?.as_ref(), offset))
}

fn get_or_init_chunk(_registry: &mut Registry, slot_idx: usize) -> (&'static WaiterChunk, usize) {
    let (group, chunk, offset) = chunk_coords(slot_idx);
    let entry = &WAITERS[group];
    let mut group = entry.load(Ordering::Relaxed);
    if group.is_null() {
        group = Box::into_raw(Box::new([const { OnceLock::new() }; CHUNKS_PER_GROUP]));
        entry.store(group, Ordering::Release);
    }
    // SAFETY: the registry guard serializes creation, and published groups are never removed.
    let chunks = unsafe { &*group };
    let chunk = chunks[chunk].get_or_init(WaiterChunk::new);
    (chunk.as_ref(), offset)
}

#[derive(Clone, Copy, Default)]
struct Membership {
    /// The address of the execution or run view, or zero for no membership.
    key: usize,
    position: u32,
}

#[derive(Default)]
struct SlotMeta {
    memberships: [Membership; 2],
    next_free: u32,
}

const EXECUTION: usize = 0;
const VIEW: usize = 1;
type Index = HashMap<usize, Vec<u32>, foldhash::fast::FixedState>;

struct Registry {
    /// One-based slot, or zero if all allocated slots are occupied.
    free: u32,
    meta: Vec<SlotMeta>,
    indexes: [Index; 2],
}

static REGISTRY: Mutex<Registry> = Mutex::new(Registry {
    free: 0,
    meta: Vec::new(),
    indexes: [const { HashMap::with_hasher(foldhash::fast::FixedState::with_seed(0)) }; 2],
});

pub struct Registered(Readies);
impl Registered {
    pub fn waiter(&self) -> &Readies {
        &self.0
    }

    pub fn new(waiter: Readies) -> Self {
        register(&waiter);
        Self(waiter)
    }

    /// The helper ledger already pins the same inbox. It takes responsibility
    /// for removing the route on END or abandonment.
    pub fn hand_over(self, unit: &mut crate::unit::ledger::UnitCtx, member: quiescence::Member) {
        debug_assert!(std::ptr::eq(&*self.0.0, &*unit.port));
        if let Some(view) = self.0.run_view() {
            member.hand_over(view);
        }
        unit.owns_registration = true;
        let registered = std::mem::ManuallyDrop::new(self);
        // SAFETY: the suppressed destructor is the only other reader. This
        // releases the pin and leaves the route with the ledger.
        drop(unsafe { std::ptr::read(&registered.0) });
    }
}

impl crate::unit::ledger::UnitCtx {
    pub fn scheduler_waiter(&self) -> Readies {
        debug_assert!(self.owns_registration);
        Readies(self.port.clone())
    }

    /// The returning guard keeps the helper active through END publication.
    pub fn retire_scheduler(&mut self) -> Option<quiescence::Member> {
        if !std::mem::take(&mut self.owns_registration) {
            return None;
        }
        unregister_port(&self.port);
        let view = self.port.scheduler().run();
        if let Some(view) = &view {
            self.port.scheduler().quiet.unquiet(view);
        }
        view.map(quiescence::Member::from_helper)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        unregister(&self.0);
    }
}

#[inline(never)]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub fn register(waiter: &Readies) {
    debug_assert_eq!(waiter.slot.load(Ordering::Relaxed), 0);
    let execution = crate::run_stop::current_end().map_or(0, |end| std::ptr::from_ref(end).addr());
    let view = waiter.run_view().map_or(0, RunView::tag);

    let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let slot_idx = if reg.free != 0 {
        let reused = reg.free - 1;
        reg.free = reg.meta[reused as usize].next_free;
        reused
    } else {
        let next = reg.meta.len() as u32;
        if next == MAX_SLOT_ID {
            drop(reg);
            crate::run_stop::stop_static(b"HostHandles");
        }
        reg.meta.push(SlotMeta::default());
        next
    };

    for (index, key) in [(EXECUTION, execution), (VIEW, view)] {
        if key != 0 {
            let list = reg.indexes[index].entry(key).or_default();
            let position = list.len() as u32;
            list.push(slot_idx);
            reg.meta[slot_idx as usize].memberships[index] = Membership { key, position };
        }
    }

    let (chunk, offset) = get_or_init_chunk(&mut reg, slot_idx as usize);
    {
        let mut entries = chunk.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = &mut entries[offset];
        debug_assert!(entry.waiter.is_none());
        entry.min_seq = TOKENS.load(Ordering::Acquire);
        entry.waiter = Some(waiter.clone());
    }
    waiter.slot.store(slot_idx + 1, Ordering::Release);
}

pub fn unregister(waiter: &Readies) {
    unregister_port(&waiter.0);
}

/// A port holds at most one registration: each register pairs with one
/// unregister. O(1) removal; its pin drops after all locks release.
#[inline(never)]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn unregister_port(port: &crate::unit::ledger::Port) {
    let slot_id = port.scheduler().slot.swap(0, Ordering::AcqRel);
    if slot_id == 0 {
        return;
    }
    let slot_idx = slot_id - 1;
    let removed = {
        let mut reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let Registry {
            meta,
            indexes,
            free,
        } = &mut *reg;
        let memberships = std::mem::take(&mut meta[slot_idx as usize].memberships);
        for (index, Membership { key, position }) in memberships.into_iter().enumerate() {
            if key == 0 {
                continue;
            }
            if let Some(list) = indexes[index].get_mut(&key) {
                list.swap_remove(position as usize);
                if let Some(&moved) = list.get(position as usize) {
                    meta[moved as usize].memberships[index].position = position;
                }
                if list.is_empty() {
                    indexes[index].remove(&key);
                }
            }
        }
        let removed = get_chunk(slot_idx as usize).and_then(|(chunk, offset)| {
            let mut entries = chunk.0.lock().unwrap_or_else(|e| e.into_inner());
            entries[offset].waiter.take()
        });
        meta[slot_idx as usize].next_free = *free;
        *free = slot_id;
        removed
    };
    drop(removed);
}
impl SchedulerWake {
    /// After a ready is published: a quiet member is active again.
    #[inline]
    fn wake_member(&self) {
        if let Some(view) = self.run_view() {
            self.quiet.wake(view);
        }
    }
}

impl Drop for SchedulerWake {
    fn drop(&mut self) {
        let view = *self.run.get_mut();
        if !view.is_null() {
            // SAFETY: bind left this strong count with the wake.
            drop(unsafe { Arc::from_raw(view) });
        }
        self.drop_queue();
    }
}

#[inline(never)]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
fn collect_waiters(index: usize, key: usize) -> Vec<Readies> {
    let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slots) = reg.indexes[index].get(&key) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(slots.len());
    for &slot_idx in slots {
        if let Some((chunk, offset)) = get_chunk(slot_idx as usize) {
            let entries = chunk.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(waiter) = entries[offset].waiter.clone() {
                out.push(waiter);
            }
        }
    }
    out
}

pub(crate) fn wake_execution(end: &crate::run_stop::RunEnd) {
    for waiter in collect_waiters(EXECUTION, std::ptr::from_ref(end).addr()) {
        waiter.notify();
    }
}

/// Post a Process stop token to schedulers of the Place that issued it.
pub fn ready_execution(end: &crate::run_stop::RunEnd, token: u64) {
    for waiter in collect_waiters(EXECUTION, std::ptr::from_ref(end).addr()) {
        waiter.push(token);
    }
}

/// Wake every registered waiter of `view` when the last active member leaves
/// while the rest are quiet, so the last to quiet again decides (token 0 is no
/// operation's).
pub(super) fn wake_run_view(view: &RunView) {
    for waiter in collect_waiters(VIEW, view.tag()) {
        waiter.push(0);
    }
}

/// Whether any registered waiter of `view` has a posted ready whose publisher
/// has not yet restored `view.active` (e.g. an outside publisher delayed
/// between posting the ready and `Quiet::unquiet`).
pub(super) fn any_pending_in_view(view: &RunView) -> bool {
    let reg = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slots) = reg.indexes[VIEW].get(&view.tag()) else {
        return false;
    };
    for &slot_idx in slots {
        if let Some((chunk, offset)) = get_chunk(slot_idx as usize) {
            let entries = chunk.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(waiter) = &entries[offset].waiter
                && waiter.has_pending()
            {
                return true;
            }
        }
    }
    false
}

/// A provider readies the Park or Pending operation `token`. It may be called on
/// any thread, from inside a callback or a task: it only records the token, and
/// the operation's scheduler takes it at its next turn, after that turn's
/// cancellation requests and before any task is popped. Taken in W it calls `wait`; in I it calls `resume`. Readies of one
/// token in one turn are one wake. A token that is unknown, whose operation has
/// delivered, or whose operation is queued or running (between parks) is
/// dropped; a ready given while `issue` runs is taken after the operation parks
/// in I, so `resume` follows it. `resume` may answer Pending again.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_ready(token: u64) {
    if token & arms::CHANNEL_TOKEN_TAG != 0 {
        return;
    }
    let slot_id = (token >> SEQ_BITS) as usize;
    let seq = token & SEQ_MASK;
    if slot_id == 0 || seq == 0 {
        return;
    }
    let Some((chunk, offset)) = get_chunk(slot_id - 1) else {
        return;
    };
    let waiter = {
        let entries = chunk.0.lock().unwrap_or_else(|e| e.into_inner());
        let entry = &entries[offset];
        if seq >= entry.min_seq {
            entry.waiter.clone()
        } else {
            None
        }
    };
    if let Some(waiter) = waiter {
        waiter.push(token);
    }
}
