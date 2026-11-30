//! A helper Unit's run, one dispatcher turn per call (PACK-18).
use super::*;

/// A helper Unit between turns: everything its run points into, at fixed
/// addresses, so the Unit holds no stack while its run waits (PACK-18).
pub(crate) struct Helper {
    _pins: Vec<hirsel_rt_kernel::code::CodePin>,
    parked: Option<hirsel_rt_kernel::ParkedContext>,
    run: tasks::RootRun,
    grant: Option<Arc<hirsel_rt_kernel::steps::Account>>,
    terms: JoinTerms,
    tape: TapeHelper,
}

pub(crate) struct Launch {
    pool: Arc<hirsel_rt_kernel::funding::DomainPool>,
    hctx: UnitCtx,
    data: Vec<u8>,
    sockets: Option<CrossingSockets>,
    xb: u64,
    xo: Vec<[u64; 4]>,
    terms: JoinTerms,
    run: *const hirsel_rt_kernel::process::Config,
    foreign: *const std::ffi::c_void,
    map_keys: Arc<hirsel_rt_kernel::MapKeys>,
    registry: hirsel_rt_kernel::unit::files::Grants,
    body: Body,
    layout: TaskLayout,
    n: u64,
    steps: Option<u64>,
    member: Member,
    tape: TapeHelper,
    pins: Vec<hirsel_rt_kernel::code::CodePin>,
}

pub(crate) enum HelperJob {
    Launch(Box<Launch>),
    Running(HelperRecord),
}

/// The dispatcher's language pointer and the ABI's file slot remain valid
/// across claims. The current worker may borrow the run without reborrowing either.
struct HelperAllocation {
    state: std::cell::UnsafeCell<Option<Helper>>,
    language: std::cell::UnsafeCell<Option<LangUnit>>,
    directory: tasks::Continuations,
    files: hirsel_rt_kernel::unit::files::UnitFiles,
    _pinned: std::marker::PhantomPinned,
}

pub(crate) struct HelperRecord(std::pin::Pin<Box<HelperAllocation>>);

impl HelperRecord {
    fn new(language: LangUnit, registry: hirsel_rt_kernel::unit::files::Grants) -> Self {
        let owner = Box::pin(HelperAllocation {
            state: std::cell::UnsafeCell::new(None),
            language: std::cell::UnsafeCell::new(Some(language)),
            directory: tasks::Continuations::default(),
            files: hirsel_rt_kernel::unit::files::UnitFiles::new(registry),
            _pinned: std::marker::PhantomPinned,
        });
        crate::backing_observation::observe!(
            allocate,
            std::ptr::from_ref(&*owner).cast(),
            size_of::<HelperAllocation>(),
            TaskStorage,
        );
        Self(owner)
    }

    fn state(&mut self) -> &mut Option<Helper> {
        // SAFETY: the worker claim grants exclusive access to this field.
        unsafe { &mut *self.0.state.get() }
    }
}

impl Drop for HelperRecord {
    fn drop(&mut self) {
        // An abandoned parked context settles its journals with the file slot live.
        drop(self.state().take());
        crate::backing_observation::observe!(
            free,
            std::ptr::from_ref(&*self.0).cast(),
            size_of::<HelperAllocation>(),
        );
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
    run: *const hirsel_rt_kernel::process::Config,
    foreign: *const std::ffi::c_void,
    map_keys: Arc<hirsel_rt_kernel::MapKeys>,
    registry: hirsel_rt_kernel::unit::files::Grants,
    body: Body,
    layout: TaskLayout,
    n: u64,
    steps: Option<u64>,
    member: Member,
    tape: TapeHelper,
    pins: Vec<hirsel_rt_kernel::code::CodePin>,
) -> crate::units::Job {
    crate::units::Job::Helper(HelperJob::Launch(Box::new(Launch {
        pool,
        hctx,
        data,
        sockets,
        xb,
        xo,
        terms,
        run,
        foreign,
        map_keys,
        registry,
        body,
        layout,
        n,
        steps,
        member,
        tape,
        pins,
    })))
}

impl HelperJob {
    pub(crate) fn turn(self) -> Option<(Self, Option<u64>)> {
        if crate::units::running().is_some() {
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
        let (mut record, mut context) = match self {
            Self::Launch(launch) => helper_begin(*launch, heap)?,
            Self::Running(mut record) => {
                let helper = record.state().as_mut().unwrap();
                // SAFETY: the previous worker released the Unit after detaching its heap.
                let mut context = helper.parked.take().expect("claimed helper").mount();
                unsafe { helper.run.bind_helper_heap(&mut context, heap) };
                (record, context)
            }
        };
        let helper = record.state().as_mut().unwrap();
        // SAFETY: only the worker that claimed this Unit reaches its dispatcher.
        let turn = unsafe {
            if heap.is_some() {
                helper.run.turn::<true>(&raw mut context)
            } else {
                helper.run.turn::<false>(&raw mut context)
            }
        };
        match turn {
            tasks::Turn::Parked(deadline) => {
                unsafe {
                    helper.run.bind_helper_heap(&mut context, None);
                    helper.parked = Some(helper.run.park_context(context));
                }
                Some((Self::Running(record), deadline))
            }
            tasks::Turn::Done => {
                helper_end(record, context);
                None
            }
        }
    }
}

fn helper_begin(
    launch: Launch,
    heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
) -> Option<(HelperRecord, Context)> {
    let Launch {
        pool,
        hctx,
        data,
        sockets,
        xb,
        xo,
        terms,
        run,
        foreign,
        map_keys,
        registry,
        body,
        layout,
        n,
        steps,
        member,
        tape,
        pins,
    } = launch;
    // SAFETY: this Unit owns the helper's context and run for its life.
    unsafe {
        // The task record and primary cell are the owner's (outside n).
        let mut context = context::with_funding(
            pool.root(n + 256 + 32, &crate::limit::OPERATIONS),
            *map_keys,
        );
        if let Some(heap) = heap {
            context.share_heap(Arc::clone(heap));
        }
        let grant = crate::steps::install_grant(&mut context, steps);
        context.run = run;
        context.foreign = foreign;
        let mut record = HelperRecord::new(LangUnit::new(hctx, Some(member)), registry);
        let lu = (*record.0.language.get()).as_mut().unwrap();
        lu.cached_map_keys = Some(map_keys);
        let files = hirsel_rt_kernel::unit::files::HostFiles::Helper(&record.0.files);
        #[cfg(feature = "record")]
        tape.iter().for_each(|tape| tape.bind_files(files.open()));
        context.host_files = files;
        if causes::task_start(&mut context).is_err() {
            stop_static(b"UnitLedger");
        }
        let input_extent = (xb as usize).max(layout.input.bytes);
        let result_extent = layout.result.bytes.max(terms.result.bytes as usize);
        let homes = match tasks::RootHomes::new(input_extent, result_extent) {
            Ok(homes) => homes,
            Err(stop) => {
                hirsel_rt_kernel::run_stop::record(stop);
                record.0.files.close(&mut context);
                return None;
            }
        };
        ptr::write_bytes(homes.input(), 0, input_extent);
        ptr::write_bytes(homes.result(), 0, result_extent);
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
        let directory = record.0.as_ref().map_unchecked(|owner| &owner.directory);
        let run = match tasks::RootRun::begin(
            directory,
            &raw mut context,
            body,
            homes,
            layout.input.bytes,
            layout.result.bytes,
            provider,
            Some(lu),
            tape_group(&tape),
        ) {
            Ok(run) => run,
            Err(end) => {
                if let hirsel_rt_kernel::run_stop::EndReason::RunStop(stop) = end {
                    hirsel_rt_kernel::run_stop::record(stop);
                }
                record.0.files.close(&mut context);
                return None;
            }
        };
        *record.state() = Some(Helper {
            _pins: pins,
            parked: None,
            run,
            grant,
            terms,
            tape,
        });
        Some((record, context))
    }
}

fn helper_end(mut record: HelperRecord, mut context: Context) {
    let Helper {
        _pins,
        parked: _,
        run,
        grant,
        terms,
        tape,
    } = record.state().take().unwrap();
    // SAFETY: the run's last turn ended; this Unit still owns its context.
    unsafe {
        // FAIL-17: the root task's stack is gone; code the run's teardown runs
        // on this context, on another stack, is refused nothing.
        let ended = run.finish();
        context.stack_limit = 0;
        context.stack_floor = 0;
        let (failed, homes) = match ended {
            Ok(outcome) => outcome,
            Err(end) => {
                if let hirsel_rt_kernel::run_stop::EndReason::RunStop(stop) = end {
                    hirsel_rt_kernel::run_stop::record(stop);
                }
                record.0.files.close(&mut context);
                return;
            }
        };
        // The owner carries the surviving connection and Shared node charges
        // until their last release.
        let lu = (*record.0.language.get()).as_mut().unwrap();
        let mut kept = lu
            .charges
            .take()
            .map(|charges| *charges)
            .unwrap_or_default();
        let survivors = kept
            .retained
            .drain()
            .map(|(k, h)| (k, h.bytes()))
            .chain(kept.homed.drain())
            .collect();
        let payer = context.current.payer();
        let charges = hirsel_rt_kernel::unit::files::hand_over(&record.0.files.grants, payer);
        let residual = grant.as_deref().map_or(0, crate::steps::residual);
        let rb = terms.result.bytes;
        let ro = &terms.result.owners;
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
        record.0.files.close(&mut context);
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
        ctx.end_join(Box::new(JoinOutcome {
            ended,
            terms,
            value: ret,
        }));
    }
}
