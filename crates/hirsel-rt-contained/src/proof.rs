//! Closed synthetic guests. No package admission or image ABI changes.
use super::*;
use hirsel_core_contained::wasmtime::{Caller, Config, Engine, Module as Guest, TypedFunc};
use hirsel_core_layout::contained_witness::{IMPORT_FREE, NUMERIC};
use hirsel_rt_kernel::{
    cause, context,
    tasks::layout::{TaskLayout, ValueLayout},
};

pub(super) fn module(bytes: &[u8]) -> Guest {
    let slots = Arc::new(slots::Creator(Arc::new(slots::Slots::new(1 << 28))));
    let mut config = Config::new();
    config
        .consume_fuel(true)
        .epoch_interruption(false)
        .memory_init_cow(false)
        .memory_reservation(1 << 32)
        .memory_guard_size(32 << 20)
        .with_host_memory(slots.clone())
        .with_host_stack(slots)
        .async_stack_size(2 << 20)
        .max_wasm_stack(1 << 20);
    Guest::new(&Engine::new(&config).unwrap(), bytes).unwrap()
}

pub(super) struct Fixture {
    pub store: Option<Store<State>>,
    pub function: TypedFunc<i32, i32>,
    pub memory: Memory,
}

impl Fixture {
    pub unsafe fn new(ctx: *mut Context, module: &Guest, name: &str) -> Self {
        let engine = module.engine();
        let mut linker = Linker::new(engine);
        linker
            .func_wrap("env", "echo", |caller: Caller<'_, State>, word: i32| {
                // SAFETY: this wrapper retains only migratable scalars on the fiber.
                unsafe { continuation::import(caller, 0, word as u32) }.map(|n| n as i32)
            })
            .unwrap();
        // SAFETY: this task owns the configured linker and module.
        unsafe { Self::linked(ctx, module, name, linker) }
    }

    unsafe fn linked(ctx: *mut Context, module: &Guest, name: &str, linker: Linker<State>) -> Self {
        let engine = module.engine();
        let pre = linker.instantiate_pre(module).unwrap();
        let mut store = Store::new(engine, State::default());
        store.limiter_async(|s| s);
        continuation::configure(&mut store).unwrap();
        let mut store = Some(store);
        // SAFETY: this task owns the store and pins its payer.
        let instance = unsafe {
            let _guard = driver::Guard::enter(ctx, false, 73).unwrap();
            let mut task = driver::Task {
                context: ctx,
                site: 73,
                callback: None,
            };
            continuation::drive(&mut store, &mut task, async |s| {
                pre.instantiate_async(s).await
            })
            .unwrap()
        };
        let memory = instance
            .get_memory(store.as_mut().unwrap(), "memory")
            .unwrap();
        store.as_mut().unwrap().data_mut().exchange.bind(memory);
        let function = instance
            .get_typed_func(store.as_mut().unwrap(), name)
            .unwrap();
        Self {
            store,
            memory,
            function,
        }
    }

    pub unsafe fn call(
        &mut self,
        ctx: *mut Context,
        n: i32,
        callback: &mut driver::Invoke<'_>,
    ) -> Result<i32, End> {
        // SAFETY: only this task owns this exchange and all callback state.
        unsafe {
            let _guard = driver::Guard::enter(ctx, false, 73)?;
            let mut task = driver::Task {
                context: ctx,
                site: 73,
                callback: Some(callback),
            };
            continuation::drive(&mut self.store, &mut task, async |s| {
                self.function.call_async(s, n).await
            })
        }
    }
}

pub(super) fn root<F: FnMut(*mut Context)>(mut run: F) -> Vec<tasks::Event> {
    unsafe extern "C" fn body<F: FnMut(*mut Context)>(
        ctx: *mut Context,
        _: *mut u8,
        input: *mut u8,
    ) -> u8 {
        // SAFETY: root retains the closure exclusively through this synchronous run.
        unsafe { (&mut *input.cast::<*mut F>().read())(ctx) };
        0
    }
    unsafe extern "C" fn event(ptr: *mut u8, event: tasks::Event) {
        unsafe { (*ptr.cast::<Vec<tasks::Event>>()).push(event) }
    }
    let mut ctx = context::new(1 << 27);
    causes::task_start(&mut ctx).unwrap();
    // Keep the observer's own Vec growth out of the allocation probe.
    let mut events = Vec::with_capacity(32);
    let mut input = &raw mut run;
    let provider = tasks::SchedulerProvider {
        state: (&raw mut events).cast(),
        event: Some(event),
        reserved: 0,
    };
    // SAFETY: the pinned closure and trace outlive the scheduler.
    let status = unsafe {
        tasks::run_root(
            &raw mut ctx,
            body::<F>,
            (&raw mut input).cast(),
            &mut 0,
            8,
            0,
            provider,
        )
    };
    assert_eq!(status, 0);
    events
}

#[test]
fn metered_bulk_and_lease() {
    let module = module(NUMERIC);
    for n in [1, 16383, 16384, 16385, 49152] {
        let due = (n as u64 + 8).div_ceil(16) + 2;
        for r in due - 1..=due + 1 {
            root(|ctx| unsafe {
                let before = (*ctx).available();
                let mut fixture = Fixture::new(ctx, &module, "bulk");
                assert_eq!(before - (*ctx).available(), 65536);
                assert!(steps::hirsel_core_step_enter(ctx, r));
                let mut calls = 0;
                let out = fixture.call(ctx, n, &mut |c, slot, word, mut bytes| {
                    let local = 0u8;
                    assert!(std::ptr::addr_of!(local) as usize > (*c).stack_limit);
                    assert_eq!((slot, bytes.size()), (0, 65536));
                    assert_eq!(
                        bytes.read::<1>(n as usize - 1).unwrap()[0],
                        if calls == 0 { 0 } else { 42 }
                    );
                    calls += 1;
                    Ok(word)
                });
                assert_eq!(steps::remaining(&*ctx), Some(r.saturating_sub(due)));
                if r < due {
                    assert!(matches!(out, Err(End::Recorded)));
                    assert_eq!(calls, 1);
                    let caught = steps::hirsel_core_step_catch(ctx);
                    assert!(caught.caught);
                    assert_eq!(caught.site, 73);
                } else {
                    assert_eq!(out.unwrap(), n);
                    assert_eq!(calls, 2);
                    steps::leave(&mut *ctx);
                }
                assert!(!(*ctx).contained_active);
                drop(fixture);
                assert_eq!((*ctx).available(), before);
            });
        }
    }
}

#[test]
fn callback_countdown_and_cause_order() {
    let module = module(NUMERIC);
    for bound in [None, Some(4096), Some(8)] {
        for work in [true, false] {
            root(|ctx| unsafe {
                let mut fixture = Fixture::new(ctx, &module, "bulk");
                if let Some(r) = bound {
                    assert!(steps::hirsel_core_step_enter(ctx, r))
                }
                let mut calls = 0;
                let mut copied = 17;
                let result = fixture.call(ctx, 1024, &mut |c, _, n, mut bytes| {
                    calls += 1;
                    assert!(matches!(
                        driver::Guard::enter(c, false, 90),
                        Err(End::Boundary(_))
                    ));
                    bytes.write(0, &[23]).unwrap();
                    (*c).cancel_requested.store(true, Ordering::Release);
                    if work {
                        if !steps::take_many(c, 4096, 91) {
                            return Err(End::Recorded);
                        }
                    } else {
                        for _ in 0..4096 {
                            (*c).steps -= 1;
                            if (*c).steps <= 0 && steps::hirsel_core_step_out(c, 91) != 0 {
                                return Err(End::Recorded);
                            }
                        }
                    }
                    Ok(n)
                });
                if result.is_ok() {
                    copied = fixture.memory.data(fixture.store.as_ref().unwrap())[0]
                }
                assert!(matches!(result, Err(End::Recorded)));
                assert_eq!(
                    (
                        calls,
                        copied,
                        fixture.memory.data(fixture.store.as_ref().unwrap())[0]
                    ),
                    (1, 17, 23)
                );
                let refusal = bound == Some(8);
                assert_eq!(
                    steps::remaining(&*ctx),
                    bound.map(|r| r.saturating_sub(1025))
                );
                assert_eq!((*ctx).cancel_requested.load(Ordering::Acquire), refusal);
                (*ctx).cancel_requested.store(true, Ordering::Release);
                assert!(steps::contained_checkpoint(ctx, 92));
                assert!((*ctx).cancel_requested.load(Ordering::Acquire));
                let causes = (*ctx)
                    .causes
                    .iter()
                    .map(|c| (c.kind(), c.site))
                    .collect::<Vec<_>>();
                assert_eq!(
                    causes,
                    [(
                        if refusal {
                            cause::OUT_OF_TIME
                        } else {
                            cause::CANCELLED
                        },
                        91
                    )]
                );
                if bound.is_some() {
                    steps::leave(&mut *ctx)
                }
            });
        }
    }
}
#[test]
fn nested_bound_preserves_the_unbounded_callback_countdown() {
    let guest = module(NUMERIC);
    root(|ctx| unsafe {
        let mut fixture = Fixture::new(ctx, &guest, "echo");
        let result = fixture.call(ctx, 1, &mut |c, _, n, _| {
            assert!(steps::take_many(c, 100, 91));
            assert!(steps::hirsel_core_step_enter(c, 5000));
            assert!(steps::take_many(c, 900, 91));
            steps::leave(&mut *c);
            (*c).cancel_requested.store(true, Ordering::Release);
            assert!(steps::take_many(c, 22, 91));
            if !steps::take_many(c, 1, 92) {
                return Err(End::Recorded);
            }
            Ok(n)
        });
        assert!(matches!(result, Err(End::Recorded)));
        assert_eq!(
            (*ctx)
                .causes
                .iter()
                .map(|c| (c.kind(), c.site))
                .collect::<Vec<_>>(),
            [(cause::CANCELLED, 92)]
        );
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Cancel,
    DrainLoop,
    DrainHost,
    DrainBulk,
    CancelHost,
    Unbounded,
}

struct Case {
    guest: Guest,
    action: Action,
    done: bool,
    remaining: Option<u64>,
    entered: u32,
    byte: u8,
}

unsafe extern "C" fn child(ctx: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: the parent keeps the case pinned and does not access the
    // case while the child owns it, including across switches.
    unsafe {
        let case = &mut *input.cast::<*mut Case>().read();
        let host = matches!(case.action, Action::DrainHost | Action::CancelHost);
        let bulk = case.action == Action::DrainBulk || host;
        let mut f = Fixture::new(ctx, &case.guest, if bulk { "bulk" } else { "repeat" });
        if case.action == Action::DrainBulk {
            assert!(steps::take_many(ctx, 65536 - 100, 72));
        }
        let result = f.call(
            ctx,
            if bulk { 49152 } else { 200_000 },
            &mut |c, _, n, mut bytes| {
                case.entered += 1;
                bytes.write(0, &[23]).unwrap();
                if host && !steps::take_many(c, 100_000, 74) {
                    return Err(End::Recorded);
                }
                Ok(n)
            },
        );
        case.byte = f.memory.data(f.store.as_ref().unwrap())[0];
        case.done = result.is_ok();
        case.remaining = steps::remaining(&*ctx);
        u8::from(result.is_err())
    }
}

fn schedule(action: Action) -> Vec<tasks::Event> {
    let mut case = Case {
        guest: module(
            if matches!(
                action,
                Action::DrainHost | Action::CancelHost | Action::DrainBulk
            ) {
                NUMERIC
            } else {
                IMPORT_FREE
            },
        ),
        action,
        done: false,
        remaining: None,
        entered: 0,
        byte: 0,
    };
    let events = root(|ctx| unsafe {
        let bounded = action != Action::Unbounded;
        if bounded {
            assert!(steps::hirsel_core_step_enter(ctx, 200_000));
            assert!(steps::hirsel_core_step_enter(ctx, 150_000));
            let (donor, grant) = steps::grant(&mut *ctx).unwrap();
            assert_eq!(grant, 75000);
            // Keep the separate grant outstanding across the child's slices.
            steps::suspend(&mut *ctx);
            let mut input = &raw mut case;
            let value = ValueLayout {
                bytes: 8,
                align: 8,
                logical: 8,
                clean: None,
            };
            let layout = TaskLayout {
                input: value,
                result: ValueLayout {
                    bytes: 0,
                    logical: 0,
                    ..value
                },
            };
            let spawn = tasks::hirsel_core_spawn(
                ctx,
                0,
                1 << 22,
                (&raw mut input).cast(),
                child,
                layout,
                71,
            );
            assert!(!spawn.task.is_null());
            tasks::checkpoint();
            let cancel = matches!(action, Action::Cancel | Action::CancelHost);
            let left = steps::remaining(&*ctx).unwrap();
            assert_eq!(left, 75000 - 65536);
            if cancel {
                tasks::hirsel_core_cancel(ctx, spawn.task);
            } else {
                assert!(steps::take_many(ctx, left, 75));
            }
            let joined = tasks::hirsel_core_join(ctx, spawn.task, &mut 0, 76);
            assert_eq!(joined.kind, if cancel { 2 } else { 1 });
            let causes = causes::Causes::from_raw(joined.causes);
            let actual = causes
                .iter()
                .map(|c| (c.kind(), c.site))
                .collect::<Vec<_>>();
            let site = if matches!(action, Action::DrainHost | Action::CancelHost) {
                74
            } else {
                73
            };
            assert_eq!(
                actual,
                [(
                    if cancel {
                        cause::CANCELLED
                    } else {
                        cause::OUT_OF_TIME
                    },
                    site
                )]
            );
            steps::settle(donor, grant);
            steps::leave(&mut *ctx);
            steps::leave(&mut *ctx);
        } else {
            let mut input = &raw mut case;
            let value = ValueLayout {
                bytes: 8,
                align: 8,
                logical: 8,
                clean: None,
            };
            let layout = TaskLayout {
                input: value,
                result: ValueLayout {
                    bytes: 0,
                    logical: 0,
                    ..value
                },
            };
            let spawn = tasks::hirsel_core_spawn(
                ctx,
                0,
                1 << 22,
                (&raw mut input).cast(),
                child,
                layout,
                71,
            );
            tasks::checkpoint();
            tasks::hirsel_core_cancel(ctx, spawn.task);
            let joined = tasks::hirsel_core_join(ctx, spawn.task, &mut 0, 76);
            assert_eq!(joined.kind, 0);
        }
    });
    let count = |kind| events.iter().filter(|e| e.kind == kind).count();
    assert_eq!(case.done, action == Action::Unbounded);
    assert_eq!(
        count(hirsel_core_layout::event::STEP_SLICE),
        usize::from(action != Action::Unbounded)
    );
    assert_eq!(
        count(tasks::CANCELLED),
        usize::from(matches!(action, Action::Cancel | Action::CancelHost))
    );
    assert_eq!(count(tasks::CHECK_CANCEL), 0);
    if matches!(
        action,
        Action::DrainHost | Action::CancelHost | Action::DrainBulk
    ) {
        assert_eq!((case.entered, case.byte), (1, 23));
    }
    events
}

#[test]
fn bounded_shared_resume_and_requester_progress() {
    for action in [
        Action::Cancel,
        Action::CancelHost,
        Action::DrainLoop,
        Action::DrainHost,
        Action::DrainBulk,
    ] {
        assert_eq!(schedule(action), schedule(action));
    }
}

// No slice means no opportunity for a same-Unit sibling to request
// cancellation. Even an infinite loop has no unbounded preemption guarantee.
#[test]
fn unbounded_fuel_yields_do_not_schedule_the_requester() {
    assert_eq!(schedule(Action::Unbounded), schedule(Action::Unbounded));
}

#[test]
fn unbounded_loop_observes_a_pending_request_at_the_first_fuel_yield() {
    let guest = module(IMPORT_FREE);
    let events = root(|ctx| unsafe {
        let mut fixture = Fixture::new(ctx, &guest, "repeat");
        let _guard = driver::Guard::enter(ctx, false, 73).unwrap();
        let mut task = driver::Task {
            context: ctx,
            site: 73,
            callback: None,
        };
        // Inject after preflight. There is no import and no scheduler turn.
        (*ctx).cancel_requested.store(true, Ordering::Release);
        let result = continuation::drive(&mut fixture.store, &mut task, async |s| {
            fixture.function.call_async(s, 200_000).await
        });
        assert!(matches!(result, Err(End::Recorded)));
        let spent = u64::MAX - fixture.store.as_ref().unwrap().get_fuel().unwrap();
        // One interval plus at most one straight-line loop body.
        assert!((16384..=16394).contains(&spent), "{spent}");
        assert!(!(*ctx).cancel_requested.load(Ordering::Acquire));
        assert_eq!(
            (*ctx)
                .causes
                .iter()
                .map(|c| (c.kind(), c.site))
                .collect::<Vec<_>>(),
            [(cause::CANCELLED, 73)]
        );
    });
    let observed = events
        .iter()
        .filter(|e| {
            matches!(
                e.kind,
                tasks::CANCELLED | tasks::CHECK_CANCEL | hirsel_core_layout::event::STEP_SLICE
            )
        })
        .map(|e| e.kind)
        .collect::<Vec<_>>();
    assert_eq!(observed, [tasks::CANCELLED]);
}

#[test]
fn growth_debits_and_refusals_return_to_the_task() {
    // grow(n) returns the old size, or -1. Maximum 4096 pages.
    let guest = module(
        b"\x00asm\x01\x00\x00\x00\
        \x01\x06\x01\x60\x01\x7f\x01\x7f\
        \x03\x02\x01\x00\x05\x05\x01\x01\x01\x80\x20\
        \x07\x11\x02\x06memory\x02\x00\x04grow\x00\x00\
        \x0a\x08\x01\x06\x00\x20\x00\x40\x00\x0b",
    );
    let events = root(|ctx| unsafe {
        let before = (*ctx).available();
        let mut fixture = Fixture::new(ctx, &guest, "grow");
        for (pages, expected) in [(1, 1), (4096, -1), (2048, -1)] {
            let result = fixture.call(ctx, pages, &mut |_, _, _, _| panic!("no import"));
            assert_eq!(result.unwrap(), expected);
            assert_eq!(before - (*ctx).available(), 2 * 65536);
        }
        drop(fixture);
        assert_eq!((*ctx).available(), before);
    });
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == tasks::CAPACITY)
            .map(|e| e.object)
            .collect::<Vec<_>>(),
        [2048 * 65536]
    );
}

#[test]
fn protection_and_prior_cause() {
    let module = module(NUMERIC);
    for mode in 0..5 {
        root(|ctx| unsafe {
            let mut f = Fixture::new(ctx, &module, "bulk");
            (*ctx).cancel_shield = usize::from(mode == 1);
            (*ctx).finalizing = usize::from(mode == 2);
            (*ctx).cancel_requested.store(mode <= 2, Ordering::Release);
            let mut calls = 0;
            let result = f.call(
                ctx,
                if mode == 3 { 65537 } else { 64 },
                &mut |c, _, n, _| {
                    calls += 1;
                    if mode == 4 {
                        (*c).cancel_requested.store(true, Ordering::Release);
                        return Err(End::Boundary(b"contained trap: host import"));
                    }
                    Ok(n)
                },
            );
            match mode {
                0 => {
                    assert_eq!(calls, 0);
                    assert!(matches!(result, Err(End::Recorded)))
                }
                1 | 2 => {
                    assert_eq!(result.unwrap(), 64);
                    assert_eq!(calls, 2);
                    assert!((*ctx).cancel_requested.load(Ordering::Acquire))
                }
                3 => {
                    assert!(
                        matches!(result,Err(End::Engine(ref e)) if e.downcast_ref::<Trap>()==Some(&Trap::MemoryOutOfBounds))
                    );
                    assert_eq!(calls, 1)
                }
                _ => {
                    assert!(matches!(result, Err(End::Boundary(_))));
                    assert_eq!(calls, 1);
                    assert!((*ctx).cancel_requested.load(Ordering::Acquire))
                }
            }
            assert!(!(*ctx).contained_active);
        });
    }
}

// Closed numeric tests have no provider grants or handle cleanup.
#[unsafe(no_mangle)]
unsafe extern "C" fn hirsel_core_socket_drop(_: *mut Context, _: u64) {
    panic!("unexpected socket")
}
#[unsafe(no_mangle)]
unsafe extern "C" fn hirsel_core_media_drop(_: *mut Context, _: u64) {
    panic!("unexpected media")
}
#[unsafe(no_mangle)]
fn hirsel_rt_unit_files_open(
    _: Option<&hirsel_rt_kernel::unit::files::Grants>,
) -> *mut hirsel_rt_kernel::unit::files::Sockets {
    panic!("unexpected host file")
}

#[test]
fn generation_end_in_callback_releases_the_parked_store() {
    generation_end(false);
}

#[test]
fn generation_end_published_in_poll_waits_for_the_fiber_to_park() {
    generation_end(true);
}

fn generation_end(in_poll: bool) {
    // Drop the linker and InstancePre before calling. Only the Store then
    // retains the import closure. A second marker lives on the Wasmtime
    // fiber itself, across the suspension inside import.
    type Trace = Arc<Mutex<Vec<&'static str>>>;
    struct Marker(Trace, &'static str);
    impl Drop for Marker {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(self.1);
        }
    }
    struct Input {
        guest: Guest,
        trace: Trace,
    }
    use hirsel_rt_kernel::run_stop::{self, EndReason, Execution, ExecutionScope};
    unsafe extern "C" fn stop<const POLL: bool>(
        ctx: *mut Context,
        _: *mut u8,
        input: *mut u8,
    ) -> u8 {
        // SAFETY: the module is pinned by the test until run_root_contained returns.
        unsafe {
            let input = &*input.cast::<*const Input>().read();
            let store = Marker(input.trace.clone(), "store");
            let mut linker = Linker::new(input.guest.engine());
            linker
                .func_wrap(
                    "env",
                    "echo",
                    move |caller: Caller<'_, State>, word: i32| {
                        let _fiber = Marker(store.0.clone(), "fiber");
                        continuation::import(caller, 0, word as u32).map(|n| n as i32)
                    },
                )
                .unwrap();
            let mut f = Fixture::linked(ctx, &input.guest, "bulk", linker);
            if POLL {
                let _guard = driver::Guard::enter(ctx, false, 73).unwrap();
                let mut task = driver::Task {
                    context: ctx,
                    site: 73,
                    callback: None,
                };
                let _ = continuation::drive(&mut f.store, &mut task, async |s| {
                    run_stop::record(run_stop::Stop::from_static(b"HostMemory"));
                    f.function.call_async(s, 512).await
                });
                panic!("generation end must retire the task before dispatch");
            }
            let _ = f.call(ctx, 512, &mut |_, _, _, mut bytes| {
                bytes.write(0, &[23]).unwrap();
                run_stop::stop_static(b"HostMemory")
            });
        }
        1
    }
    let data = Input {
        guest: module(NUMERIC),
        trace: Arc::new(Mutex::new(Vec::with_capacity(2))),
    };
    let execution = Execution::contained();
    // SAFETY: execution, guest and context remain live throughout this run.
    unsafe {
        let _scope = ExecutionScope::enter(&execution);
        let mut ctx = context::new(1 << 24);
        causes::task_start(&mut ctx).unwrap();
        let before = ctx.available();
        let mut input = &raw const data;
        let result = tasks::run_root_contained(
            &raw mut ctx,
            if in_poll { stop::<true> } else { stop::<false> },
            (&raw mut input).cast(),
            &mut 0,
            8,
            0,
            Default::default(),
        );
        assert_eq!(
            result,
            Err(EndReason::RunStop(run_stop::Stop::from_static(
                b"HostMemory"
            )))
        );
        assert_eq!((ctx.contained_active, before - ctx.available()), (false, 0));
        assert_eq!(*data.trace.lock().unwrap(), ["fiber", "store"]);
    }
}
