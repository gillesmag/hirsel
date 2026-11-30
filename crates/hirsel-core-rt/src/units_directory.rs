//! Unit identity publication and reuse. Records outlive their registrations.
use super::*;

const CHUNK: usize = 256;
const CHUNKS_PER_GROUP: usize = 256;
/// The index pins the occupant through its last dispatch. A foreign reader
/// takes a pin under the chunk lock and then checks the generation on the
/// occupant itself. A reused ID can therefore publish a new record while
/// old port publishers or directory readers still hold the previous one.
pub(crate) type UnitRecord = hirsel_rt_kernel::unit::ledger::PortOwner<OnceLock<Unit>>;

#[derive(Clone)]
pub(crate) struct UnitPin(UnitRecord);

impl std::ops::Deref for UnitPin {
    type Target = Unit;
    fn deref(&self) -> &Unit {
        self.0.get().expect("published Unit")
    }
}

struct Chunk(Mutex<[Option<UnitPin>; CHUNK]>);

impl Chunk {
    fn new() -> Self {
        Self(Mutex::new([const { None }; CHUNK]))
    }

    fn get(&self, id: u32) -> Option<UnitPin> {
        self.0.lock().unwrap()[id as usize % CHUNK].clone()
    }
}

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
    spare: Vec<UnitKey>,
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

    pub(super) fn get(&self, id: u32) -> Option<UnitPin> {
        self.chunk(id)?.get(id)
    }

    #[cfg(test)]
    pub(super) fn raw(&self, id: u32) -> Option<UnitPin> {
        self.chunk(id)?
            .0
            .peek(|entries| entries[id as usize % CHUNK].clone())
            .flatten()
    }

    fn install(&self, occupant: UnitPin) {
        let id = occupant.id;
        let (group, chunk) = self.chunk_position(id);
        let pointers: &[OnceLock<Box<Chunk>>] = if group == 0 {
            self.first_group
                .get_or_init(|| (0..self.first_group_len).map(|_| OnceLock::new()).collect())
        } else {
            self.overflow[group - 1]
                .get_or_init(|| Box::new([const { OnceLock::new() }; CHUNKS_PER_GROUP]))
                .as_ref()
        };
        let chunk = pointers[chunk].get_or_init(|| Box::new(Chunk::new()));
        let previous = chunk.0.lock().unwrap()[id as usize % CHUNK].replace(occupant);
        debug_assert!(previous.is_none());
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

    fn claim_locked(&self, claims: &mut Claims) -> Result<UnitKey, usize> {
        let live = LIVE.load(Ordering::SeqCst);
        let claim = if let Some(spare) = claims.spare.pop() {
            spare
        } else if claims.next < self.capacity {
            let id = claims.next;
            claims.next += 1;
            UnitKey::new(id, 0)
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
                wake(&unit);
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
        // The retiring dispatch still owns the occupant through the index.
        let unit = unsafe { &*up.0 };
        let key = unit.key();
        let abandoned = unit.job.take();
        let chunk = self.chunk(key.slot()).expect("retiring Unit");
        let occupant = chunk.0.lock().unwrap()[key.slot() as usize % CHUNK].take();
        if let Some(next) = key.generation().checked_add(1) {
            claims.spare.push(UnitKey::new(key.slot(), next));
        }
        let stop = LIVE.fetch_sub(1, Ordering::SeqCst) == 1 && !claims.admitting;
        drop(claims);
        drop(abandoned);
        drop(occupant);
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

fn publish_job(p: &'static Pool, key: UnitKey, execution: &crate::run_stop::Execution, job: Job) {
    let record = match &job {
        Job::Helper(helper) => helper.directory_record(),
        _ => UnitRecord::dormant(OnceLock::new()),
    };
    let unit = new_unit(key, execution);
    unit.job.set(Some(job));
    publish_unit(p, record, unit);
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
    publish_unit(
        pool(),
        UnitRecord::dormant(OnceLock::new()),
        new_unit(UnitKey::new(id, 0), execution),
    );
}

// A helper's job is set by its spawner before publication. Keeping the job
// out of the shared constructor also keeps its vtable out of the root path.
fn new_unit(key: UnitKey, execution: &crate::run_stop::Execution) -> Unit {
    let unit = Unit {
        id: key.slot(),
        #[cfg(feature = "testing")]
        observed_queue_ns: AtomicU64::new(0),
        #[cfg(feature = "testing")]
        observed_queue_cpu: AtomicU32::new(u32::MAX),
        stack: UnsafeCell::new(None),
        extensions: OnceLock::new(),
        state: AtomicU64::new(u64::from(key.generation()) << 32 | QUEUED),
        inside: AtomicBool::new(false),
        #[cfg(any(test, feature = "charge-observation"))]
        observations: Default::default(),
        execution: AtomicPtr::new(ptr::from_ref(execution).cast_mut()),
        job: Cell::new(None),
        stackful: Cell::new(false),
        sanitizer: hirsel_stack::sanitizer::FiberState::new(),
    };
    if xstats_enabled() {
        // SAFETY: this fresh Unit is unpublished.
        unsafe { unit.local() }.created_ns.set(Some(now()));
    }
    unit
}

fn publish_unit(p: &'static Pool, record: UnitRecord, unit: Unit) {
    assert!(record.set(unit).is_ok(), "Unit published twice");
    let unit = UnitPin(record);
    p.units.install(unit.clone());
    if xstats_enabled() {
        add_stat(S_CREATED, 1);
        // SAFETY: the initial claim has not put this Unit on a worker yet.
        add_stat(
            S_CREATE_NS,
            now() - unsafe { unit.local() }.created_ns.get().unwrap(),
        );
    }
    enqueue(p, &unit);
}

#[cfg(test)]
#[path = "units_directory_tests.rs"]
mod tests;
