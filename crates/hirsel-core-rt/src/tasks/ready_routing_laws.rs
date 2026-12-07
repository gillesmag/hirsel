use super::*;
use hirsel_rt_host::provider::*;
use hirsel_rt_kernel::context;
use hirsel_rt_kernel::provider::*;
use hirsel_rt_kernel::readiness::arms::ROUTE_WORK;
#[cfg(feature = "record")]
use hirsel_rt_kernel::tasks::ChannelTape;
use hirsel_rt_kernel::tasks::LIVE_PROBE_INTERVAL;
use hirsel_rt_kernel::tasks::POLLS_PER_TURN;
use hirsel_rt_kernel::tasks::ROUTE_WAKES;
use hirsel_rt_kernel::tasks::Scheduler;
use hirsel_rt_kernel::tasks::State;
use hirsel_rt_kernel::tasks::continuations::{DirectoryRef, StandaloneDirectory};
use std::{io::Write, os::unix::net::UnixStream};
unsafe extern "C" fn no_body(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
    0
}
unsafe extern "C" fn wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}
unsafe extern "C" fn resume(state: *mut u8, _: *mut Request, _: u64) -> Step {
    // SAFETY: the fixture pins its two counters until every callback ends.
    unsafe {
        (*state.cast::<[usize; 2]>())[0] += 1;
    }
    Step::default()
}
unsafe extern "C" fn deliver(state: *mut u8, _: *mut Request, outcome: Outcome) -> Outcome {
    // SAFETY: as resume.
    unsafe {
        (*state.cast::<[usize; 2]>())[1] += 1;
    }
    outcome
}
unsafe extern "C" fn abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
    Outcome::default()
}
/// Runs in its own process: its 10,000 socket pairs would push the
/// descriptors of tests running beside it above Darwin's `OPEN_MAX`.
#[test]
fn ready_routes_one_and_work_is_independent_of_parked_count() {
    if hirsel_test_platform::process::run_isolated(
        "tasks::ready_routing_laws::ready_routes_one_and_work_is_independent_of_parked_count",
    ) {
        return;
    }
    for n in [3, 10_000] {
        let mut counters = [0usize; 2];
        let provider = Provider {
            state: counters.as_mut_ptr().cast(),
            wait,
            issue: resume,
            resume,
            abort,
            deliver,
        };
        let mut request = Request {
            operation: RECV_BOUNDED,
            mode: 0,
            handle: 0,
            path: ptr::null(),
            path_len: 0,
            buffer: Buffer {
                data: ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site: 0,
        };
        let directory = std::pin::pin!(StandaloneDirectory::default());
        let mut run = Scheduler {
            share_heap: false,
            shared: Default::default(),
            runnable: ReadyQueues::new(),
            stacks: Default::default(),
            spare_task: None,
            idle: ptr::null_mut(),

            timers: TimerHeap::default(),
            next: 1,
            warm: ptr::null_mut(),
            provider: SchedulerProvider::default(),
            test_chooser: None,
            script: None,
            readies: Readies::for_unit(hirsel_rt_kernel::unit::current_key()),
            cancels: Vec::new(),
            #[cfg(feature = "record")]
            outside_cancels: Vec::new(),
            #[cfg(feature = "record")]
            tape: None,
            net: ptr::null_mut(),
            probes_left: LIVE_PROBE_INTERVAL,
            // SAFETY: directory stays pinned for all of this run's tasks.
            tasks: unsafe { MountedDirectory::bind(DirectoryRef::standalone(directory.as_ref())) },
            parked: WaitArms::default(),
            lang: ptr::null_mut(),
            lang_owned: false,
            mounted: 0,
            vacates: false,
        };
        let mut context = context::new(1 << 20);
        let layout = ValueLayout {
            bytes: 0,
            align: 1,
            logical: 0,
            clean: None,
        };
        let mut operations: Vec<_> = (0..n)
            .map(|i| Operation {
                #[cfg(feature = "prof")]
                prof_pending: 0,
                provider: *ProviderPort::borrow(&provider),
                request: &mut request,
                token: i as u64 + 1,
                state: OperationState::Issued { deadline: 0 },
                observes_cancel: false,
                entered: None,
            })
            .collect();
        let mut tasks: Vec<_> = (0..n)
            .map(|i| {
                Box::new(Task {
                    run: &mut run,
                    key: TaskKey::ROOT,
                    operation: &mut operations[i],
                    warm_next: ptr::null_mut(),
                    warm_previous: ptr::null_mut(),
                    warm: false,
                    #[cfg(feature = "record")]
                    channel_tape: ChannelTape::None,
                    state: State::Provider,
                    running: hirsel_rt_kernel::tasks::running::RunningTask {
                        context: &mut context,
                        ..hirsel_rt_kernel::tasks::running::RunningTask::new(
                            i as u64,
                            POLLS_PER_TURN,
                        )
                    },
                    stack: Some(Stack::new()),
                    sp: ptr::null_mut(),
                    body: no_body,
                    input: NonNull::dangling().as_ptr(),
                    result: NonNull::dangling().as_ptr(),
                    storage_layout: Layout::new::<Task>(),
                    layout: TaskLayout {
                        input: layout,
                        result: layout,
                    },
                    failed: 0,
                    spawn_site: 0,
                    record: None,
                    frame: None,
                    stackless: false,
                    moved: Moved::Spawned,
                    transfer: None,
                    holder: std::mem::MaybeUninit::uninit(),
                    cursor: 0,
                    code_pins: Vec::new(),
                    _recipe_pins: Box::default(),
                    sanitizer: hirsel_stack::sanitizer::FiberState::new(),
                })
            })
            .collect();
        let mut sockets = hirsel_rt_reactor::Sockets::default();
        let mut keys = Vec::new();
        let mut tags = Vec::new();
        let mut peers = Vec::new();
        for (i, task) in tasks.iter_mut().enumerate() {
            if i == 0 {
                run.tasks.mount_root(&mut **task);
            } else {
                task.key = run.tasks.insert(&mut **task);
            }
            run.parked.insert(i as u64 + 1, task.key);
            let (socket, peer) = UnixStream::pair().unwrap();
            socket.set_nonblocking(true).unwrap();
            let key = sockets.insert(socket.into()).unwrap();
            tags.push(sockets.arm(key, false, i as u64 + 1).unwrap());
            keys.push(key);
            peers.push(peer);
        }
        // Registration queues writable edges even though every arm waits
        // for a read. Drain these before making the selected socket ready.
        while sockets
            .poll(Some(0), |_| panic!("readable before a peer wrote"))
            .unwrap()
            != 0
        {}
        run.net = &mut sockets;
        assert!(run.parked.get(1).is_some());
        let selected = if n == 3 { 1 } else { n - 1 };
        peers[selected].write_all(b"x").unwrap();
        ROUTE_WORK.set(0);
        ROUTE_WAKES.set(0);
        // SAFETY: task/operation frames and callback storage are pinned; no fiber runs.
        unsafe {
            run.take_wakes(Some(0));
        }
        let work = ROUTE_WORK.get();
        println!(
            "ready_routes_one parked={n} route_key_operations={work} wakes={} resumes={}",
            ROUTE_WAKES.get(),
            counters[0]
        );
        assert_eq!(counters[0], 1);
        assert_eq!(ROUTE_WAKES.get(), 1);
        assert_eq!(run.runnable.first(), Some(tasks[selected].key));
        for (i, task) in tasks.iter().enumerate() {
            assert!(
                task.state
                    == if i == selected {
                        State::Ready
                    } else {
                        State::Provider
                    }
            );
        }
        if let OperationState::ReadyToDeliver(Some(outcome)) = operations[selected].state {
            // SAFETY: selected operation's task is now runnable for this one delivery.
            unsafe {
                (provider.deliver)(provider.state, &mut request, outcome);
            }
        } else {
            panic!("the ready operation did not deliver");
        }
        assert_eq!(counters, [1, 1]);
        assert_eq!(run.parked.len(), n - 1, "entry_kept_after_wake");
        assert!(
            work <= 8,
            "ready routing scanned parked tasks: {work} for {n}"
        );
        if n == 3 {
            // First-arrival dedup and absent tokens are resolved before any resume.
            for token in [2, 1, 1, 3, u64::MAX] {
                run.readies.push(token);
            }
            unsafe {
                run.take_wakes(Some(0));
            }
            assert_eq!(ROUTE_WAKES.get(), 3, "dedup_dropped");
            assert_eq!(counters[0], 3);
            assert!(run.parked.is_empty());
            for i in [0, 2] {
                if let OperationState::ReadyToDeliver(Some(outcome)) = operations[i].state {
                    unsafe {
                        (provider.deliver)(provider.state, &mut request, outcome);
                    }
                }
            }
            assert_eq!(counters, [3, 3]);
            unsafe { while !run.pop().is_null() {} }
            let stale = tags[0];
            sockets.release(keys[0]);
            let (socket, mut peer) = UnixStream::pair().unwrap();
            socket.set_nonblocking(true).unwrap();
            let replacement = sockets.insert(socket.into()).unwrap();
            assert_eq!((keys[0] >> 2) as u32, (replacement >> 2) as u32);
            assert!(replacement >> 34 > keys[0] >> 34);
            operations[0].token = 4;
            operations[0].state = OperationState::Issued { deadline: 0 };
            tasks[0].state = State::Provider;
            run.parked.insert(4, tasks[0].key);
            sockets.arm(replacement, false, 4).unwrap();
            sockets.dispatch(stale, hirsel_rt_reactor::ready::Ready::READABLE, |token| {
                run.readies.push(token)
            });
            unsafe {
                run.take_wakes(Some(0));
            }
            assert_eq!(ROUTE_WAKES.get(), 3, "route_ignores_generation");
            assert_eq!(run.parked.len(), 1);
            peer.write_all(b"new").unwrap();
            unsafe {
                run.take_wakes(Some(0));
            }
            assert_eq!(ROUTE_WAKES.get(), 4);
            assert_eq!(counters[0], 4);
            assert!(run.parked.is_empty());
            captured_waits_across_rearm_and_reuse(&mut run, &mut tasks);
        } else {
            ROUTE_WORK.set(0);
            for token in 1..=n as u64 {
                run.readies.push(token);
                run.readies.push(token);
            }
            unsafe {
                run.take_wakes(Some(0));
            }
            println!(
                "ready_dedup tokens={} route_key_operations={}",
                2 * n,
                ROUTE_WORK.get()
            );
            assert_eq!(
                ROUTE_WAKES.get(),
                n,
                "linear dedup wakes each parked operation once"
            );
            assert_eq!(counters[0], n);
            assert!(run.parked.is_empty());
            assert!(
                ROUTE_WORK.get() <= 16 * n,
                "wide-turn dedup must do linear key work"
            );
        }
    }

    let readies = Readies::for_unit(hirsel_rt_kernel::unit::UnitKey::NONE);
    let unit = readies.make_language_unit();
    assert!(unit.port.arm());
    unit.port.request_cancel();
    assert!(readies.has_pending());
}

// The three tasks' bodies are paused. The first callback rearms a peer and
// retires the other peer before their captured expiries are dispatched.
fn captured_waits_across_rearm_and_reuse(run: &mut Scheduler, tasks: &mut [Box<Task>]) {
    let [first, rearmed, retired] = std::array::from_fn(|i| tasks[i].key);
    for key in [first, rearmed, retired] {
        run.timers.insert(&mut run.tasks, key, 10);
    }
    run.parked.insert(99, retired);
    let mut ready = Vec::new();
    run.parked.capture([99], &mut ready);
    hirsel_rt_kernel::tasks::clock::with_sample(10, || {
        let count = run.timers.capture_due(&mut run.tasks, TimerSample::now());
        assert_eq!(count, 3);
        let (key, arm) = run.timers.captured(0);
        assert_eq!(key, first);
        assert_eq!(
            run.tasks.take_timer(key, arm).unwrap().as_ptr(),
            &mut *tasks[0] as *mut Task
        );
        run.timers.remove(&mut run.tasks, rearmed);
        run.timers.insert(&mut run.tasks, rearmed, 10);
        run.timers.remove(&mut run.tasks, retired);
        run.tasks.retire(retired);
        let successor = run.tasks.insert(&mut *tasks[2]);
        tasks[2].key = successor;
        assert_ne!(retired, successor);
        run.timers.insert(&mut run.tasks, successor, 10);
        let before = ROUTE_WAKES.get();
        unsafe { run.apply_ready(ready.pop().unwrap()) };
        assert_eq!(ROUTE_WAKES.get(), before);
        for i in 1..count {
            let (key, arm) = run.timers.captured(i);
            assert!(run.tasks.take_timer(key, arm).is_none());
        }
        assert_eq!(
            run.timers.capture_due(&mut run.tasks, TimerSample::now()),
            2
        );
        for (i, expected) in [rearmed, successor].into_iter().enumerate() {
            let (key, arm) = run.timers.captured(i);
            assert_eq!(key, expected);
            assert!(run.tasks.take_timer(key, arm).is_some());
            assert!(run.tasks.take_timer(key, arm).is_none());
        }
    });
}

/// S05-F1 law: `hirsel_core_ready(token)` routes through `WAITERS` to its single
/// owner without waking sibling registered waiters, unknown tokens wake none,
/// and a stale token after unregister + slot reuse wakes none.
#[test]
fn ready_through_waiters_wakes_only_owner_at_scale() {
    use hirsel_rt_kernel::causes;
    use hirsel_rt_kernel::readiness::{Registered, hirsel_core_ready};
    use hirsel_rt_kernel::tasks::root_run::{RootBindings, RootRun, RunSpill, Turn};
    use hirsel_rt_kernel::unit::UnitKey;
    use std::cell::UnsafeCell;

    const SIBLINGS: usize = 256;

    struct Probe {
        owner: Readies,
        siblings: Vec<Registered>,
        issued_token: u64,
        owner_woke: usize,
        sibling_wakes: usize,
        resumes: usize,
        delivers: usize,
    }

    unsafe extern "C" fn probe_wait(_: *mut u8, _: *mut Request, _: u64) -> Wait {
        Wait::default()
    }

    unsafe extern "C" fn probe_issue(state: *mut u8, _: *mut Request, token: u64) -> Step {
        // SAFETY: the test pins Probe for the entire RootRun turn.
        let probe = unsafe { &mut *state.cast::<Probe>() };
        probe.issued_token = token;
        assert!(!probe.owner.tokens_pending());
        assert_eq!(
            probe
                .siblings
                .iter()
                .filter(|s| s.waiter().tokens_pending())
                .count(),
            0
        );
        hirsel_core_ready(token);
        probe.owner_woke = usize::from(probe.owner.tokens_pending());
        probe.sibling_wakes = probe
            .siblings
            .iter()
            .filter(|s| s.waiter().tokens_pending())
            .count();
        Step {
            kind: STEP_PENDING,
            ..Step::default()
        }
    }

    unsafe extern "C" fn probe_resume(state: *mut u8, _: *mut Request, _: u64) -> Step {
        // SAFETY: as probe_issue.
        let probe = unsafe { &mut *state.cast::<Probe>() };
        probe.resumes += 1;
        Step {
            kind: STEP_DONE,
            outcome: Outcome {
                value: 42,
                ..Outcome::default()
            },
            ..Step::default()
        }
    }

    unsafe extern "C" fn probe_deliver(
        state: *mut u8,
        _: *mut Request,
        outcome: Outcome,
    ) -> Outcome {
        // SAFETY: as probe_issue.
        let probe = unsafe { &mut *state.cast::<Probe>() };
        probe.delivers += 1;
        outcome
    }

    unsafe extern "C" fn guest(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: RootHomes pins the pointer to Probe through this turn.
        unsafe {
            let probe_ptr = input.cast::<*mut Probe>().read();
            let provider = Provider {
                state: probe_ptr.cast(),
                wait: probe_wait,
                issue: probe_issue,
                resume: probe_resume,
                abort,
                deliver: probe_deliver,
            };
            let mut req = Request {
                operation: hirsel_core_ids::host_op::READ,
                mode: 0,
                handle: 0,
                path: ptr::null(),
                path_len: 0,
                buffer: Buffer {
                    data: ptr::null_mut(),
                    len: 0,
                    capacity: 0,
                },
                site: 1,
            };
            let out = hirsel_core_host(context, &provider, &mut req);
            assert_eq!((out.status, out.value), (0, 42));
        }
        0
    }

    let siblings: Vec<Registered> = (0..SIBLINGS)
        .map(|_| Registered::new(Readies::for_unit(UnitKey::NONE)))
        .collect();

    let mut context = context::new(1 << 20);
    causes::task_start(&mut context).unwrap();
    let homes = RootHomes::new(size_of::<*mut Probe>(), 0).unwrap();
    let directory = std::pin::pin!(StandaloneDirectory::default());
    let spill = UnsafeCell::new(RunSpill::default());

    let (mut probe, issued_token) = unsafe {
        let mut bindings = RootBindings::new(DirectoryRef::standalone(directory.as_ref()), None);
        let (mut run, registration, first) = RootRun::begin(
            &mut bindings,
            &mut context,
            guest,
            SchedulerProvider::default(),
            Default::default(),
        )
        .unwrap();
        let owner = registration.waiter().clone();
        let mut probe = Probe {
            owner: owner.clone(),
            siblings,
            issued_token: 0,
            owner_woke: 0,
            sibling_wakes: 0,
            resumes: 0,
            delivers: 0,
        };
        homes.input().cast::<*mut Probe>().write(&raw mut probe);
        let Turn::Done(result) = run.turn::<false>(
            &spill,
            &mut context,
            &homes,
            &mut bindings,
            Some(first),
            owner,
        ) else {
            panic!("non-vacating run parked");
        };
        assert_eq!(result.unwrap(), 0);
        drop(registration);
        let token = probe.issued_token;
        (probe, token)
    };

    assert_eq!(probe.resumes, 1);
    assert_eq!(probe.delivers, 1);
    assert_eq!(probe.owner_woke, 1, "owner did not receive its ready");
    assert_eq!(
        probe.sibling_wakes, 0,
        "hirsel_core_ready broadcast woke {} of {} sibling waiters",
        probe.sibling_wakes, SIBLINGS
    );
    assert_eq!(probe.owner_woke + probe.sibling_wakes, 1);

    // Unknown tokens and a stale token after unregister + slot reuse wake no one.
    let replacement = Registered::new(Readies::for_unit(UnitKey::NONE));
    for token in [0, u64::MAX - 1, issued_token] {
        hirsel_core_ready(token);
    }
    assert!(
        !replacement.waiter().tokens_pending(),
        "stale or unknown token woke replacement waiter"
    );
    let extra_wakes = probe
        .siblings
        .iter()
        .filter(|s| s.waiter().tokens_pending())
        .count();
    assert_eq!(
        extra_wakes, 0,
        "stale or unknown token woke sibling waiters"
    );
    // Unregister remaining waiters cleanly.
    probe.siblings.clear();
    drop(replacement);
}
