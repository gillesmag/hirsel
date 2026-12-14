//! Unit identity publication and reuse. Records outlive their registrations.
use super::*;
use crate::readiness::quiescence::RunView;

const CHUNK: usize = 256;
const CHUNKS_PER_GROUP: usize = 256;
/// The index pins the occupant through its last dispatch. A foreign reader
/// takes a pin under the chunk lock and then checks the generation on the
/// occupant itself. A reused ID can therefore publish a new record while
/// old port publishers or directory readers still hold the previous one.
pub(crate) type UnitPin = crate::unit::ledger::PortOwner<Unit>;

pub struct Chunk(Mutex<[Option<UnitPin>; CHUNK]>);

impl Chunk {
    fn new() -> Self {
        Self(Mutex::new([const { None }; CHUNK]))
    }

    fn get(&self, id: u32) -> Option<UnitPin> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[id as usize % CHUNK]
            .clone()
    }
}

type Group = [OnceLock<Box<Chunk>>; CHUNKS_PER_GROUP];

pub struct UnitDirectory {
    first_group: OnceLock<Box<[OnceLock<Box<Chunk>>]>>,
    first_group_len: usize,
    overflow: Box<[OnceLock<Box<Group>>]>,
    capacity: u32,
    // Serialize ID reuse and the live count with retirement so a concurrent
    // spawner never sees a full directory while a slot is being returned.
    claims: Mutex<Claims>,
}

pub(super) struct RootOwner {
    pub(super) order: crate::sim_hooks::SimEventSeq,
    pub(super) execution: Arc<crate::run_stop::Execution>,
    pub(super) ended: Box<dyn FnOnce() + Send>,
    pub(super) units: usize,
}

struct Claims {
    hosted: std::collections::HashMap<usize, RootOwner>,
    /// Each execution's live Unit slots in canonical ascending order, so its
    /// stop wakes only its own in deterministic order (never `HashSet` random order).
    members: std::collections::HashMap<usize, std::collections::BTreeSet<u32>>,
    next_hosted: u64,
    first_generation: u32,
    next_generation: u64,
    admitting: bool,
    next: u32,
    spare: Vec<UnitKey>,
}

impl Claims {
    fn join(&mut self, execution: usize, key: UnitKey) {
        self.next_generation = self.next_generation.max(u64::from(key.generation()) + 1);
        self.members
            .entry(execution)
            .or_default()
            .insert(key.slot());
    }

    fn leave(&mut self, execution: usize, slot: u32) {
        if let Some(slots) = self.members.get_mut(&execution) {
            slots.remove(&slot);
            if slots.is_empty() {
                self.members.remove(&execution);
            }
        }
    }
}

impl UnitDirectory {
    pub(super) fn new(
        initial: usize,
        capacity: u32,
        logical_units_hint: u64,
        first_generation: u32,
    ) -> Self {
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
                members: Default::default(),
                next_hosted: 0,
                first_generation,
                next_generation: u64::from(first_generation),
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

    pub fn chunk(&self, id: u32) -> Option<&Chunk> {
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

    pub fn get(&self, id: u32) -> Option<UnitPin> {
        self.chunk(id)?.get(id)
    }

    #[cfg(feature = "unit-check")]
    pub(super) fn raw(&self, id: u32) -> Option<UnitPin> {
        self.chunk(id)?
            .0
            .peek(|entries| entries[id as usize % CHUNK].clone())
            .flatten()
    }

    fn install(&self, occupant: UnitPin) {
        let id = occupant.id();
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
        let previous = chunk
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[id as usize % CHUNK]
            .replace(occupant);
        debug_assert!(previous.is_none());
    }

    pub(super) fn claim_initial_key(
        &self,
        id: u32,
        execution: &crate::run_stop::Execution,
    ) -> UnitKey {
        let mut claims = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = UnitKey::new(id, claims.first_generation);
        claims.join(ptr::from_ref(execution).addr(), key);
        key
    }

    pub(super) fn next_generation(&self) -> u64 {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_generation
    }

    pub(super) fn open_admission(&self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admitting = true;
    }

    pub(super) fn close_admission(&self) {
        let mut owners = {
            let mut claims = self
                .claims
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            claims.admitting = false;
            claims
                .hosted
                .values()
                .map(|root| (root.order, root.execution.clone()))
                .collect::<Vec<_>>()
        };
        owners.sort_unstable_by_key(|(order, _)| *order);
        // A stop wakes through this directory, so release the claims lock first.
        for (_, owner) in owners {
            owner.request_host_stop();
        }
        if LIVE.load(Ordering::SeqCst) == 0 {
            host_calls::stop_pool(&pool());
        }
    }

    fn claim_locked(&self, claims: &mut Claims, execution: usize) -> Result<UnitKey, usize> {
        let live = LIVE.load(Ordering::SeqCst);
        let claim = if let Some(spare) = claims.spare.pop() {
            spare
        } else if claims.next < self.capacity {
            let id = claims.next;
            claims.next += 1;
            UnitKey::new(id, claims.first_generation)
        } else {
            return Err(live);
        };
        LIVE.fetch_add(1, Ordering::SeqCst);
        claims.join(execution, claim);
        crate::telemetry::on_unit_join(execution, claim.slot());
        Ok(claim)
    }

    pub(super) fn wake_execution(&self, end: &crate::run_stop::RunEnd) {
        // Retirement and reuse cannot change the owner between this match and
        // the wake. A concurrently admitted Unit is already on its way to run.
        let claims = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Both Generation and its RunEnd are offset-zero prefixes of Execution.
        let owner = std::ptr::from_ref(end).addr();
        for &id in claims.members.get(&owner).into_iter().flatten() {
            // A claimed slot not yet installed is already on its way to run.
            if let Some(unit) = self.get(id) {
                debug_assert_eq!(ptr::from_ref(unit.execution()).addr(), owner);
                wake(&unit);
            }
        }
    }

    /// Publish a finished helper's free record and release its live count.
    /// True when there is no further work and admission is closed.
    #[expect(clippy::expect_used, reason = "a retiring Unit has a chunk")]
    pub(super) fn retire(&self, up: UnitPointer<Unit>) -> bool {
        let mut claims = self
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: retirement owns this live record until it publishes the spare.
        let key = ptr::from_ref(unsafe { &*up.0 }.execution()).addr();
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
        let exec_addr = ptr::from_ref(unit.execution()).addr();
        claims.leave(exec_addr, key.slot());
        crate::telemetry::on_unit_leave(exec_addr, key.slot());
        if last {
            crate::telemetry::forget_execution(exec_addr);
        }
        let abandoned = unit.take_dispatch();
        let chunk = self.chunk(key.slot()).expect("retiring Unit");
        let occupant = chunk
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[key.slot() as usize % CHUNK]
            .take();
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

/// A claimed Unit either enters a new turn or resumes the turn on its
/// suspended stack. A stack-free job never owns both between claims.
#[derive(Default)]
pub(super) enum Dispatch {
    #[default]
    Root,
    Job(Job),
    Suspended(UnitStack),
}

/// The kind of a dispatch, in its port's wake. A helper's job is its own
/// record, so the kind alone names it; the rarer owners wait in the Unit's
/// extensions.
const HOST: u8 = 1;
const LAUNCH: u8 = 2;
const RUNNING: u8 = 3;
const SUSPENDED: u8 = 4;
#[cfg(feature = "unit-check")]
const TURNS: u8 = 5;

impl Unit {
    /// The claim owner leaves its dispatch for the next claim.
    pub(super) fn set_dispatch(&self, dispatch: Dispatch) {
        let (kind, owner) = match dispatch {
            Dispatch::Root => (0, 0),
            Dispatch::Job(Job::Host(body)) => (HOST, Box::into_raw(body).expose_provenance()),
            Dispatch::Job(Job::Helper(helper)) => {
                let (port, launch) = helper.park();
                // SAFETY: every Unit sits behind its port in one allocation.
                debug_assert!(ptr::eq(port, unsafe { UnitPin::port_of(self) }));
                (if launch { LAUNCH } else { RUNNING }, 0)
            }
            #[cfg(feature = "unit-check")]
            Dispatch::Job(Job::Turns(body)) => (TURNS, Box::into_raw(body).expose_provenance()),
            Dispatch::Suspended(stack) => (SUSPENDED, stack.into_raw()),
        };
        if owner != 0 {
            let parked = &self.extensions().parked;
            debug_assert_eq!(parked.load(Ordering::Relaxed), 0, "replaced a parked owner");
            parked.store(owner, Ordering::Relaxed);
        }
        let wake = self.wake();
        debug_assert_eq!(
            wake.dispatch.load(Ordering::Relaxed),
            0,
            "replaced an owned dispatch"
        );
        wake.dispatch.store(kind, Ordering::Relaxed);
    }

    /// The claim owner takes the dispatch the last one left.
    #[expect(clippy::expect_used, reason = "a parked owner has extensions")]
    pub(super) fn take_dispatch(&self) -> Dispatch {
        let wake = self.wake();
        let kind = wake.dispatch.load(Ordering::Relaxed);
        wake.dispatch.store(0, Ordering::Relaxed);
        match kind {
            0 => Dispatch::Root,
            // SAFETY: set_dispatch parked this Unit's own record.
            LAUNCH | RUNNING => Dispatch::Job(Job::Helper(unsafe {
                crate::units_lang::HelperJob::unpark(UnitPin::port_of(self), kind == LAUNCH)
            })),
            _ => {
                let parked = &self.installed_extensions().expect("parked owner").parked;
                let owner = parked.load(Ordering::Relaxed);
                parked.store(0, Ordering::Relaxed);
                // SAFETY: set_dispatch stored exactly one owner of this kind.
                unsafe { parked_owner(kind, owner) }
            }
        }
    }
}

/// # Safety
/// `owner` is the one owner set_dispatch parked for `kind`.
#[expect(clippy::unreachable, reason = "only these kinds are parked")]
pub(super) unsafe fn parked_owner(kind: u8, owner: usize) -> Dispatch {
    // SAFETY: the caller transfers the owner.
    unsafe {
        match kind {
            HOST => Dispatch::Job(Job::Host(Box::from_raw(ptr::with_exposed_provenance_mut(
                owner,
            )))),
            SUSPENDED => Dispatch::Suspended(UnitStack::from_raw(owner)),
            #[cfg(feature = "unit-check")]
            TURNS => Dispatch::Job(Job::Turns(Box::from_raw(ptr::with_exposed_provenance_mut(
                owner,
            )))),
            _ => unreachable!("parked dispatch kind {kind}"),
        }
    }
}

pub enum Job {
    Host(Box<Box<dyn FnOnce() + Send>>),
    Helper(crate::units_lang::HelperJob),
    #[cfg(feature = "unit-check")]
    Turns(Box<Box<dyn FnMut() -> crate::tasks::Turn + Send>>),
}
impl Job {
    pub(crate) fn turn(self) -> Option<(Self, Option<u64>)> {
        match self {
            Self::Host(body) => {
                body();
                None
            }
            Self::Helper(helper) => helper.turn().map(|(job, at)| (Self::Helper(job), at)),
            #[cfg(feature = "unit-check")]
            Self::Turns(mut body) => match body() {
                crate::tasks::Turn::Parked(at) => Some((Self::Turns(body), at)),
                crate::tasks::Turn::Done(()) => None,
            },
        }
    }
}

#[derive(Debug)]
pub enum SpawnErr {
    NotPooled,
    Exhausted {
        live: usize,
        max_units: u32,
        physical: bool,
    },
}

/// Run a new helper beside the caller. Claim its directory slot before
/// changing LIVE, allocating a record or publishing runnable work.
pub fn spawn_job(job: Job) -> Result<(), SpawnErr> {
    spawn_job_placed(job, None)
}

/// Run a new helper bound for its entire lifetime to dedicated shard
/// `shard_offset` (`0..pool().dedicated_shards()`). The caller must have
/// acquired `shard_offset` via [`super::acquire_dedicated_shard`].
pub fn spawn_job_on_dedicated(job: Job, shard_offset: usize) -> Result<(), SpawnErr> {
    spawn_job_placed(job, Some(shard_offset))
}

fn spawn_job_placed(job: Job, shard_offset: Option<usize>) -> Result<(), SpawnErr> {
    if !untied() || cur().is_null() {
        return Err(SpawnErr::NotPooled);
    }
    let p = pool();
    let dedicated_slot = shard_offset.map(|offset| {
        assert!(
            offset < p.dedicated_shards(),
            "dedicated shard offset {offset} out of range (shards={})",
            p.dedicated_shards()
        );
        p.w + offset
    });
    // SAFETY: the caller is the running Unit until it yields.
    let spawner = unsafe { &*cur() };
    let execution = spawner.execution();
    let claim = {
        let mut claims = p
            .units
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if LIVE.load(Ordering::SeqCst) == 0 {
            drop(claims);
            crate::run_stop::stop_static(b"UnitAfterStop");
        }
        let owner = ptr::from_ref(execution).addr();
        match p.units.claim_locked(&mut claims, owner) {
            Ok(claim) => {
                if let Some(root) = claims.hosted.get_mut(&owner) {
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
    publish_job_placed(&p, claim, execution, job, dedicated_slot, || spawner.view());
    Ok(())
}

/// Reserve the execution and its root id in the same admission transaction.
pub fn admit_root(
    execution: Arc<crate::run_stop::Execution>,
    job: Job,
    ended: Box<dyn FnOnce() + Send>,
) -> std::io::Result<()> {
    let p = pool();
    let key = Arc::as_ptr(&execution).addr();
    let claim = {
        let mut claims = p
            .units
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !claims.admitting {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        if claims.hosted.contains_key(&key) {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        let claim = p
            .units
            .claim_locked(&mut claims, key)
            .map_err(|_| std::io::ErrorKind::WouldBlock)?;
        let order = crate::sim_hooks::SimEventSeq(claims.next_hosted);
        claims.next_hosted += 1;
        claims.hosted.insert(
            key,
            RootOwner {
                order,
                execution: execution.clone(),
                ended,
                units: 1,
            },
        );
        claim
    };
    publish_job(&p, claim, &execution, job, RunView::new);
    Ok(())
}

/// A language helper runs in the view its spawner made it a member of. Any
/// other job takes `beside`.
fn publish_job(
    p: &Pool,
    key: UnitKey,
    execution: &crate::run_stop::Execution,
    job: Job,
    beside: impl FnOnce() -> Arc<RunView>,
) {
    publish_job_placed(p, key, execution, job, None, beside);
}

fn publish_job_placed(
    p: &Pool,
    key: UnitKey,
    execution: &crate::run_stop::Execution,
    job: Job,
    dedicated_slot: Option<usize>,
    beside: impl FnOnce() -> Arc<RunView>,
) {
    let (record, view) = match &job {
        Job::Helper(helper) => (helper.directory_record(), helper.launch_view()),
        _ => (UnitPin::dormant(Unit::unpublished()), beside()),
    };
    publish_unit_placed(
        p,
        record,
        key,
        view,
        execution,
        Dispatch::Job(job),
        dedicated_slot,
    );
}

pub fn spawn_language_job(job: Job) {
    if let Err(err) = spawn_job(job) {
        handle_spawn_err(err);
    }
}

/// Spawn a language helper bound to dedicated shard `shard_offset`.
pub fn spawn_language_job_on_dedicated(job: Job, shard_offset: usize) {
    if let Err(err) = spawn_job_on_dedicated(job, shard_offset) {
        handle_spawn_err(err);
    }
}

fn handle_spawn_err(err: SpawnErr) {
    match err {
        SpawnErr::NotPooled => {
            crate::run_stop::raise(crate::run_stop::Stop::from_static(b"UnitsNotPooled"));
        }
        SpawnErr::Exhausted {
            live,
            max_units,
            physical,
        } => {
            if !crate::run_stop::is_contained() {
                crate::process::diagnostic(
                    crate::process::stop_fd(),
                    format!("untied unit limit: live={live} max_units={max_units}\n").as_bytes(),
                );
            }
            crate::run_stop::raise(crate::run_stop::Stop::from_static(if physical {
                b"HostMemory"
            } else {
                b"UnitIdSpace"
            }));
        }
    }
}

pub fn create_unit(id: u32, execution: &crate::run_stop::Execution) {
    let p = pool();
    let key = {
        let mut claims = p
            .units
            .claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = UnitKey::new(id, claims.first_generation);
        claims.join(ptr::from_ref(execution).addr(), key);
        key
    };
    publish_unit(
        &p,
        UnitPin::dormant(Unit::unpublished()),
        key,
        RunView::new(),
        execution,
        Dispatch::Root,
    );
}

impl Dispatch {
    #[expect(clippy::unreachable, reason = "a suspended Unit has a stack")]
    pub(super) fn into_job(self) -> Option<Job> {
        match self {
            Self::Root => None,
            Self::Job(job) => Some(job),
            Self::Suspended(_) => unreachable!("a suspended Unit already owns its stack"),
        }
    }
}

impl Unit {
    /// A public port can exist before its pool key is assigned. Readers of
    /// the directory can see the header only after publish_unit installs it.
    pub(crate) fn unpublished() -> Self {
        Self {
            #[cfg(any(feature = "testing", feature = "prof"))]
            note: Default::default(),
            #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
            observations: Default::default(),
            sanitizer: hirsel_stack::sanitizer::FiberState::new(),
        }
    }
}

#[cfg(feature = "sim-world")]
pub(super) fn publish_initial_job(
    p: &Pool,
    unit: UnitPin,
    key: UnitKey,
    view: Arc<RunView>,
    execution: &crate::run_stop::Execution,
    dispatch: Dispatch,
) {
    publish_unit(p, unit, key, view, execution, dispatch);
}

fn publish_unit(
    p: &Pool,
    unit: UnitPin,
    key: UnitKey,
    view: Arc<RunView>,
    execution: &crate::run_stop::Execution,
    dispatch: Dispatch,
) {
    publish_unit_placed(p, unit, key, view, execution, dispatch, None);
}

#[expect(clippy::unwrap_used, reason = "creation stamps created_ns")]
fn publish_unit_placed(
    p: &Pool,
    unit: UnitPin,
    key: UnitKey,
    view: Arc<RunView>,
    execution: &crate::run_stop::Execution,
    dispatch: Dispatch,
    dedicated_slot: Option<usize>,
) {
    // Only the spawner can initialize the unpublished record. The chunk lock
    // publishes all of these fields before the first lookup or enqueue.
    view.adopt(ptr::from_ref(execution).expose_provenance());
    unit.port().publish_unit(key, view);
    if let Some(shard_ix) = dedicated_slot {
        unit.wake()
            .last_worker
            .store(shard_ix as u32, Ordering::Relaxed);
    }
    unit.state().store(QUEUED, Ordering::Relaxed);
    unit.set_dispatch(dispatch);
    if xstats_enabled() {
        // SAFETY: this fresh Unit is unpublished.
        unsafe { unit.local() }.created_ns.set(Some(now()));
    }
    p.units.install(unit.clone());
    if xstats_enabled() {
        add_stat(S_CREATED, 1);
        // SAFETY: the initial claim has not put this Unit on a worker yet.
        add_stat(
            S_CREATE_NS,
            now() - unsafe { unit.local() }.created_ns.get().unwrap(),
        );
    }
    #[cfg(feature = "sim-world")]
    if crate::sim_hooks::is_active() {
        let _ = crate::sim_hooks::on_unit_spawned(key);
        return;
    }
    enqueue(p, &unit);
}

/// An optional owner installed once by any thread and freed with its record.
pub(super) struct OnceBox<T>(std::sync::atomic::AtomicPtr<T>);

impl<T> OnceBox<T> {
    pub(super) const fn new() -> Self {
        Self(std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()))
    }

    pub(super) fn get(&self) -> Option<&T> {
        // SAFETY: an installed owner lives until the record drops.
        unsafe { self.0.load(Ordering::Acquire).as_ref() }
    }

    pub(super) fn get_or_init(&self, make: fn() -> Box<T>) -> &T {
        if let Some(installed) = self.get() {
            return installed;
        }
        let made = Box::into_raw(make());
        let installed = match self.0.compare_exchange(
            std::ptr::null_mut(),
            made,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => made,
            Err(first) => {
                // SAFETY: the losing owner was never shared.
                drop(unsafe { Box::from_raw(made) });
                first
            }
        };
        // SAFETY: as in get.
        unsafe { &*installed }
    }
}

impl<T> Drop for OnceBox<T> {
    fn drop(&mut self) {
        let installed = *self.0.get_mut();
        if !installed.is_null() {
            // SAFETY: the record's last owner frees what get_or_init installed.
            drop(unsafe { Box::from_raw(installed) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim_hooks::SimEventSeq;

    #[test]
    fn claims_members_iterate_in_canonical_ascending_slot_order() {
        let mut claims = Claims {
            hosted: Default::default(),
            members: Default::default(),
            next_hosted: 0,
            first_generation: 1,
            next_generation: 1,
            admitting: true,
            next: 0,
            spare: Vec::new(),
        };
        let execution = 0xdead_beefusize;
        for slot in [42u32, 3, 19, 0, 7, 100, 1] {
            claims.join(execution, UnitKey::new(slot, 1));
        }
        let ordered: Vec<u32> = claims
            .members
            .get(&execution)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        assert_eq!(ordered, vec![0, 1, 3, 7, 19, 42, 100]);

        claims.leave(execution, 19);
        let after_leave: Vec<u32> = claims
            .members
            .get(&execution)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        assert_eq!(after_leave, vec![0, 1, 3, 7, 42, 100]);
    }

    #[test]
    fn hosted_close_order_follows_admission_seq_not_pointer_address() {
        let mut claims = Claims {
            hosted: Default::default(),
            members: Default::default(),
            next_hosted: 0,
            first_generation: 1,
            next_generation: 1,
            admitting: true,
            next: 0,
            spare: Vec::new(),
        };
        // Insert with descending synthetic pointer keys; admission order must win.
        let keys = [0x9000_0000usize, 0x1000, 0x5000_0000];
        for key in keys {
            let order = SimEventSeq(claims.next_hosted);
            claims.next_hosted += 1;
            claims.hosted.insert(
                key,
                RootOwner {
                    order,
                    execution: Arc::new(crate::run_stop::Execution::standalone()),
                    ended: Box::new(|| {}),
                    units: 1,
                },
            );
        }
        let mut ordered: Vec<(SimEventSeq, usize)> = claims
            .hosted
            .iter()
            .map(|(&addr, root)| (root.order, addr))
            .collect();
        ordered.sort_unstable_by_key(|(order, _)| *order);
        let addrs: Vec<usize> = ordered.into_iter().map(|(_, addr)| addr).collect();
        assert_eq!(addrs, keys);
    }
}
