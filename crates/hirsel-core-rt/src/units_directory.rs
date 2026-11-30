//! Unit identity publication and reuse. Records outlive their registrations.
use super::*;

const CHUNK: usize = 256;
const CHUNKS_PER_GROUP: usize = 256;
/// The directory owns each record in place. Claims reserve fresh identifiers
/// under its lock; the bitmap publishes initialized slots to concurrent readers.
struct Chunk {
    records: Box<[UnsafeCell<std::mem::MaybeUninit<Unit>>]>,
    occupied: [AtomicU64; CHUNK / 64],
}

impl Chunk {
    fn new() -> Self {
        Self {
            records: (0..CHUNK)
                .map(|_| UnsafeCell::new(std::mem::MaybeUninit::uninit()))
                .collect(),
            occupied: [const { AtomicU64::new(0) }; CHUNK / 64],
        }
    }
    fn position(&self, id: u32) -> (&AtomicU64, u64) {
        let index = id as usize % CHUNK;
        (&self.occupied[index / 64], 1 << (index % 64))
    }
    fn get(&self, id: u32, bits: u64) -> Option<&Unit> {
        let (_, bit) = self.position(id);
        // SAFETY: only an acquire observation of this slot's published bit is
        // supplied. The record remains in place for the directory's lifetime.
        (bits & bit != 0)
            .then(|| unsafe { (&*self.records[id as usize % CHUNK].get()).assume_init_ref() })
    }
}

// SAFETY: a fresh claim has the only writer until the release publication.
// Once published a slot is accessed through Unit's own synchronization.
unsafe impl Sync for Chunk {}

type Group = [OnceLock<Box<Chunk>>; CHUNKS_PER_GROUP];

pub(super) struct UnitDirectory {
    first_group: OnceLock<Box<[OnceLock<Box<Chunk>>]>>,
    first_group_len: usize,
    overflow: Box<[OnceLock<Box<Group>>]>,
    capacity: u32,
    // Serialize ID reuse and the live count with retirement so a concurrent
    // spawner never sees a full directory while a slot is being returned.
    claims: Mutex<Claims>,
}

pub(super) struct RootOwner {
    pub(super) execution: Arc<crate::run_stop::Execution>,
    pub(super) ended: Box<dyn FnOnce() + Send>,
    pub(super) units: usize,
}

struct Claims {
    hosted: std::collections::HashMap<usize, RootOwner>,
    admitting: bool,
    next: u32,
    spare: Vec<UnitPointer<Unit>>,
}

enum Claim {
    Fresh(u32),
    Reuse(UnitPointer<Unit>),
}

impl UnitDirectory {
    pub(super) fn new(initial: usize, capacity: u32, logical_units_hint: u64) -> Self {
        let hinted_units = logical_units_hint.min(u64::from(capacity)) as usize;
        let first_group_len = hinted_units.div_ceil(CHUNK).min(CHUNKS_PER_GROUP);
        let remaining_chunks = (capacity as usize).div_ceil(CHUNK) - first_group_len;
        let groups = remaining_chunks.div_ceil(CHUNKS_PER_GROUP);
        Self {
            first_group: OnceLock::new(),
            first_group_len,
            overflow: (0..groups).map(|_| OnceLock::new()).collect(),
            capacity,
            claims: Mutex::new(Claims {
                hosted: Default::default(),
                admitting: false,
                next: initial as u32,
                spare: Vec::new(),
            }),
        }
    }

    fn chunk_position(&self, id: u32) -> (usize, usize) {
        let chunk = id as usize / CHUNK;
        match chunk.checked_sub(self.first_group_len) {
            Some(overflow) => (1 + overflow / CHUNKS_PER_GROUP, overflow % CHUNKS_PER_GROUP),
            None => (0, chunk),
        }
    }

    fn chunk(&self, id: u32) -> Option<&Chunk> {
        if id >= self.capacity {
            return None;
        }
        let (group, chunk) = self.chunk_position(id);
        let pointers: &[OnceLock<Box<Chunk>>] = if group == 0 {
            self.first_group.get()?
        } else {
            self.overflow[group - 1].get()?.as_ref()
        };
        pointers[chunk].get().map(Box::as_ref)
    }

    pub(super) fn get(&self, id: u32) -> Option<&Unit> {
        let chunk = self.chunk(id)?;
        chunk.get(id, chunk.position(id).0.load(Ordering::Acquire))
    }

    #[cfg(test)]
    pub(super) fn raw(&self, id: u32) -> Option<&Unit> {
        let chunk = self.chunk(id)?;
        chunk.get(id, chunk.position(id).0.raw())
    }

    fn install(&self, unit: Unit) -> &Unit {
        let index = unit.id as usize;
        let (group, chunk) = self.chunk_position(unit.id);
        let pointers: &[OnceLock<Box<Chunk>>] = if group == 0 {
            self.first_group
                .get_or_init(|| (0..self.first_group_len).map(|_| OnceLock::new()).collect())
        } else {
            self.overflow[group - 1]
                .get_or_init(|| Box::new([const { OnceLock::new() }; CHUNKS_PER_GROUP]))
                .as_ref()
        };
        let chunk = pointers[chunk].get_or_init(|| Box::new(Chunk::new()));
        let id = unit.id;
        let (word, bit) = chunk.position(id);
        let slot = chunk.records[index % CHUNK].get();
        // SAFETY: only the directory's fresh claim for this ID reaches
        // install. Reuse goes through the initialized record in publish_job.
        unsafe { (*slot).write(unit) };
        let previous = word.fetch_or(bit, Ordering::Release);
        debug_assert_eq!(previous & bit, 0);
        // SAFETY: this caller initialized the record above.
        unsafe { (*slot).assume_init_ref() }
    }

    pub(super) fn open_admission(&self) {
        self.claims.lock().unwrap().admitting = true;
    }

    pub(super) fn close_admission(&self) {
        let owners = {
            let mut claims = self.claims.lock().unwrap();
            claims.admitting = false;
            claims
                .hosted
                .values()
                .map(|root| root.execution.clone())
                .collect::<Vec<_>>()
        };
        // A stop wakes through this directory, so release the claims lock first.
        for owner in owners {
            owner.request_host_stop();
        }
        if LIVE.load(Ordering::SeqCst) == 0 {
            host_calls::stop_pool(pool());
        }
    }

    fn claim_locked(&self, claims: &mut Claims) -> Result<Claim, usize> {
        let live = LIVE.load(Ordering::SeqCst);
        let claim = if let Some(spare) = claims.spare.pop() {
            Claim::Reuse(spare)
        } else if claims.next < self.capacity {
            let id = claims.next;
            claims.next += 1;
            Claim::Fresh(id)
        } else {
            return Err(live);
        };
        LIVE.fetch_add(1, Ordering::SeqCst);
        Ok(claim)
    }

    pub(super) fn wake_execution(&self, end: &hirsel_rt_kernel::run_stop::RunEnd) {
        // Retirement and reuse cannot change the owner between this match and
        // the wake. A concurrently admitted Unit is already on its way to run.
        let claims = self.claims.lock().unwrap();
        // Both Generation and its RunEnd are offset-zero prefixes of Execution.
        let owner = std::ptr::from_ref(end)
            .cast::<crate::run_stop::Execution>()
            .cast_mut();
        for id in 0..claims.next {
            if let Some(unit) = self.get(id)
                && unit.execution.load(Ordering::Acquire) == owner
            {
                wake(unit);
            }
        }
    }

    /// Publish a finished helper's free record and release its live count.
    /// True when there is no further work and admission is closed.
    pub(super) fn retire(&self, up: UnitPointer<Unit>) -> bool {
        let mut claims = self.claims.lock().unwrap();
        // SAFETY: retirement owns this live record until it publishes the spare.
        let execution = unsafe { &*up.0 }
            .execution
            .swap(ptr::null_mut(), Ordering::AcqRel);
        let key = execution.addr();
        let last = claims.hosted.get_mut(&key).is_some_and(|owner| {
            owner.units -= 1;
            owner.units == 0
        });
        let owner = if last {
            claims.hosted.remove(&key)
        } else {
            None
        };
        // At the last generation the directory leaves this slot permanently retired.
        if unsafe { &*up.0 }.key().generation() != u32::MAX {
            claims.spare.push(up);
        }
        let stop = LIVE.fetch_sub(1, Ordering::SeqCst) == 1 && !claims.admitting;
        drop(claims);
        if let Some(owner) = owner {
            (owner.ended)();
        }
        stop
    }
}

pub(crate) enum SpawnErr {
    NotPooled(Job),
    Exhausted {
        live: usize,
        max_units: u32,
        physical: bool,
    },
}

/// Run a new helper beside the caller. Claim its directory slot before
/// changing LIVE, allocating a record or publishing runnable work.
pub(crate) fn spawn_job(job: Job) -> Result<(), SpawnErr> {
    if !untied() || cur().is_null() {
        return Err(SpawnErr::NotPooled(job));
    }
    let p = pool();
    // SAFETY: the caller is the running Unit until it yields.
    let execution = unsafe { &*cur() }.execution();
    let claim = {
        let mut claims = p.units.claims.lock().unwrap();
        if LIVE.load(Ordering::SeqCst) == 0 {
            drop(claims);
            hirsel_rt_kernel::run_stop::stop_static(b"UnitAfterStop");
        }
        match p.units.claim_locked(&mut claims) {
            Ok(claim) => {
                if let Some(root) = claims.hosted.get_mut(&ptr::from_ref(execution).addr()) {
                    root.units += 1;
                }
                claim
            }
            Err(live) => {
                return Err(SpawnErr::Exhausted {
                    live,
                    max_units: p.plan.max_units,
                    physical: p.plan.physical_unit_limit,
                });
            }
        }
    };
    publish_job(p, claim, execution, job);
    Ok(())
}

/// Reserve the execution and its root id in the same admission transaction.
pub(crate) fn admit_root(
    execution: Arc<crate::run_stop::Execution>,
    job: Job,
    ended: Box<dyn FnOnce() + Send>,
) -> std::io::Result<()> {
    let p = pool();
    let key = Arc::as_ptr(&execution).addr();
    let claim = {
        let mut claims = p.units.claims.lock().unwrap();
        if !claims.admitting {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        if claims.hosted.contains_key(&key) {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        let claim = p
            .units
            .claim_locked(&mut claims)
            .map_err(|_| std::io::ErrorKind::WouldBlock)?;
        claims.hosted.insert(
            key,
            RootOwner {
                execution: execution.clone(),
                ended,
                units: 1,
            },
        );
        claim
    };
    publish_job(p, claim, &execution, job);
    Ok(())
}

fn publish_job(p: &'static Pool, claim: Claim, execution: &crate::run_stop::Execution, job: Job) {
    match claim {
        Claim::Reuse(up) => {
            // SAFETY: this ended record was removed from the free list.
            // The retired slot cannot be claimed by an old generation.
            let u = unsafe { &*up.0 };
            u.execution
                .store(ptr::from_ref(execution).cast_mut(), Ordering::Release);
            u.status.store(0, Ordering::Relaxed);
            u.stop_fd.set(2);
            if xstats_enabled() {
                u.first_park.set(false);
            }
            u.timer_at.store(u64::MAX, Ordering::Relaxed);
            u.alone_depth.set(0);
            u.job.set(Some(job));
            // SAFETY: only the new owner can access the scheduler-less waiter.
            unsafe { (*u.alone.get()).take() };
            let generation = u64::from(u.key().generation()) + 1;
            u.state.store(generation << 32 | QUEUED, Ordering::Release);
            bump(S_CREATED);
            enqueue(p, u);
        }
        Claim::Fresh(id) => {
            let unit = new_unit(id, execution);
            unit.job.set(Some(job));
            publish_unit(unit);
        }
    }
}

pub(crate) fn spawn_language_job(job: Job) {
    match spawn_job(job) {
        Ok(()) => {}
        Err(SpawnErr::NotPooled(job)) => {
            crate::tasks::spawn_unit_thread(job);
        }
        Err(SpawnErr::Exhausted {
            live,
            max_units,
            physical,
        }) => {
            if !crate::run_stop::is_contained() {
                hirsel_rt_kernel::process::diagnostic(
                    hirsel_rt_kernel::process::stop_fd(),
                    format!("untied unit limit: live={live} max_units={max_units}\n").as_bytes(),
                );
            }
            hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_static(
                if physical {
                    b"HostMemory"
                } else {
                    b"UnitIdSpace"
                },
            ));
        }
    }
}

pub(super) fn create_unit(id: u32, execution: &crate::run_stop::Execution) {
    publish_unit(new_unit(id, execution));
}

// A helper's job is set by its spawner before publication. Keeping the job
// out of the shared constructor also keeps its vtable out of the root path.
fn new_unit(id: u32, execution: &crate::run_stop::Execution) -> Unit {
    let t0 = if xstats_enabled() { now() } else { 0 };
    Unit {
        id,
        #[cfg(feature = "testing")]
        observed_queue_ns: AtomicU64::new(0),
        #[cfg(feature = "testing")]
        observed_queue_cpu: AtomicU32::new(u32::MAX),
        sp: UnsafeCell::new(std::ptr::null_mut()),
        turn: Cell::new(ptr::null()),
        stack: UnsafeCell::new(None),
        heap: UnsafeCell::new(std::cell::OnceCell::new()),
        state: AtomicU64::new(QUEUED),
        inside: AtomicBool::new(false),
        xready: Mutex::new(None),
        xpending: AtomicBool::new(false),
        status: AtomicU8::new(0),
        stop_fd: Cell::new(2),
        created_ns: t0,
        first_park: Cell::new(false),
        timer_at: AtomicU64::new(u64::MAX),
        timer_slot: AtomicU32::new(0),
        timer_next: AtomicU32::new(NONE),
        alone: UnsafeCell::new(std::cell::OnceCell::new()),
        alone_depth: Cell::new(0),
        #[cfg(any(test, feature = "charge-observation"))]
        observations: Default::default(),
        execution: AtomicPtr::new(ptr::from_ref(execution).cast_mut()),
        job: Cell::new(None),
        stackful: Cell::new(false),
        sanitizer: hirsel_stack::sanitizer::FiberState::new(),
    }
}

fn publish_unit(unit: Unit) {
    let unit = pool().units.install(unit);
    if xstats_enabled() {
        add_stat(S_CREATED, 1);
        add_stat(S_CREATE_NS, now() - unit.created_ns);
    }
    enqueue(pool(), unit);
}

#[cfg(test)]
#[path = "units_directory_tests.rs"]
mod tests;
