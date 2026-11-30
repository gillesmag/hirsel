//! Idle mappings in the unit pool. A Unit holds a guarded turn stack only
//! while a turn of it is on that stack (PACK-18): each worker keeps one spare
//! and the rest wait in the shared retention. Reclamation runs under its own
//! bounded budget so releases never stall maps.
use hirsel_core_ids::launch::Metadata;
use hirsel_rt_kernel::extent::Extent;
use hirsel_rt_kernel::fiber::{Stack, stock::StackStock};
use hirsel_rt_kernel::shards::Slab;
use std::{
    collections::VecDeque,
    sync::{
        Condvar, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
};

#[path = "unit_retention.rs"]
mod retention;
#[path = "unit_stacks.rs"]
mod stacks;
use retention::{Retention, Stock};
pub(super) use stacks::UnitStack;

const MAP_BURST_BEFORE_RECLAIM: usize = 8;
const RECLAIM_TURN_ITEMS: usize = 8;
const RECLAIM_TURN_BYTES: usize = 4 << 20;

type Job = Box<dyn FnOnce() + Send>;

enum Reclaim {
    UnitStack(UnitStack),
    TaskStack(Stack),
    Slab(Slab),
    Page(Extent),
    #[cfg(feature = "record")]
    Tape(Vec<u8>),
}

impl Reclaim {
    fn dispose(self) {
        match self {
            Self::UnitStack(stack) => drop(stack),
            Self::TaskStack(stack) => drop(stack),
            Self::Slab(slab) => slab
                .dispose()
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostMemory")),
            Self::Page(page) => drop(page),
            #[cfg(feature = "record")]
            Self::Tape(bytes) => drop(bytes),
        }
    }
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct MemoryTrace {
    pub(super) map_queue_peak: usize,
    pub(super) releases_disposed: usize,
}

struct Work {
    maps: VecDeque<Job>,
    releases: VecDeque<(usize, Reclaim)>,
    pending_bytes: usize,
    pending_slots: usize,
    sync_dispose_count: usize,
    sync_dispose_bytes: usize,
    purge_idle: bool,
    peak_pending_bytes: usize,
    closing: bool,
    #[cfg(test)]
    trace: MemoryTrace,
}

pub(crate) struct Memory {
    plan: super::UntiedPlan,
    stats: bool,
    launch: OnceLock<hirsel_core_ids::launch::Metadata>,
    retention: Mutex<Retention>,
    /// Each worker's spare turn stack, taken and returned without the
    /// retention lock.
    spares: Vec<Mutex<Option<UnitStack>>>,
    /// Turn stacks Units hold now: running, requeued or parked on one.
    turn_stacks: AtomicUsize,
    /// Units off the CPU on a turn stack, against the plan's budget.
    stackful: AtomicUsize,
    retained_used: AtomicUsize,
    retained_peak: AtomicUsize,
    work: Mutex<Work>,
    ready: Condvar,
}

/// The storage operations a running task can request from its unit pool.
pub(crate) trait SharedMemory:
    hirsel_rt_kernel::extent::HeapStock + hirsel_rt_kernel::fiber::stock::StackStock
{
    fn ready_scratch_bytes(&self) -> usize;
    #[cfg(feature = "record")]
    fn take_tape_buffer(&self) -> Vec<u8>;
    #[cfg(feature = "record")]
    fn put_tape_buffer(&self, bytes: Vec<u8>);
    fn native_metadata(&self, target: &str, n_place: u64, describe: bool) -> Metadata;
}

impl Memory {
    pub(super) fn new(plan: super::UntiedPlan) -> Self {
        let stats = super::xstats_enabled();
        Self {
            plan,
            stats,
            launch: OnceLock::new(),
            retention: Mutex::new(Retention::new(stats)),
            spares: (0..plan.workers).map(|_| Mutex::new(None)).collect(),
            turn_stacks: AtomicUsize::new(0),
            stackful: AtomicUsize::new(0),
            retained_used: AtomicUsize::new(0),
            retained_peak: AtomicUsize::new(0),
            work: Mutex::new(Work {
                maps: VecDeque::new(),
                releases: VecDeque::with_capacity(plan.reclaim_slots.min(64)),
                pending_bytes: 0,
                pending_slots: 0,
                sync_dispose_count: 0,
                sync_dispose_bytes: 0,
                purge_idle: false,
                peak_pending_bytes: 0,
                closing: false,
                #[cfg(test)]
                trace: MemoryTrace::default(),
            }),
            ready: Condvar::new(),
        }
    }

    pub(super) fn start(&'static self, stack_bytes: usize) -> std::io::Result<MemoryThread> {
        let thread = thread::Builder::new()
            .name("hirsel-memory".into())
            .stack_size(stack_bytes)
            .spawn(|| self.run())?;
        Ok(MemoryThread {
            memory: self,
            thread: Some(thread),
        })
    }

    fn try_reserve_retained(&self, bytes: usize) -> bool {
        let cap = self.plan.retained_bytes;
        let Ok(prev) =
            self.retained_used
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                    used.checked_add(bytes).filter(|&next| next <= cap)
                })
        else {
            return false;
        };
        if self.stats || cfg!(test) {
            self.retained_peak
                .fetch_max(prev + bytes, Ordering::Relaxed);
        }
        true
    }

    fn release_retained(&self, bytes: usize) {
        self.retained_used.fetch_sub(bytes, Ordering::AcqRel);
    }

    /// Run `job` on the memory thread at urgent priority.
    pub(super) fn post(&self, job: impl FnOnce() + Send + 'static) {
        // The checker models no memory thread: a scheduled thread runs the
        // job in place, at the point it would be posted.
        #[cfg(test)]
        if super::check::modelled() {
            return job();
        }
        let mut work = self.work.lock().unwrap();
        work.maps.push_back(Box::new(job));
        #[cfg(test)]
        {
            work.trace.map_queue_peak = work.trace.map_queue_peak.max(work.maps.len());
        }
        drop(work);
        self.ready.notify_one();
    }

    /// Map on the memory thread while the running unit parks. Off the pool
    /// (no unit to park) the caller maps in place.
    pub(crate) fn map<T: Send + 'static>(&self, map: impl FnOnce() -> T + Send + 'static) -> T {
        #[cfg(test)]
        if super::check::modelled() {
            return map();
        }
        if !super::in_unit() {
            return map();
        }
        struct Out<T>(*mut Option<T>, *const super::Reply);
        // SAFETY: the parked unit keeps both alive until the reply completes.
        unsafe impl<T: Send> Send for Out<T> {}
        let reply = super::Reply::new();
        let mut answer = None;
        let out = Out(&mut answer, &reply);
        self.post(move || {
            let out = out;
            // SAFETY: as above; nothing touches `out` after the completion.
            unsafe {
                *out.0 = Some(map());
                super::Reply::complete(out.1);
            }
        });
        reply.wait();
        answer.unwrap()
    }

    fn take<T>(
        &self,
        select: impl Fn(&mut Retention) -> &mut Stock<T>,
        fits: impl FnMut(&T) -> bool,
    ) -> Option<T> {
        let (item, bytes) = self.retention.lock().unwrap().take(select, fits)?;
        self.release_retained(bytes);
        Some(item)
    }

    fn keep<T>(
        &self,
        select: impl Fn(&mut Retention) -> &mut Stock<T>,
        item: T,
        bytes: usize,
        reclaim: fn(T) -> Reclaim,
    ) {
        let cap = self.plan.retained_bytes;
        if bytes > cap {
            self.release(bytes, reclaim(item));
            return;
        }
        loop {
            if self.try_reserve_retained(bytes) {
                self.retention.lock().unwrap().keep(select, item, bytes);
                return;
            }
            let evicted = {
                let mut stock = self.retention.lock().unwrap();
                stock.pop_oldest(u64::MAX)
            };
            if let Some((old_bytes, removed)) = evicted {
                self.release_retained(old_bytes);
                self.release(old_bytes, removed);
                continue;
            }
            self.release(bytes, reclaim(item));
            return;
        }
    }

    /// A guarded stack for one turn of a Unit on worker `ix`.
    pub(super) fn take_turn_stack(&self, ix: usize) -> UnitStack {
        self.turn_stacks.fetch_add(1, Ordering::Relaxed);
        if let Some(stack) = self.spares.get(ix).and_then(|s| s.lock().unwrap().take()) {
            return stack;
        }
        self.take(|stock| &mut stock.unit_stacks, |_| true)
            .unwrap_or_else(|| UnitStack::new(self.plan.unit_stack_bytes))
    }

    /// Count one more Unit that leaves the CPU on its stack. With `must`
    /// unset the plan's budget refuses it; the count is returned with the
    /// stack either way.
    pub(super) fn admit_stackful(&self, must: bool) -> bool {
        let budget = self.plan.stackful_units;
        self.stackful
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |held| {
                (must || held < budget).then_some(held + 1)
            })
            .is_ok()
    }

    pub(super) fn release_stackful(&self) {
        self.stackful.fetch_sub(1, Ordering::AcqRel);
    }

    /// Return the stack a Unit's turn has left for good.
    pub(super) fn put_turn_stack(&self, ix: usize, stack: UnitStack) {
        self.turn_stacks.fetch_sub(1, Ordering::Relaxed);
        if let Some(spare) = self.spares.get(ix) {
            let mut spare = spare.lock().unwrap();
            if spare.is_none() {
                *spare = Some(stack);
                return;
            }
        }
        self.put_unit_stack(stack);
    }

    /// The pending bounds include the disposal currently in flight.
    fn release(&self, bytes: usize, release: Reclaim) {
        let mut work = self.work.lock().unwrap();
        if bytes > self.plan.reclaim_bytes - work.pending_bytes
            || work.pending_slots == self.plan.reclaim_slots
        {
            if self.stats || cfg!(test) {
                work.sync_dispose_count += 1;
                work.sync_dispose_bytes += bytes;
            }
            drop(work);
            release.dispose();
            return;
        }
        work.releases.push_back((bytes, release));
        work.pending_slots += 1;
        work.pending_bytes += bytes;
        if self.stats {
            work.peak_pending_bytes = work.peak_pending_bytes.max(work.pending_bytes);
        }
        self.ready.notify_one();
    }

    pub(super) fn has_retained(&self) -> bool {
        self.retained_used.load(Ordering::Acquire) != 0
    }

    pub(super) fn request_idle_purge(&self) {
        self.work.lock().unwrap().purge_idle = true;
        self.ready.notify_one();
    }

    fn purge_stocks(&self, yield_to_maps: bool) {
        if !yield_to_maps {
            for spare in &self.spares {
                drop(spare.lock().unwrap().take());
            }
        }
        // A resumed worker can recycle while purge is in flight. Leave that
        // new stock for the next idle period and return to servicing maps.
        let cutoff = self.retention.lock().unwrap().cutoff();
        loop {
            if yield_to_maps && !self.work.lock().unwrap().maps.is_empty() {
                return;
            }
            let next = self.retention.lock().unwrap().pop_oldest(cutoff);
            match next {
                Some((bytes, item)) => {
                    self.release_retained(bytes);
                    item.dispose();
                }
                None => return,
            }
        }
    }

    fn run(&self) {
        enum Next {
            Map(Job),
            Reclaim(Vec<(usize, Reclaim)>),
            Purge,
            Stop,
        }
        let mut maps_since_reclaim = 0usize;
        loop {
            let next = {
                let mut work = self.work.lock().unwrap();
                while work.maps.is_empty()
                    && work.releases.is_empty()
                    && !work.purge_idle
                    && !work.closing
                {
                    work = self.ready.wait(work).unwrap();
                }
                // Reclamation runs under its own service budget: urgent maps
                // and waiter refills run ahead of background refills and
                // releases unless reclamation queue pressure exceeds half its
                // budget and a map burst has already completed.
                let reclaim_pressured = !work.releases.is_empty()
                    && (work.pending_bytes >= self.plan.reclaim_bytes / 2
                        || work.pending_slots >= self.plan.reclaim_slots / 2);
                if !work.maps.is_empty()
                    && (!reclaim_pressured || maps_since_reclaim < MAP_BURST_BEFORE_RECLAIM)
                {
                    work.purge_idle = false;
                    maps_since_reclaim += 1;
                    Next::Map(work.maps.pop_front().unwrap())
                } else if !work.releases.is_empty() {
                    maps_since_reclaim = 0;
                    let limit = if work.maps.is_empty() {
                        RECLAIM_TURN_ITEMS
                    } else {
                        1
                    };
                    let mut batch = Vec::with_capacity(limit.min(work.releases.len()));
                    let mut batch_bytes = 0usize;
                    while batch.len() < limit {
                        let Some((bytes, item)) = work.releases.pop_front() else {
                            break;
                        };
                        batch_bytes += bytes;
                        batch.push((bytes, item));
                        if batch_bytes >= RECLAIM_TURN_BYTES {
                            break;
                        }
                    }
                    Next::Reclaim(batch)
                } else if work.purge_idle {
                    maps_since_reclaim = 0;
                    work.purge_idle = false;
                    Next::Purge
                } else {
                    Next::Stop
                }
            };
            match next {
                Next::Map(map) => {
                    map();
                }
                Next::Reclaim(batch) => {
                    let mut disposed_bytes = 0usize;
                    let disposed_slots = batch.len();
                    for (bytes, release) in batch {
                        release.dispose();
                        disposed_bytes += bytes;
                    }
                    let mut work = self.work.lock().unwrap();
                    #[cfg(test)]
                    {
                        work.trace.releases_disposed += disposed_slots;
                    }
                    work.pending_bytes -= disposed_bytes;
                    work.pending_slots -= disposed_slots;
                }
                Next::Purge => {
                    hirsel_rt_kernel::task_heap::purge();
                    self.purge_stocks(true);
                }
                Next::Stop => break,
            }
        }
        self.purge_stocks(false);
    }

    #[cfg(test)]
    pub(super) fn cached_unit_stack(&self) -> Option<UnitStack> {
        self.take(|stock| &mut stock.unit_stacks, |_| true)
    }

    pub(super) fn put_unit_stack(&self, stack: UnitStack) {
        let bytes = stack.len();
        self.keep(
            |stock| &mut stock.unit_stacks,
            stack,
            bytes,
            Reclaim::UnitStack,
        );
    }

    pub(super) fn report(&self) {
        let cap = self.plan.retained_bytes;
        let cache = {
            let stock = self.retention.lock().unwrap();
            [
                stock.unit_stacks.report("unit_stack", cap),
                stock.task_stacks.report("task_stack", cap),
                stock.slabs.report("slab", cap),
                stock.pages.report("page", cap),
            ]
        };
        let peak = self.retained_peak.load(Ordering::Relaxed);
        let work = self.work.lock().unwrap();
        eprintln!(
            "pool-memory {} pending_peak={} retained_cap={cap} retained_peak={peak} sync_dispose_count={} sync_dispose_bytes={}",
            cache.join(" "),
            work.peak_pending_bytes,
            work.sync_dispose_count,
            work.sync_dispose_bytes
        );
    }
}

impl SharedMemory for Memory {
    fn ready_scratch_bytes(&self) -> usize {
        self.plan.ready_scratch_bytes
    }

    #[cfg(feature = "record")]
    fn take_tape_buffer(&self) -> Vec<u8> {
        self.take(|stock| &mut stock.tapes, |_| true)
            .unwrap_or_default()
    }

    #[cfg(feature = "record")]
    fn put_tape_buffer(&self, mut bytes: Vec<u8>) {
        let capacity = bytes.capacity();
        if capacity != 0 {
            bytes.clear();
            self.keep(|stock| &mut stock.tapes, bytes, capacity, Reclaim::Tape);
        }
    }

    fn native_metadata(&self, target: &str, n_place: u64, describe: bool) -> Metadata {
        // All units have the same target and leading launch options. Resolve
        // the lazy digest here so its file mapping is also released here.
        // The memory thread resolves it once; later jobs find it set. No
        // worker waits inside `get_or_init`.
        if let Some(launch) = self.launch.get() {
            return launch.clone();
        }
        struct Cell(*const OnceLock<Metadata>);
        // SAFETY: the pool's memory outlives the memory thread's jobs.
        unsafe impl Send for Cell {}
        let cell = Cell(&self.launch);
        let target = target.to_owned();
        self.map(move || {
            let cell = cell;
            // SAFETY: as above.
            let launch = unsafe { &*cell.0 };
            launch
                .get_or_init(|| {
                    let launch =
                        hirsel_rt_kernel::host::native_metadata(&target, n_place, describe);
                    let _ = launch.digest();
                    launch
                })
                .clone()
        })
    }
}

impl StackStock for Memory {
    fn take_task_stack(&self) -> Stack {
        self.take(|stock| &mut stock.task_stacks, |_| true)
            .unwrap_or_else(|| self.map(Stack::new))
    }

    fn put_task_stack(&self, stack: Stack) {
        if stack.is_retired() || hirsel_rt_kernel::run_stop::is_ended() {
            drop(stack);
            return;
        }
        let bytes = stack.committed_bytes();
        self.keep(
            |stock| &mut stock.task_stacks,
            stack,
            bytes,
            Reclaim::TaskStack,
        );
    }
}
// SAFETY: stock releases only detached, empty claims. take_page checks the
// exact granule count, alignment and prefix before transferring the extent.
unsafe impl hirsel_rt_kernel::extent::HeapStock for Memory {
    fn take_slab(&self) -> Option<Slab> {
        self.take(|stock| &mut stock.slabs, |_| true)
    }

    fn put_slab(&self, slab: Slab) {
        self.keep(
            |stock| &mut stock.slabs,
            slab,
            hirsel_rt_kernel::heap::SLAB,
            Reclaim::Slab,
        );
    }

    fn dispose_slab(&self, slab: Slab) {
        self.release(hirsel_rt_kernel::heap::SLAB, Reclaim::Slab(slab));
    }

    fn take_page(&self, granules: usize, align: usize, prefix: usize) -> Option<Extent> {
        self.take(
            |stock| &mut stock.pages,
            |extent| {
                extent.granules() == granules
                    && extent.prefix() == prefix
                    && extent.payload_aligned(align)
            },
        )
    }

    fn put_page(&self, page: Extent) {
        let bytes = page.committed_bytes();
        self.keep(|stock| &mut stock.pages, page, bytes, Reclaim::Page);
    }

    fn map_range(
        &self,
        granules: usize,
        align: usize,
        prefix: usize,
    ) -> Option<hirsel_rt_kernel::heap::Mapping> {
        self.map(move || hirsel_rt_kernel::extent::reserve_range(granules, align, prefix))
    }
}

pub(super) struct MemoryThread {
    memory: &'static Memory,
    thread: Option<JoinHandle<()>>,
}

impl Drop for MemoryThread {
    fn drop(&mut self) {
        self.memory.work.lock().unwrap().closing = true;
        self.memory.ready.notify_one();
        self.thread.take().unwrap().join().unwrap();
    }
}

#[cfg(test)]
#[path = "unit_memory_tests.rs"]
mod tests;
