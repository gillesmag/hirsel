//! A helper Unit's run, one dispatcher turn per call (PACK-18).
use super::*;

/// A helper Unit between turns: everything its run points into, at fixed
/// addresses, so the Unit holds no stack while its run waits (PACK-18).
pub(super) struct Helper {
    context: Box<Context>,
    files: *mut hirsel_core_net::Sockets,
    lu: Box<LangUnit>,
    run: Box<tasks::RootRun>,
    grant: Option<Arc<hirsel_rt_kernel::steps::Account>>,
    result: Vec<u8>,
    rb: u64,
    ro: Vec<[u64; 4]>,
    tape: TapeHelper,
}

/// A helper's body as a pooled Unit's job: the first turn makes the run, and
/// each turn dispatches it until it ends or waits with no stack held.
#[allow(clippy::too_many_arguments)]
pub(super) fn helper_job(
    pool: Arc<hirsel_rt_kernel::funding::DomainPool>,
    hctx: Box<UnitCtx>,
    data: Vec<u8>,
    sockets: Option<CrossingSockets>,
    xb: u64,
    xo: Vec<[u64; 4]>,
    rb: u64,
    ro: Vec<[u64; 4]>,
    run: *const hirsel_rt_kernel::process::Config,
    foreign: *const std::ffi::c_void,
    map_keys: hirsel_rt_kernel::MapKeys,
    registry: hirsel_rt_kernel::unit::files::Grants,
    body: Body,
    layout: TaskLayout,
    n: u64,
    steps: Option<u64>,
    shared: Arc<HelperShared>,
    tape: TapeHelper,
) -> impl FnMut() -> tasks::Turn + Send {
    // The launch inputs live only until the first turn copies them into the root.
    let mut start = Some(Box::new(SendPtr((
        pool, hctx, data, sockets, xb, xo, rb, ro, run, foreign, map_keys, registry, body, layout,
        n, steps, shared, tape,
    ))));
    let mut live: Option<SendPtr<Helper>> = None;
    let mut turn = move |vacate, heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>| {
        if let Some(start) = start.take() {
            let SendPtr((
                pool,
                hctx,
                data,
                sockets,
                xb,
                xo,
                rb,
                ro,
                run,
                foreign,
                map_keys,
                registry,
                body,
                layout,
                n,
                steps,
                shared,
                tape,
            )) = *start;
            let Some(helper) = helper_begin(
                pool, hctx, data, sockets, xb, xo, rb, ro, run, foreign, map_keys, registry, body,
                layout, n, steps, shared, tape, heap,
            ) else {
                return tasks::Turn::Done;
            };
            live = Some(SendPtr(helper));
        } else if let Some(heap) = heap {
            // SAFETY: the previous turn detached all contexts before returning.
            unsafe { live.as_mut().unwrap().0.run.bind_helper_heap(Some(heap)) };
        }
        // SAFETY: only the worker inside this Unit runs its job.
        let turn = unsafe { live.as_mut().unwrap().0.run.turn(vacate) };
        match turn {
            tasks::Turn::Parked(_) => unsafe {
                live.as_mut().unwrap().0.run.bind_helper_heap(None);
            },
            tasks::Turn::Done => helper_end(live.take().unwrap().0),
        }
        turn
    };
    move || {
        if crate::units::running().is_some() {
            let stock = &crate::run_stop::current_execution().unwrap().helper_heaps;
            // SAFETY: the helper detaches every context or finishes it before returning.
            unsafe { stock.with_heap(crate::units::pool().w, |heap| turn(true, Some(heap))) }
        } else {
            match tasks::OwnThread::enter() {
                Ok(_thread) => turn(false, None),
                Err(stop) => {
                    hirsel_rt_kernel::run_stop::record(stop);
                    tasks::Turn::Done
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn helper_begin(
    pool: Arc<hirsel_rt_kernel::funding::DomainPool>,
    hctx: Box<UnitCtx>,
    data: Vec<u8>,
    sockets: Option<CrossingSockets>,
    xb: u64,
    xo: Vec<[u64; 4]>,
    rb: u64,
    ro: Vec<[u64; 4]>,
    run: *const hirsel_rt_kernel::process::Config,
    foreign: *const std::ffi::c_void,
    map_keys: hirsel_rt_kernel::MapKeys,
    registry: hirsel_rt_kernel::unit::files::Grants,
    body: Body,
    layout: TaskLayout,
    n: u64,
    steps: Option<u64>,
    shared: Arc<HelperShared>,
    tape: TapeHelper,
    heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
) -> Option<Helper> {
    // SAFETY: this Unit owns the helper's context and run for its life.
    unsafe {
        // The task record and primary cell are the owner's (outside n).
        let mut context = Box::new(context::with_funding(
            pool.root(n + 256 + 32, &crate::limit::OPERATIONS),
            map_keys,
        ));
        if let Some(heap) = heap {
            context.share_heap(Arc::clone(heap));
        }
        let grant = crate::steps::install_grant(&mut *context, steps);
        context.run = run;
        context.foreign = foreign;
        let files = hirsel_rt_kernel::unit::files::open(registry);
        #[cfg(feature = "record")]
        tape.iter().for_each(|tape| tape.bind_files(files));
        context.host_files = files;
        if causes::task_start(&mut *context).is_err() {
            stop_static(b"UnitLedger");
        }
        let mut input = vec![0u8; (xb as usize).max(layout.input.bytes)];
        let payer = context.current.payer();
        let xs = live_charge(data.as_ptr(), &xo);
        if xs > 0 && block::admit_storage(payer, Some(xs)).is_err() {
            stop_static(b"UnitLedger");
        }
        unpack(
            &mut *context,
            payer,
            &data,
            sockets.as_ref(),
            input.as_mut_ptr(),
            xb,
            &xo,
        );
        drop(data);
        let mut lu = LangUnit::new(hctx, Some(shared));
        #[cfg(feature = "record")]
        {
            lu.files = files;
            lu.set_tape(tape_group(&tape));
        }
        let mut result = vec![0u8; layout.result.bytes.max(rb as usize)];
        let provider = if run.is_null() {
            hirsel_rt_kernel::tasks::SchedulerProvider::default()
        } else {
            (*run).scheduler
        };
        let run = match tasks::RootRun::begin(
            &raw mut *context,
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
                hirsel_rt_kernel::unit::files::close(files, &mut *context);
                return None;
            }
        };
        Some(Helper {
            context,
            files,
            lu,
            run,
            grant,
            result,
            rb,
            ro,
            tape,
        })
    }
}

pub(super) fn helper_end(helper: Helper) {
    let Helper {
        mut context,
        files,
        mut lu,
        run,
        grant,
        result,
        rb,
        ro,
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
                hirsel_rt_kernel::unit::files::close(files, &mut *context);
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
        let charges = hirsel_rt_kernel::unit::files::hand_over(files, payer);
        let residual = grant.as_deref().map_or(0, crate::steps::residual);
        let rl = live_rows(result.as_ptr(), if failed == 0 { &ro } else { &[] });
        // The END writes each socket in the result as it leaves: detached first.
        let sockets = if failed == 0 {
            detach_sockets(&mut *context, result.as_ptr(), socket_offsets(&rl))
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
                    &ro,
                    &raw const *context,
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
        RESULTS
            .lock()
            .unwrap()
            .insert(Arc::as_ptr(&lu.ctx.port) as usize, ended);
        hirsel_rt_kernel::unit::files::close(files, &mut *context);
        #[cfg(feature = "record")]
        hirsel_rt_kernel::recording::units::replay::drain_survivors(lu.tape);
        // Its registry designated through the helper's sources until here.
        drop(tape);
        drop(context);
        let LangUnit { ctx, .. } = *lu; // its helper stays active to the end
        ctx.end_helper(Some(ret), false);
    }
}
