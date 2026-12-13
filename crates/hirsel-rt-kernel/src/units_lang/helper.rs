//! A helper Unit's run, one dispatcher turn per call (PACK-18).
use super::*;

/// Immutable ABI and result layout shared by siblings. The owner rows are
/// copied while the spawning task pins the entry and survive the helper's END.
pub(super) struct SpawnLayout {
    bindings: Arc<crate::HelperBindings>,
    homes: tasks::RootShape,
    resume: std::sync::OnceLock<tasks::ResumeTarget>,
    pub(super) bytes: u64,
    pub(super) logical: u64,
    pub(super) owners: Vec<[u64; 4]>,
}

impl SpawnLayout {
    pub(super) fn for_entry(
        context: &Context,
        entry: &SpawnEntry,
        private_bytes: u64,
        grants: Option<crate::unit::files::Grants>,
        cached: &mut Option<Arc<Self>>,
    ) -> Arc<Self> {
        let root_limit = private_bytes
            .checked_add(charge::TASK_RECORD + charge::CAUSE_CELL)
            .unwrap_or_else(|| stop_static(b"UnitLedger"));
        let bindings = context.helper_bindings(
            root_limit,
            grants,
            cached.as_ref().map(|shape| &shape.bindings),
        );
        let logical = entry.layout.result.logical as u64;
        let homes = tasks::RootShape::new(
            entry.layout.input.bytes,
            entry.layout.result.bytes,
            entry.x.bytes as usize,
            entry.r.bytes as usize,
        );
        if let Some(shape) = cached
            && Arc::ptr_eq(&shape.bindings, &bindings)
            && shape.bytes == entry.r.bytes
            && shape.homes == homes
            && shape.logical == logical
            && shape.owners == entry.r.owners()
        {
            return shape.clone();
        }
        let shape = Arc::new(Self {
            bindings,
            logical,
            resume: Default::default(),
            homes,
            bytes: entry.r.bytes,
            owners: entry.r.owned(),
        });
        *cached = Some(shape.clone());
        shape
    }
}

/// A helper Unit between turns: everything its run points into, at fixed
/// addresses, so the Unit holds no stack while its run waits (PACK-18).
pub(crate) struct Helper {
    run: tasks::RootRun,
    homes: tasks::RootHomes<HelperLayout>,
    tape: TapeHelper,
}

/// A running helper's homes keep only the layout its siblings share. Its
/// join resources wait in the Unit's spill until END rejoins them.
struct HelperLayout(Arc<SpawnLayout>);

/// A spawn can borrow code from its bridge and from the code word in its input.
type EntryPins = [Option<crate::code::CodePin>; 2];

pub(crate) struct Launch {
    pool: Arc<crate::funding::DomainPool>,
    hctx: UnitCtx,
    data: Vec<u8>,
    sockets: Option<CrossingSockets>,
    xb: u64,
    xo: Vec<[u64; 4]>,
    terms: JoinTerms,
    record: HelperRecord,
    body: Body,
    steps: Option<u64>,
    member: Member,
    tape: TapeHelper,
    pins: EntryPins,
}

pub enum HelperJob {
    Launch(Box<Launch>),
    Running(HelperRecord),
}

/// A launch waits in the record it will run until its first claim, so a
/// parked helper's dispatch is its own record and needs no owner word.
#[derive(Default)]
enum HelperState {
    #[default]
    Idle,
    Launch(Box<Launch>),
    Running(Helper),
}

/// The dispatcher's language pointer and the ABI's file slot remain valid
/// across claims. The current worker may borrow the run without reborrowing either.
struct HelperAllocation {
    // Settle an abandoned context before retiring its code and grants.
    abi: crate::HelperAbi,
    state: std::cell::UnsafeCell<HelperState>,
    language: std::cell::UnsafeCell<Option<LangUnit>>,
    directory: tasks::Continuations,
    _pinned: std::marker::PhantomPinned,
}

/// Only the typed owner opens the record. Public inbox pins can outlive it.
#[repr(transparent)]
struct HelperSlot(std::cell::UnsafeCell<std::mem::ManuallyDrop<HelperAllocation>>);

// SAFETY: the dispatcher transfers one typed owner, which holds the Unit's
// exclusive claim. The public port never exposes these fields. The typed
// owner drops them in place before releasing its pin.
unsafe impl Send for HelperSlot {}
unsafe impl Sync for HelperSlot {}

impl std::ops::Deref for HelperSlot {
    type Target = HelperAllocation;
    fn deref(&self) -> &Self::Target {
        // SAFETY: only the typed owner reads the slot, before retirement.
        unsafe { &*self.0.get() }
    }
}

type SchedulerHeader = crate::units::Unit;

impl HelperAllocation {
    fn directory(&self) -> tasks::DirectoryRef {
        // SAFETY: this directory is a field of a pinned pooled helper record.
        unsafe { tasks::DirectoryRef::pooled(std::pin::Pin::new_unchecked(&self.directory)) }
    }
}

/// A helper's root deadline and child table wait in its Unit's extensions.
/// # Safety
/// The directory is the field of a live helper record, and the caller holds
/// its Unit's claim.
unsafe fn pooled_rare(
    directory: *const tasks::Continuations,
    install: bool,
) -> Option<*mut tasks::RootRare> {
    // SAFETY: the record is the tail of its Unit's pooled port allocation.
    unsafe {
        let tail = directory
            .byte_sub(std::mem::offset_of!(HelperAllocation, directory))
            .cast::<HelperSlot>();
        let unit =
            crate::unit::ledger::PortAllocation::<SchedulerHeader, HelperSlot>::record_of(tail);
        let extensions = if install {
            Some((*unit).extensions())
        } else {
            (*unit).installed_extensions()
        };
        extensions.map(|extensions| extensions.root.get())
    }
}

impl crate::unit::ledger::PooledPort<SchedulerHeader> for HelperSlot {
    const POOL: &'static crate::slot_pool::SlotPool<
        crate::unit::ledger::PortAllocation<SchedulerHeader, Self>,
    > = {
        static SLOTS: crate::slot_pool::SlotPool<
            crate::unit::ledger::PortAllocation<SchedulerHeader, HelperSlot>,
        > = crate::slot_pool::SlotPool::new();
        &SLOTS
    };
    const KIND: usize = 2;

    fn allocated(_address: *const u8, _bytes: usize) {
        crate::backing_observation::observe!(allocate, _address, _bytes, TaskStorage);
    }

    fn released(_address: *const u8, _bytes: usize) {
        crate::backing_observation::observe!(free, _address, _bytes);
    }
}

pub(crate) struct HelperRecord(crate::unit::ledger::PortRecord<SchedulerHeader, HelperSlot>);

impl HelperRecord {
    pub(super) fn new(layout: &SpawnLayout) -> Self {
        tasks::DirectoryRef::route_pooled(pooled_rare);
        let slot = HelperAllocation {
            state: std::cell::UnsafeCell::new(HelperState::Idle),
            language: std::cell::UnsafeCell::new(None),
            directory: tasks::Continuations::default(),
            // SAFETY: the launch, then the homes, then the join pin this layout.
            abi: unsafe { crate::HelperAbi::new(&layout.bindings) },
            _pinned: std::marker::PhantomPinned,
        };
        let owner = crate::unit::ledger::PortRecord::new(
            SchedulerHeader::unpublished(),
            HelperSlot(std::cell::UnsafeCell::new(std::mem::ManuallyDrop::new(
                slot,
            ))),
        );
        Self(owner)
    }

    pub(super) fn port(&self) -> crate::unit::ledger::PortRef {
        self.0.port()
    }

    #[expect(
        clippy::expect_used,
        clippy::unreachable,
        reason = "a mounted helper is launched"
    )]
    fn mount(&mut self) -> (&mut Helper, tasks::RootBindings<'_>) {
        // SAFETY: the worker has the sole claim and the three fields are disjoint.
        unsafe {
            let directory = self.0.directory();
            let unit = (*self.0.language.get())
                .as_mut()
                .expect("launched language Unit");
            let HelperState::Running(helper) = &mut *self.0.state.get() else {
                unreachable!("launched helper")
            };
            (helper, tasks::RootBindings::new(directory, Some(unit)))
        }
    }

    fn state(&mut self) -> &mut HelperState {
        // SAFETY: the worker claim grants exclusive access to this field.
        unsafe { &mut *self.0.state.get() }
    }

    /// A launched helper's run and the launch bindings its homes pin.
    #[expect(clippy::unreachable, reason = "a parked helper is launched")]
    fn parked(&mut self) -> (&mut tasks::RootRun, *const crate::HelperBindings) {
        let HelperState::Running(helper) = self.state() else {
            unreachable!("launched helper")
        };
        let launch: *const crate::HelperBindings = &*helper.homes.owner().0.bindings;
        (&mut helper.run, launch)
    }
}

impl Drop for HelperRecord {
    fn drop(&mut self) {
        // SAFETY: this is the only typed owner. Dropping in place retires the
        // directory and grants while publishers retain only the inbox prefix.
        // An abandoned run's spill keeps the old field order: operations
        // before the root frame and homes, code pins and grants after them.
        unsafe {
            let slot: *mut HelperAllocation = self.0.0.get().cast();
            let extensions = self.0.header().installed_extensions();
            let mut spill = extensions
                .map(|extensions| std::mem::take(&mut *extensions.spill.get()))
                .unwrap_or_default();
            if let HelperState::Running(helper) = &mut *(*slot).state.get()
                && let Some(control) = helper.run.take_abi()
            {
                let launch = &helper.homes.owner().0.bindings;
                (*slot).abi.abandon(control, launch);
            }
            std::ptr::drop_in_place(&raw mut (*slot).abi);
            drop(spill.take_operations());
            std::ptr::drop_in_place(&raw mut (*slot).state);
            drop(spill);
            std::ptr::drop_in_place(&raw mut (*slot).language);
            if let Some(extensions) = extensions {
                drop(std::mem::take(&mut *extensions.root.get()));
            }
            std::ptr::drop_in_place(&raw mut (*slot).directory);
        }
    }
}

// SAFETY: a launch transfers its captures to one worker; the Unit's claim
// grants that worker exclusive access to its run across a turn.
unsafe impl Send for HelperJob {}

#[allow(clippy::too_many_arguments)]
pub fn helper_job(
    pool: Arc<crate::funding::DomainPool>,
    hctx: UnitCtx,
    data: Vec<u8>,
    sockets: Option<CrossingSockets>,
    xb: u64,
    xo: Vec<[u64; 4]>,
    terms: JoinTerms,
    record: HelperRecord,
    body: Body,
    steps: Option<u64>,
    member: Member,
    tape: TapeHelper,
    pins: EntryPins,
) -> crate::units::Job {
    crate::units::Job::Helper(HelperJob::Launch(Box::new(Launch {
        pool,
        hctx,
        data,
        sockets,
        xb,
        xo,
        terms,
        record,
        body,
        steps,
        member,
        tape,
        pins,
    })))
}

impl HelperJob {
    /// Leave this job in its own record, which keeps its pin until unpark:
    /// a launch waits in the record's state. Returns the record's port and
    /// whether the job is an unstarted launch.
    pub(crate) fn park(self) -> (*const crate::unit::ledger::Port, bool) {
        match self {
            Self::Launch(launch) => {
                let port = launch.record.0.port_address();
                let state = launch.record.0.state.get();
                // SAFETY: the claim owner has the record's state to itself.
                unsafe { *state = HelperState::Launch(launch) };
                (port, true)
            }
            Self::Running(record) => {
                let record = std::mem::ManuallyDrop::new(record);
                // SAFETY: the suppressed destructor is the only other reader.
                let owner = unsafe { std::ptr::read(&record.0) };
                (owner.into_raw(), false)
            }
        }
    }

    /// # Safety
    /// park left this job on `port`, and this is its only claim owner.
    #[expect(clippy::unreachable, reason = "a parked launch unparks")]
    pub(crate) unsafe fn unpark(port: *const crate::unit::ledger::Port, launch: bool) -> Self {
        // SAFETY: park transferred the record's pin to the record itself.
        let record = HelperRecord(unsafe { crate::unit::ledger::PortRecord::from_raw(port) });
        if !launch {
            return Self::Running(record);
        }
        // The launch holds the parked pin; this one was never counted.
        let record = std::mem::ManuallyDrop::new(record);
        // SAFETY: the claim owner has the record's state to itself.
        match std::mem::take(unsafe { &mut *record.0.state.get() }) {
            HelperState::Launch(launch) => Self::Launch(launch),
            _ => unreachable!("parked launch"),
        }
    }

    pub(crate) fn directory_record(&self) -> crate::units::UnitPin {
        let record = match self {
            Self::Launch(launch) => &launch.record,
            Self::Running(record) => record,
        };
        record.0.header().clone()
    }
    /// The view the spawner made this unstarted helper a member of.
    #[expect(clippy::unreachable, reason = "a launch view is unpublished")]
    pub(crate) fn launch_view(&self) -> Arc<crate::readiness::quiescence::RunView> {
        match self {
            Self::Launch(launch) => launch.member.view(),
            Self::Running(_) => unreachable!("published helper"),
        }
    }
    #[expect(clippy::unwrap_used, reason = "a helper turns in a Unit")]
    pub(crate) fn turn(self) -> Option<(Self, Option<u64>)> {
        if crate::units::on_unit() {
            let stock = &crate::run_stop::current_execution().unwrap().helper_heaps;
            // SAFETY: this turn detaches every context or finishes the run.
            unsafe {
                stock.with_heap(crate::units::pool().total_slots(), |heap| {
                    self.dispatch(Some(heap))
                })
            }
        } else {
            match tasks::OwnThread::enter() {
                Ok(_thread) => self.dispatch(None),
                Err(stop) => {
                    crate::run_stop::record(stop);
                    None
                }
            }
        }
    }

    #[expect(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::unreachable,
        reason = "a dispatched helper is live and a parked one keeps its root"
    )]
    fn dispatch(self, heap: Option<&Arc<crate::task_heap::Heap>>) -> Option<(Self, Option<u64>)> {
        let (mut record, mut context, first) = match self {
            Self::Launch(launch) => helper_begin(*launch, heap)?,
            Self::Running(mut record) => unsafe {
                // SAFETY: the previous worker released the Unit after detaching
                // its heap; its park left this custody in the parked root.
                let (run, launch) = record.parked();
                let control = run.take_abi().expect("parked root");
                let mut context = record.0.abi.mount(control, &*launch);
                record.0.directory().bind_helper_heap(&mut context, heap);
                (record, context, None)
            },
        };
        // SAFETY: the claimed helper keeps its bound language inbox through END.
        let readies = unsafe {
            (*record.0.language.get())
                .as_ref()
                .unwrap()
                .ctx
                .scheduler_waiter()
        };
        let unit: *const crate::units::Unit = &raw const **record.0.header();
        let (helper, mut bindings) = record.mount();
        // SAFETY: only the worker that claimed this Unit reaches its dispatcher.
        let turn = unsafe {
            if heap.is_some() {
                helper.run.turn::<true>(
                    &*unit,
                    &raw mut context,
                    &helper.homes,
                    &mut bindings,
                    first,
                    readies,
                )
            } else {
                helper.run.turn::<false>(
                    &*unit,
                    &raw mut context,
                    &helper.homes,
                    &mut bindings,
                    first,
                    readies,
                )
            }
        };
        drop(bindings);
        match turn {
            tasks::Turn::Parked(deadline) => {
                unsafe {
                    record.0.directory().bind_helper_heap(&mut context, None);
                    let (_, launch) = record.parked();
                    let control = record.0.abi.park(context, &*launch);
                    if record.parked().0.keep_abi(control).is_err() {
                        unreachable!("a parked turn keeps its root")
                    }
                }
                Some((Self::Running(record), deadline))
            }
            tasks::Turn::Done(outcome) => {
                helper_end(record, context, outcome);
                None
            }
        }
    }
}

#[expect(clippy::expect_used, reason = "a launched helper has a member")]
fn helper_begin(
    launch: Launch,
    heap: Option<&Arc<crate::task_heap::Heap>>,
) -> Option<(HelperRecord, Context, Option<tasks::FirstTurn>)> {
    let Launch {
        pool,
        hctx,
        data,
        sockets,
        xb,
        xo,
        mut terms,
        record,
        body,
        steps,
        member,
        tape,
        pins,
    } = launch;
    // SAFETY: this Unit owns the helper's context and run for its life.
    unsafe {
        // The task record and primary cell are the owner's (outside n).
        let bindings = &terms.layout.bindings;
        let mut context = context::with_funding(
            pool.root(bindings.root_limit, &crate::limit::OPERATIONS),
            bindings.keys,
        );
        if let Some(heap) = heap {
            context.share_heap(Arc::clone(heap));
        }
        let grant = crate::steps::install_grant(&mut context, steps);
        let run = bindings.run;
        context.run = run;
        context.foreign = bindings.foreign;
        let mut record = record;
        let lu = (*record.0.language.get()).insert(LangUnit::new(hctx));
        let files = crate::unit::files::HostFiles::Helper(&record.0.abi.files);
        #[cfg(feature = "record")]
        tape.iter().for_each(|tape| tape.bind_files(files.open()));
        context.host_files = files;
        if causes::task_start(&mut context).is_err() {
            stop_static(b"UnitLedger");
        }
        if grant.is_some() || pins.iter().any(Option::is_some) {
            let resources = terms.resources.get_or_insert_with(Box::default);
            resources.grant = grant;
            resources.pins = pins;
        }
        let JoinTerms { layout, resources } = terms;
        let mut homes = match tasks::RootHomes::allocate(HelperLayout(layout)) {
            Ok(homes) => homes,
            Err((stop, _layout)) => {
                crate::run_stop::record(stop);
                record.0.abi.files.close(&mut context);
                return None;
            }
        };
        homes.clear();
        let payer = context.current.payer();
        let xs = live_charge(data.as_ptr(), &xo);
        if xs > 0 && block::admit_storage(payer, Some(xs)).is_err() {
            stop_static(b"UnitLedger");
        }
        unpack(
            &mut context,
            payer,
            &data,
            sockets.as_ref(),
            homes.input(),
            xb,
            &xo,
        );
        drop(data);
        #[cfg(feature = "record")]
        {
            lu.files = files.existing();
            lu.set_tape(tape_group(&tape));
        }
        let provider = if run.is_null() {
            crate::tasks::SchedulerProvider::default()
        } else {
            (*run).scheduler
        };
        // The directory is a field of the pinned allocation and remains in place
        // until every wait and the run have finished.
        let mut bindings = tasks::RootBindings::new(record.0.directory(), Some(lu));
        bindings.member = Some(member);
        let (run, registration, first) = match tasks::RootRun::begin(
            &mut bindings,
            &raw mut context,
            body,
            provider,
            tape_group(&tape),
        ) {
            Ok(run) => run,
            Err(end) => {
                if let crate::run_stop::EndReason::RunStop(stop) = end {
                    crate::run_stop::record(stop);
                }
                record.0.abi.files.close(&mut context);
                return None;
            }
        };
        let member = bindings.member.take().expect("launched helper member");
        drop(bindings);
        registration.hand_over(&mut lu.ctx, member);
        if resources.is_some() {
            (*record.0.header().extensions().spill.get()).resources = resources;
        }
        *record.state() = HelperState::Running(Helper { run, homes, tape });
        Some((record, context, Some(first)))
    }
}

#[expect(
    clippy::unreachable,
    clippy::unwrap_used,
    reason = "an ending helper is live"
)]
fn helper_end(
    mut record: HelperRecord,
    mut context: Context,
    outcome: Result<u8, crate::run_stop::EndReason>,
) {
    let HelperState::Running(Helper { run, homes, tape }) = std::mem::take(record.state()) else {
        unreachable!("ended helper ran")
    };
    // SAFETY: the run's last turn ended; this Unit still owns its context.
    unsafe {
        // FAIL-17: the root task's stack is gone; code the run's teardown runs
        // on this context, on another stack, is refused nothing.
        drop(run);
        let resources = record
            .0
            .header()
            .installed_extensions()
            .and_then(|extensions| (*extensions.spill.get()).resources.take());
        let lu = (*record.0.language.get()).as_mut().unwrap();
        let _active_until_publication = lu.ctx.retire_scheduler();
        let layout = &homes.owner().0;
        context.stack_limit = 0;
        context.stack_floor = 0;
        let failed = match outcome {
            Ok(failed) => failed,
            Err(end) => {
                if let crate::run_stop::EndReason::RunStop(stop) = end {
                    crate::run_stop::record(stop);
                }
                record.0.abi.files.close(&mut context);
                return;
            }
        };
        // The owner carries the surviving connection and Shared node charges
        // until their last release.
        let mut kept = lu
            .ctx
            .lang_operations_mut()
            .and_then(|ops| ops.charges.take())
            .map(|charges| *charges)
            .unwrap_or_default();
        let survivors = kept.drain_survivors();
        // MEM-24: withdraw provide cells charged to this helper's root limit
        // before sampling `usage()` and `run_owned()` for hand-over to the owner.
        context.current.withdraw_root_cells();
        let payer = context.current.payer();
        // What the limit holds before the hand-over refunds: replay must hold
        // the same (recording.md, helper `END`).
        #[cfg(feature = "record")]
        let charge = payer.usage().0;
        let charges = crate::unit::files::hand_over(&record.0.abi.files, payer);
        let residual = resources
            .as_ref()
            .and_then(|r| r.grant.as_deref())
            .map_or(0, crate::steps::residual);
        let rb = layout.bytes;
        let ro = &layout.owners;
        let rl = live_rows(homes.result(), if failed == 0 { ro } else { &[] });
        // The END writes each socket in the result as it leaves: detached first.
        let sockets = if failed == 0 {
            detach_sockets(&mut context, homes.result(), socket_offsets(&rl))
        } else {
            None
        };
        let run_grants = payer.run_owned()
            + kept
                .run_grants
                .drain(..)
                .map(|held| held.bytes())
                .sum::<u64>();
        let ended = Ended {
            failed: failed != 0,
            causes: CrossedCause::pack_chain(&context.causes),
            result: if failed == 0 {
                item_charge(homes.result(), &rl)
            } else {
                0
            },
            survivors,
            run_grants,
            charges,
            residual,
            #[cfg(feature = "record")]
            tape_end: tape.as_ref().map(|tape| {
                let causes: Vec<_> = context.causes.iter().collect();
                tape.end(
                    failed != 0,
                    &causes,
                    homes.result(),
                    rb,
                    ro,
                    &raw const context,
                    sockets.as_ref(),
                    (residual, charge, run_grants),
                )
            }),
            #[cfg(feature = "record")]
            replay_survivors: Vec::new(),
        };
        let mut ret = Value::empty();
        if failed == 0 {
            let data = pack(homes.result(), rb, &rl);
            ret.set_item(data, sockets);
            free_owners(None, homes.result(), &rl);
        }
        record.0.abi.files.close(&mut context);
        #[cfg(feature = "record")]
        crate::recording::units::replay::drain_survivors(lu.tape);
        // Its registry designated through the helper's sources until here.
        #[cfg(feature = "record")]
        let tape_group_replaying = tape_group(&tape).is_some_and(|group| group.replaying());
        drop(tape);
        drop(context);
        let language = (*record.0.language.get()).take().unwrap();
        let LangUnit { ctx, .. } = language; // active until publication
        // A replayed stand-alone stream has no joining guest. Its parent
        // reproduces the end independently at its recorded take.
        #[cfg(feature = "record")]
        if tape_group_replaying {
            ctx.end_helper(Some(ret), false);
            return;
        }
        // SAFETY: the parent keeps its join slot until this end is taken.
        let mut terms = JoinTerms {
            layout: homes.into_owner().0,
            resources,
        };
        // The parent may take END immediately. The publisher pins the entry
        // until publication returns, even when the join runs on another worker.
        let _entry_pins = terms.resources.as_mut().map(|r| {
            r.grant.take();
            std::mem::take(&mut r.pins)
        });
        #[cfg(feature = "sim-world")]
        let child_sim_id = crate::sim_hooks::current_unit_id().unwrap_or_default();
        ctx.end_join(Box::new(JoinOutcome {
            ended,
            terms,
            value: ret,
            #[cfg(feature = "sim-world")]
            child_sim_id,
        }));
        #[cfg(feature = "sim-world")]
        if crate::sim_hooks::is_active() {
            crate::sim_hooks::on_crossing(crate::sim_hooks::CrossingPoint::after(
                crate::sim_hooks::CrossingKind::UnitEnd(child_sim_id),
                None,
            ));
        }
    }
}

// SAFETY: the helper pins the immutable layout shared by its siblings.
unsafe impl tasks::HomeLayout for HelperLayout {
    fn shape(&self) -> &tasks::RootShape {
        &self.0.homes
    }

    fn resume_target(&self) -> Option<&std::sync::OnceLock<tasks::ResumeTarget>> {
        Some(&self.0.resume)
    }
}

// SAFETY: the join pins the immutable layout shared by its siblings.
unsafe impl tasks::HomeLayout for JoinTerms {
    fn shape(&self) -> &tasks::RootShape {
        &self.layout.homes
    }

    fn resume_target(&self) -> Option<&std::sync::OnceLock<tasks::ResumeTarget>> {
        Some(&self.layout.resume)
    }
}
