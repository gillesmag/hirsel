//! A helper Unit's run, one dispatcher turn per call (PACK-18).
use super::*;

/// Immutable ABI and result layout shared by siblings. The owner rows are
/// copied while the spawning task pins the entry and survive the helper's END.
pub(super) struct SpawnLayout {
    bindings: Arc<hirsel_rt_kernel::HelperBindings>,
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
        grants: Option<hirsel_rt_kernel::unit::files::Grants>,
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
    homes: tasks::RootHomes<JoinTerms>,
    tape: TapeHelper,
}

/// A spawn can borrow code from its bridge and from the code word in its input.
type EntryPins = [Option<hirsel_rt_kernel::code::CodePin>; 2];

pub(crate) struct Launch {
    pool: Arc<hirsel_rt_kernel::funding::DomainPool>,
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

pub(crate) enum HelperJob {
    Launch(Box<Launch>),
    Running(HelperRecord),
}

/// The dispatcher's language pointer and the ABI's file slot remain valid
/// across claims. The current worker may borrow the run without reborrowing either.
struct HelperAllocation {
    // Settle an abandoned context before retiring its code and grants.
    abi: hirsel_rt_kernel::HelperAbi,
    state: std::cell::UnsafeCell<Option<Helper>>,
    language: std::cell::UnsafeCell<Option<LangUnit>>,
    directory: tasks::Continuations,
    _pinned: std::marker::PhantomPinned,
}

/// Only the typed owner opens the record. Public inbox pins can outlive it.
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

impl hirsel_rt_kernel::unit::ledger::PooledPort<SchedulerHeader> for HelperSlot {
    const POOL: &'static hirsel_rt_kernel::slot_pool::SlotPool<
        hirsel_rt_kernel::unit::ledger::PortAllocation<SchedulerHeader, Self>,
    > = {
        static SLOTS: hirsel_rt_kernel::slot_pool::SlotPool<
            hirsel_rt_kernel::unit::ledger::PortAllocation<SchedulerHeader, HelperSlot>,
        > = hirsel_rt_kernel::slot_pool::SlotPool::new();
        &SLOTS
    };

    fn allocated(_address: *const u8, _bytes: usize) {
        crate::backing_observation::observe!(allocate, _address, _bytes, TaskStorage);
    }

    fn released(_address: *const u8, _bytes: usize) {
        crate::backing_observation::observe!(free, _address, _bytes);
    }
}

pub(crate) struct HelperRecord(
    hirsel_rt_kernel::unit::ledger::PortRecord<SchedulerHeader, HelperSlot>,
);

impl HelperRecord {
    pub(super) fn new(layout: &SpawnLayout) -> Self {
        let slot = HelperAllocation {
            state: std::cell::UnsafeCell::new(None),
            language: std::cell::UnsafeCell::new(None),
            directory: tasks::Continuations::default(),
            abi: hirsel_rt_kernel::HelperAbi::new(layout.bindings.clone()),
            _pinned: std::marker::PhantomPinned,
        };
        let owner = hirsel_rt_kernel::unit::ledger::PortRecord::new(
            SchedulerHeader::unpublished(),
            HelperSlot(std::cell::UnsafeCell::new(std::mem::ManuallyDrop::new(
                slot,
            ))),
        );
        Self(owner)
    }

    pub(super) fn port(&self) -> hirsel_rt_kernel::unit::ledger::PortRef {
        self.0.port()
    }

    fn mount(&mut self) -> (&mut Helper, tasks::RootBindings<'_>) {
        // SAFETY: the worker has the sole claim and the three fields are disjoint.
        unsafe {
            let directory = std::pin::Pin::new_unchecked(&self.0.directory);
            let unit = (*self.0.language.get())
                .as_mut()
                .expect("launched language Unit");
            let helper = (*self.0.state.get()).as_mut().expect("launched helper");
            (helper, tasks::RootBindings::new(directory, Some(unit)))
        }
    }

    fn state(&mut self) -> &mut Option<Helper> {
        // SAFETY: the worker claim grants exclusive access to this field.
        unsafe { &mut *self.0.state.get() }
    }
}

impl Drop for HelperRecord {
    fn drop(&mut self) {
        // SAFETY: this is the only typed owner. Dropping in place retires the
        // directory and grants while publishers retain only the inbox prefix.
        unsafe { std::mem::ManuallyDrop::drop(&mut *self.0.0.get()) };
    }
}

// SAFETY: a launch transfers its captures to one worker; the Unit's claim
// grants that worker exclusive access to its run across a turn.
unsafe impl Send for HelperJob {}

#[allow(clippy::too_many_arguments)]
pub(super) fn helper_job(
    pool: Arc<hirsel_rt_kernel::funding::DomainPool>,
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
    /// The owner and whether it is an unstarted launch.
    pub(crate) fn into_raw(self) -> (usize, bool) {
        match self {
            Self::Launch(launch) => (Box::into_raw(launch).expose_provenance(), true),
            Self::Running(record) => {
                let record = std::mem::ManuallyDrop::new(record);
                // SAFETY: the suppressed destructor is the only other reader.
                let owner = unsafe { std::ptr::read(&record.0) };
                (owner.into_raw().expose_provenance(), false)
            }
        }
    }

    /// # Safety
    /// The pair came from into_raw and this is its only owner.
    pub(crate) unsafe fn from_raw(owner: usize, launch: bool) -> Self {
        unsafe {
            if launch {
                Self::Launch(Box::from_raw(std::ptr::with_exposed_provenance_mut(owner)))
            } else {
                Self::Running(HelperRecord(
                    hirsel_rt_kernel::unit::ledger::PortRecord::from_raw(
                        std::ptr::with_exposed_provenance(owner),
                    ),
                ))
            }
        }
    }

    pub(crate) fn directory_record(&self) -> crate::units::UnitPin {
        let record = match self {
            Self::Launch(launch) => &launch.record,
            Self::Running(record) => record,
        };
        record.0.header().clone()
    }
    pub(crate) fn turn(self) -> Option<(Self, Option<u64>)> {
        if crate::units::on_unit() {
            let stock = &crate::run_stop::current_execution().unwrap().helper_heaps;
            // SAFETY: this turn detaches every context or finishes the run.
            unsafe { stock.with_heap(crate::units::pool().w, |heap| self.dispatch(Some(heap))) }
        } else {
            match tasks::OwnThread::enter() {
                Ok(_thread) => self.dispatch(None),
                Err(stop) => {
                    hirsel_rt_kernel::run_stop::record(stop);
                    None
                }
            }
        }
    }

    fn dispatch(
        self,
        heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
    ) -> Option<(Self, Option<u64>)> {
        let (mut record, mut context, first) = match self {
            Self::Launch(launch) => helper_begin(*launch, heap)?,
            Self::Running(record) => {
                // SAFETY: the previous worker released the Unit after detaching its heap.
                let mut context = record.0.abi.mount().expect("claimed helper");
                unsafe { record.0.directory.bind_helper_heap(&mut context, heap) };
                (record, context, None)
            }
        };
        // SAFETY: the claimed helper keeps its bound language inbox through END.
        let readies = unsafe {
            (*record.0.language.get())
                .as_ref()
                .unwrap()
                .ctx
                .scheduler_waiter()
        };
        let (helper, mut bindings) = record.mount();
        // SAFETY: only the worker that claimed this Unit reaches its dispatcher.
        let turn = unsafe {
            if heap.is_some() {
                helper.run.turn::<true>(
                    &raw mut context,
                    &helper.homes,
                    &mut bindings,
                    first,
                    readies,
                )
            } else {
                helper.run.turn::<false>(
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
                    record.0.directory.bind_helper_heap(&mut context, None);
                    record.0.abi.park(context);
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

fn helper_begin(
    launch: Launch,
    heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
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
        let files = hirsel_rt_kernel::unit::files::HostFiles::Helper(&record.0.abi.files);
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
        let mut homes = match tasks::RootHomes::allocate(terms) {
            Ok(homes) => homes,
            Err((stop, _terms)) => {
                hirsel_rt_kernel::run_stop::record(stop);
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
            hirsel_rt_kernel::tasks::SchedulerProvider::default()
        } else {
            (*run).scheduler
        };
        // The directory is a field of the pinned allocation and remains in place
        // until every wait and the run have finished.
        let directory = std::pin::Pin::new_unchecked(&record.0.directory);
        let mut bindings = tasks::RootBindings::new(directory, Some(lu));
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
                if let hirsel_rt_kernel::run_stop::EndReason::RunStop(stop) = end {
                    hirsel_rt_kernel::run_stop::record(stop);
                }
                record.0.abi.files.close(&mut context);
                return None;
            }
        };
        let member = bindings.member.take().expect("launched helper member");
        drop(bindings);
        registration.hand_over(&mut lu.ctx, member);
        *record.state() = Some(Helper { run, homes, tape });
        Some((record, context, Some(first)))
    }
}

fn helper_end(
    mut record: HelperRecord,
    mut context: Context,
    outcome: Result<u8, hirsel_rt_kernel::run_stop::EndReason>,
) {
    let Helper { run, homes, tape } = record.state().take().unwrap();
    // SAFETY: the run's last turn ended; this Unit still owns its context.
    unsafe {
        // FAIL-17: the root task's stack is gone; code the run's teardown runs
        // on this context, on another stack, is refused nothing.
        drop(run);
        let lu = (*record.0.language.get()).as_mut().unwrap();
        let _active_until_publication = lu.ctx.retire_scheduler();
        let terms = homes.owner();
        context.stack_limit = 0;
        context.stack_floor = 0;
        let failed = match outcome {
            Ok(failed) => failed,
            Err(end) => {
                if let hirsel_rt_kernel::run_stop::EndReason::RunStop(stop) = end {
                    hirsel_rt_kernel::run_stop::record(stop);
                }
                record.0.abi.files.close(&mut context);
                return;
            }
        };
        // The owner carries the surviving connection and Shared node charges
        // until their last release.
        let mut kept = lu
            .operations
            .as_mut()
            .and_then(|ops| ops.charges.take())
            .map(|charges| *charges)
            .unwrap_or_default();
        let survivors = kept
            .retained
            .drain()
            .map(|(k, h)| (k, h.bytes()))
            .chain(kept.homed.drain())
            .collect();
        let payer = context.current.payer();
        let charges = hirsel_rt_kernel::unit::files::hand_over(&record.0.abi.files, payer);
        let residual = terms
            .resources
            .as_ref()
            .and_then(|r| r.grant.as_deref())
            .map_or(0, crate::steps::residual);
        let rb = terms.layout.bytes;
        let ro = &terms.layout.owners;
        let rl = live_rows(homes.result(), if failed == 0 { ro } else { &[] });
        // The END writes each socket in the result as it leaves: detached first.
        let sockets = if failed == 0 {
            detach_sockets(&mut context, homes.result(), socket_offsets(&rl))
        } else {
            None
        };
        let ended = Ended {
            failed: failed != 0,
            causes: CrossedCause::pack_chain(&context.causes),
            result: if failed == 0 {
                item_charge(homes.result(), &rl)
            } else {
                0
            },
            survivors,
            run_grants: payer.run_owned()
                + kept
                    .run_grants
                    .drain(..)
                    .map(|held| held.bytes())
                    .sum::<u64>(),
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
                    residual,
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
        hirsel_rt_kernel::recording::units::replay::drain_survivors(lu.tape);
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
        let mut terms = homes.into_owner();
        // The parent may take END immediately. The publisher pins the entry
        // until publication returns, even when the join runs on another worker.
        let _entry_pins = terms.resources.as_mut().map(|r| {
            r.grant.take();
            std::mem::take(&mut r.pins)
        });
        ctx.end_join(Box::new(JoinOutcome {
            ended,
            terms,
            value: ret,
        }));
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
