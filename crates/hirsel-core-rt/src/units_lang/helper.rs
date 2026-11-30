//! A helper Unit's run, one dispatcher turn per call (PACK-18).
use super::*;

/// A helper Unit between turns: everything its run points into, at fixed
/// addresses, so the Unit holds no stack while its run waits (PACK-18).
pub(crate) struct Helper {
    _pins: Vec<hirsel_rt_kernel::code::CodePin>,
    parked: Option<hirsel_rt_kernel::ParkedContext>,
    lu: Box<LangUnit>,
    run: tasks::RootRun,
    grant: Option<Arc<hirsel_rt_kernel::steps::Account>>,
    result: Vec<u8>,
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
    map_keys: hirsel_rt_kernel::MapKeys,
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

/// The profiled allocation owns the root run and the helper resources
/// together. A run on a dedicated stack keeps its own root state on that stack.
pub(crate) struct HelperRecord(Option<Box<Helper>>);

impl HelperRecord {
    fn new(helper: Helper) -> Self {
        let owner = Box::new(helper);
        crate::backing_observation::observe!(
            allocate,
            std::ptr::from_ref(&*owner).cast(),
            size_of::<Helper>(),
            TaskStorage,
        );
        Self(Some(owner))
    }

    fn release(&mut self) -> Box<Helper> {
        let helper = self.0.take().expect("live helper record");
        crate::backing_observation::observe!(
            free,
            std::ptr::from_ref(&*helper).cast(),
            size_of::<Helper>(),
        );
        helper
    }
}

impl Drop for HelperRecord {
    fn drop(&mut self) {
        if self.0.is_some() {
            drop(self.release());
        }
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
    map_keys: hirsel_rt_kernel::MapKeys,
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
                let helper = record.0.as_mut().unwrap();
                // SAFETY: the previous worker released the Unit after detaching its heap.
                let mut context = helper.parked.take().expect("claimed helper").mount();
                unsafe { helper.run.bind_helper_heap(&mut context, heap) };
                (record, context)
            }
        };
        let helper = record.0.as_mut().unwrap();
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
                    helper.parked = Some(context.park());
                }
                Some((Self::Running(record), deadline))
            }
            tasks::Turn::Done => {
                helper_end(*record.release(), context);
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
        let mut context =
            context::with_funding(pool.root(n + 256 + 32, &crate::limit::OPERATIONS), map_keys);
        if let Some(heap) = heap {
            context.share_heap(Arc::clone(heap));
        }
        let grant = crate::steps::install_grant(&mut context, steps);
        context.run = run;
        context.foreign = foreign;
        let mut lu = LangUnit::new(hctx, Some(member));
        lu.helper_files = Some(hirsel_rt_kernel::unit::files::UnitFiles::new(registry));
        let files =
            hirsel_rt_kernel::unit::files::HostFiles::Helper(lu.helper_files.as_ref().unwrap());
        #[cfg(feature = "record")]
        tape.iter().for_each(|tape| tape.bind_files(files.open()));
        context.host_files = files;
        if causes::task_start(&mut context).is_err() {
            stop_static(b"UnitLedger");
        }
        let mut input = vec![0u8; (xb as usize).max(layout.input.bytes)];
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
            input.as_mut_ptr(),
            xb,
            &xo,
        );
        drop(data);
        #[cfg(feature = "record")]
        {
            lu.files = files.existing();
            lu.set_tape(tape_group(&tape));
        }
        let mut result = vec![0u8; layout.result.bytes.max(terms.result.bytes as usize)];
        let provider = if run.is_null() {
            hirsel_rt_kernel::tasks::SchedulerProvider::default()
        } else {
            (*run).scheduler
        };
        let run = match tasks::RootRun::begin(
            &raw mut context,
            body,
            input.as_mut_ptr(),
            result.as_mut_ptr(),
            layout.input.bytes,
            layout.result.bytes,
            provider,
            Some(&mut lu),
            tape_group(&tape),
        ) {
            Ok(run) => run,
            Err(end) => {
                if let hirsel_rt_kernel::run_stop::EndReason::RunStop(stop) = end {
                    hirsel_rt_kernel::run_stop::record(stop);
                }
                lu.helper_files.as_ref().unwrap().close(&mut context);
                return None;
            }
        };
        Some((
            HelperRecord::new(Helper {
                _pins: pins,
                parked: None,
                lu,
                run,
                grant,
                result,
                terms,
                tape,
            }),
            context,
        ))
    }
}

fn helper_end(helper: Helper, mut context: Context) {
    let Helper {
        _pins,
        parked: _,
        mut lu,
        run,
        grant,
        result,
        terms,
        tape,
    } = helper;
    // SAFETY: the run's last turn ended; this Unit still owns its context.
    unsafe {
        // FAIL-17: the root task's stack is gone; code the run's teardown runs
        // on this context, on another stack, is refused nothing.
        let ended = run.finish();
        context.stack_limit = 0;
        context.stack_floor = 0;
        let failed = match ended {
            Ok(failed) => failed,
            Err(end) => {
                if let hirsel_rt_kernel::run_stop::EndReason::RunStop(stop) = end {
                    hirsel_rt_kernel::run_stop::record(stop);
                }
                lu.helper_files.as_ref().unwrap().close(&mut context);
                return;
            }
        };
        // The owner carries the surviving connection and Shared node charges
        // until their last release.
        let mut kept = lu
            .charges
            .take()
            .map(|charges| *charges)
            .unwrap_or_default();
        let survivors = kept
            .retained
            .drain()
            .map(|(k, h)| (k, h.bytes))
            .chain(kept.homed.drain())
            .collect();
        let payer = context.current.payer();
        let charges = hirsel_rt_kernel::unit::files::hand_over(
            &lu.helper_files.as_ref().unwrap().grants,
            payer,
        );
        let residual = grant.as_deref().map_or(0, crate::steps::residual);
        let rb = terms.result.bytes;
        let ro = &terms.result.owners;
        let rl = live_rows(result.as_ptr(), if failed == 0 { ro } else { &[] });
        // The END writes each socket in the result as it leaves: detached first.
        let sockets = if failed == 0 {
            detach_sockets(&mut context, result.as_ptr(), socket_offsets(&rl))
        } else {
            None
        };
        let ended = Ended {
            failed: failed != 0,
            causes: CrossedCause::pack_chain(&context.causes),
            result: if failed == 0 {
                item_charge(result.as_ptr(), &rl)
            } else {
                0
            },
            survivors,
            run_grants: payer.run_owned()
                + kept
                    .run_grants
                    .drain(..)
                    .map(|held| held.bytes)
                    .sum::<u64>(),
            charges,
            residual,
            #[cfg(feature = "record")]
            tape_end: tape.as_ref().map(|tape| {
                let causes: Vec<_> = context.causes.iter().collect();
                tape.end(
                    failed != 0,
                    &causes,
                    result.as_ptr(),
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
            let data = pack(result.as_ptr(), rb, &rl);
            ret.set_item(data, sockets);
            free_owners(None, result.as_ptr(), &rl);
        }
        lu.helper_files.as_ref().unwrap().close(&mut context);
        #[cfg(feature = "record")]
        hirsel_rt_kernel::recording::units::replay::drain_survivors(lu.tape);
        // Its registry designated through the helper's sources until here.
        #[cfg(feature = "record")]
        let tape_group_replaying = tape_group(&tape).is_some_and(|group| group.replaying());
        drop(tape);
        drop(context);
        let LangUnit { ctx, .. } = *lu; // its helper stays active to the end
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
