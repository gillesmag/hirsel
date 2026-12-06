use super::*;
use hirsel_rt_kernel::units::host_calls::HostCall;
use hirsel_rt_kernel::units::host_calls::off_slot;
use hirsel_rt_kernel::units::{
    here,
    launch::launch_planned,
    now, one_turn, park,
    plan::{HostEnvelope, ReactorChoice, UntiedPlan},
    running, spawn_job, wake,
};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    os::unix::ffi::OsStrExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const CHILD: &str = "HIRSEL_TEST_HOST_POOL_CASE";

#[test]
fn host_pool_bounded_and_system_lane_progress() {
    let run = |case| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "units::host_calls::tests::run_host_pool_case",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD, case)
            .env("HIRSEL_XSTATS", "1")
            .output()
            .unwrap()
    };
    let pool = run("pool");
    assert!(
        pool.status.success() && String::from_utf8_lossy(&pool.stdout).contains("1 passed"),
        "{pool:?}"
    );
    #[cfg(feature = "record")]
    {
        let replay = run("verdicts");
        assert_eq!(replay.status.code(), Some(1), "{replay:?}");
        let stderr = String::from_utf8_lossy(&replay.stderr);
        assert_eq!(
            stderr
                .lines()
                .filter(|line| line.starts_with("diverged root."))
                .count(),
            64
        );
    }
}

#[test]
#[ignore = "invoked by the host-pool law in a fresh process"]
fn run_host_pool_case() {
    let case = std::env::var(CHILD).unwrap();
    if case == "live-admission" {
        exercise_live_admission();
        return;
    }
    let places = matches!(
        case.as_str(),
        "sibling-stop" | "reused-stop" | "stack-budget"
    );
    let mut plan = UntiedPlan::derive(
        if places { 2 } else { 1 },
        1,
        64 << 20,
        HostEnvelope::UNLIMITED,
        ReactorChoice::Readiness(hirsel_core_net::Fallback::Planned),
    )
    .unwrap();
    plan.max_host_threads = 6;
    plan.reserved_system_threads = 2;
    plan.host_thread_capacity = 16;
    let pollers = hirsel_core_net::slot_readiness_pollers(1, here).unwrap();
    if case == "port-waiter" {
        let status = launch_planned(
            plan,
            pollers,
            &crate::provider_s0_tests::port_wait::issue_after_port_wait,
            0,
        )
        .unwrap();
        assert_eq!(status, 0);
        return;
    }
    if case == "guest-park-refusal" {
        exercise_guest_park_refusal(plan, pollers);
        return;
    }
    if case == "stack-budget" {
        exercise_stack_budget(plan, pollers);
        return;
    }
    if places {
        exercise_place_stop(plan, pollers, case == "reused-stop");
        return;
    }
    if case == "host-call-panic" {
        exercise_host_call_panic(plan, pollers);
        return;
    }
    if case == "off-pool-funding" {
        let result = launch_planned(plan, pollers, &|| u8::from(!off_pool_refunds()), 0).unwrap();
        assert_eq!(
            result, 0,
            "each registration worker must post the other worker's refund"
        );
        return;
    }
    let action = || {
        #[cfg(feature = "record")]
        if case == "verdicts" {
            replay_verdicts();
        }
        assert_eq!(case, "pool");
        exercise_pool();
        0
    };
    assert_eq!(launch_planned(plan, pollers, &action, 0).unwrap(), 0);
}

fn spawn(job: impl FnOnce() + Send + 'static) {
    assert!(spawn_job(one_turn(job)).is_ok());
}

fn until(mut ready: impl FnMut() -> bool) {
    while !ready() {
        park(Some(now() + 1_000_000));
    }
}

fn exercise_pool() {
    let owner = hirsel_rt_kernel::unit::current_key();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let started = Arc::new(AtomicUsize::new(0));
    for _ in 0..4 {
        let (started, gate) = (started.clone(), gate.clone());
        spawn(move || {
            off_slot(HostCall::Bounded, move || {
                started.fetch_add(1, Ordering::Release);
                hirsel_rt_kernel::unit::wake_key(owner);
                drop(
                    gate.1
                        .wait_while(gate.0.lock().unwrap(), |open| !*open)
                        .unwrap(),
                );
            })
        });
    }
    until(|| started.load(Ordering::Acquire) == 4);
    let drained = Arc::new(AtomicUsize::new(0));
    for _ in 0..20 {
        let drained = drained.clone();
        spawn(move || {
            off_slot(HostCall::Bounded, move || {
                drained.fetch_add(1, Ordering::Release);
            })
        });
    }
    until(|| pool().helpers.state.lock().unwrap().lanes[0].jobs.len() == 20);
    assert_eq!(off_slot(HostCall::System, || 42), 42);
    assert_eq!(drained.load(Ordering::Acquire), 0);
    assert_eq!(pool().helpers.state.lock().unwrap().lanes[0].live, 4);
    assert!(pool().helpers.report().0 <= 6);

    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("peer");
    let path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: the path is live, terminated, and inside the fixture directory.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let readers = Arc::new(AtomicUsize::new(0));
    for _ in 0..4 {
        let (readers, fifo) = (readers.clone(), fifo.clone());
        spawn(move || {
            let _reader = off_slot(HostCall::PeerWait, move || File::open(fifo).unwrap());
            readers.fetch_add(1, Ordering::Release);
        });
    }
    until(|| pool().helpers.state.lock().unwrap().peers == 4);
    let writer = off_slot(HostCall::PeerWait, || {
        OpenOptions::new().write(true).open(&fifo).unwrap()
    });
    until(|| readers.load(Ordering::Acquire) == 4);
    drop(writer);
    assert_eq!(drained.load(Ordering::Acquire), 0);

    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    until(|| drained.load(Ordering::Acquire) == 20);
    let pool = pool();
    let state = pool.helpers.state.lock().unwrap();
    assert_eq!(state.queued(), 0);
    assert_eq!(state.peers, 0);
    assert!(
        (9..=10).contains(&state.peak_live),
        "record every live peer"
    );
    assert!(state.peak_queued >= 20);
}

#[cfg(feature = "record")]
fn replay_verdicts() -> ! {
    use crate::tape::units::verdicts;
    for i in 0..64 {
        verdicts::started();
        spawn(move || {
            let unit = format!("root.{i}");
            verdicts::ended(&unit, Some(format!("diverged {unit}")));
            verdicts::park();
        });
    }
    assert!(verdicts::conclude(2, None));
    assert_eq!(pool().helpers.report().0, 0);
    std::process::exit(1)
}

// Each fresh process runs both roots on one slot. Once a helper returns,
// retirement finishes on that same slot before another root can spawn.
fn exercise_place_stop(plan: UntiedPlan, pollers: Arc<hirsel_core_net::SlotPollers>, reuse: bool) {
    use hirsel_rt_kernel::funding::{Funding, charge::Charge};
    use hirsel_rt_kernel::run_stop::EndReason;
    use hirsel_rt_kernel::run_stop::{Execution, current_execution};
    use std::sync::OnceLock;
    // The case runs the old and new Unit on one worker. The retained handle
    // lets the test observe the old account before its next owner take.
    thread_local! {
        static SURVIVOR: std::cell::RefCell<Option<(Funding, Charge)>> = const {
            std::cell::RefCell::new(None)
        };
    }
    static FIRST: OnceLock<&Execution> = OnceLock::new();
    static SECOND: OnceLock<&Execution> = OnceLock::new();
    static STALE_POST_QUEUED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static OLD_WAITER: OnceLock<hirsel_rt_kernel::readiness::Readies> = OnceLock::new();
    static OLD_ID: OnceLock<u32> = OnceLock::new();
    static LIVE_ID: OnceLock<u32> = OnceLock::new();
    static FIRST_ENDED: AtomicUsize = AtomicUsize::new(0);
    static SECOND_ENDED: AtomicUsize = AtomicUsize::new(0);
    let first = move || {
        let owner = current_execution().unwrap();
        assert!(std::ptr::eq(owner, *FIRST.get().unwrap()));
        if reuse {
            spawn(|| {
                assert!(std::ptr::eq(
                    current_execution().unwrap(),
                    *FIRST.get().unwrap()
                ));
                assert!(
                    OLD_WAITER
                        .set(hirsel_rt_kernel::readiness::Readies::for_unit(
                            hirsel_rt_kernel::unit::current_key()
                        ))
                        .is_ok()
                );
                // SAFETY: this Unit owns the new account and its outstanding charge.
                let old = unsafe { Funding::root(193, &hirsel_rt_kernel::limit::OPERATIONS) };
                let payer = unsafe { old.unit_charge(37).unwrap() };
                SURVIVOR.with_borrow_mut(|slot| *slot = Some((old, Charge::new(payer, 37))));
                OLD_ID.set(running().unwrap().id()).unwrap();
            });
        }
        while !owner.is_ended() {
            park(None);
        }
        assert_eq!(owner.end_reason(), Some(EndReason::HostStop));
        FIRST_ENDED.store(1, Ordering::Release);
        0
    };
    let second = move || {
        let owner = current_execution().unwrap();
        assert!(std::ptr::eq(owner, *SECOND.get().unwrap()));
        if reuse {
            until(|| OLD_ID.get().is_some());
        }
        spawn(move || {
            let id = running().unwrap().id();
            if reuse {
                assert_eq!(Some(&id), OLD_ID.get());
                // SAFETY: this Unit owns its sibling account; the old account is idle.
                let sibling = unsafe { Funding::root(271, &hirsel_rt_kernel::limit::OPERATIONS) };
                let sibling_charge = unsafe { sibling.unit_charge(13).unwrap() };
                sibling.bind();
                let (old, charge) = SURVIVOR.take().unwrap();
                drop(charge);
                assert_eq!(
                    old.available(),
                    156,
                    "the reused Unit credited a foreign payer"
                );
                assert!(old.pending());
                assert_eq!(sibling.available(), 258);
                sibling_charge.settle_at_unit(13);
                assert_eq!(sibling.available(), 271);
                old.bind();
                old.drain_at_bind();
                assert_eq!(old.available(), 193);
                Funding::unbind();
            }
            assert!(std::ptr::eq(current_execution().unwrap(), owner));
            LIVE_ID.set(id).unwrap();
            park(None);
            assert_eq!(owner.end_reason(), Some(EndReason::HostStop));
            SECOND_ENDED.store(1, Ordering::Release);
        });
        until(|| LIVE_ID.get().is_some());
        assert!(FIRST.get().unwrap().request_host_stop());
        let helper = pool().units.get(*LIVE_ID.get().unwrap()).unwrap();
        assert_eq!(helper.phase(), hirsel_rt_kernel::units::PARKED);
        if reuse {
            // This worker owns the only slot. Inspect the wake before it can dispatch.
            OLD_WAITER.get().unwrap().ready_port();
            STALE_POST_QUEUED.store(
                helper.phase() != hirsel_rt_kernel::units::PARKED,
                Ordering::Relaxed,
            );
        }
        until(|| FIRST_ENDED.load(Ordering::Acquire) == 1);
        assert!(
            !pool().stop.load(Ordering::Acquire),
            "stopping a Place stopped its sibling's Unit pool"
        );
        assert_eq!(owner.end_reason(), None);
        assert!(owner.request_host_stop());
        0
    };

    let first = Box::leak(Box::new(Execution::for_units(Box::leak(Box::new(first)))));
    let second = Box::leak(Box::new(Execution::for_units(Box::leak(Box::new(second)))));
    assert!(FIRST.set(first).is_ok() && SECOND.set(second).is_ok());
    hirsel_rt_kernel::units::launch::launch_executions(plan, pollers, &[first, second], 0).unwrap();
    assert_eq!(SECOND_ENDED.load(Ordering::Acquire), 1);
    assert!(
        !STALE_POST_QUEUED.load(Ordering::Relaxed),
        "retired waiter queued a sibling"
    );
}

// Invariant B: a panicking host call still posts its Reply. The issuing
// Unit's wait returns a stop by name, and the lane's next call runs.
fn exercise_host_call_panic(plan: UntiedPlan, pollers: Arc<hirsel_core_net::SlotPollers>) {
    use hirsel_rt_kernel::{
        context,
        run_stop::{EndReason, Execution, current_execution},
        unit::ledger::charge::Held,
        units::off_slot_charged,
    };
    static CHECKED: AtomicUsize = AtomicUsize::new(0);
    let action = || {
        let context = context::new(1 << 20);
        let charge = Held::admit(&context, 4096).unwrap();
        let stop = off_slot_charged(charge, || -> () { panic!("host call panics") })
            .err()
            .unwrap();
        assert_eq!(stop.as_bytes(), b"HostCallPanic");
        assert!(matches!(
            current_execution().unwrap().end_reason(),
            Some(EndReason::RunStop(stop)) if stop.as_bytes() == b"HostCallPanic"
        ));
        assert_eq!(off_slot(HostCall::Bounded, || 42), 42);
        CHECKED.store(1, Ordering::Release);
        0
    };
    let place = Box::leak(Box::new(Execution::for_units(Box::leak(Box::new(action)))));
    let _ = hirsel_rt_kernel::units::launch::launch_executions(plan, pollers, &[place], 0);
    assert_eq!(CHECKED.load(Ordering::Acquire), 1);
}

#[test]
fn panicking_host_call_stops_its_run_and_frees_the_lane() {
    check_host_case("host-call-panic");
}

fn check_host_case(case: &str) {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "units::host_calls::tests::run_host_pool_case",
            "--ignored",
            "--nocapture",
        ])
        .env(CHILD, case)
        .output()
        .unwrap();
    assert!(
        child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
        "{child:?}"
    );
}

// PACK-18: with the budget of Units that wait on a stack full, the next such
// wait stops its own Place by name. A sibling Place's root, already counted,
// keeps waiting on its stack, and its Units that wait without one still wake.
fn exercise_stack_budget(mut plan: UntiedPlan, pollers: Arc<hirsel_core_net::SlotPollers>) {
    use hirsel_rt_kernel::run_stop::EndReason;
    use hirsel_rt_kernel::run_stop::{Execution, current_execution};
    use std::sync::{
        OnceLock,
        atomic::{AtomicPtr, AtomicU64},
    };
    const WAITS: usize = 64;
    static FIRST: OnceLock<&Execution> = OnceLock::new();
    static HELD: OnceLock<u32> = OnceLock::new();
    static STACKLESS: AtomicUsize = AtomicUsize::new(0);
    static PEER_RETURNED: AtomicUsize = AtomicUsize::new(0);
    static REFUSED: AtomicUsize = AtomicUsize::new(0);
    static FIRST_ENDED: AtomicUsize = AtomicUsize::new(0);
    static UNIT: [AtomicPtr<hirsel_rt_kernel::units::Unit>; WAITS] =
        [const { AtomicPtr::new(std::ptr::null_mut()) }; WAITS];
    static SENT: [AtomicU64; WAITS] = [const { AtomicU64::new(0) }; WAITS];
    static ANSWER: [AtomicU64; WAITS] = [const { AtomicU64::new(0) }; WAITS];
    let named = |owner: &Execution| matches!(owner.end_reason(), Some(EndReason::RunStop(stop)) if stop.as_bytes() == b"StackfulUnits");
    unsafe extern "C" fn waiting_peer(_: *mut crate::Context, _: *mut u8, _: *mut u8) -> u8 {
        let task = hirsel_rt_kernel::tasks::current_task();
        HELD.set(running().unwrap().id()).unwrap();
        loop {
            // SAFETY: the guest owns the active task and waits on its empty inbox.
            let parked = unsafe { hirsel_rt_kernel::tasks::park_unit_alone(task, false, || false) };
            if !parked || hirsel_rt_kernel::run_stop::is_ended() {
                PEER_RETURNED.store(1, Ordering::Release);
                return 0;
            }
        }
    }

    // Both roots and one helper.
    plan.stackful_units = 3;
    let first = move || {
        let owner = current_execution().unwrap();
        until(|| STACKLESS.load(Ordering::Acquire) == WAITS);
        spawn(|| assert_guest_stack_stop(waiting_peer));
        until(|| {
            HELD.get().is_some_and(|&id| {
                pool().units.get(id).unwrap().phase() == hirsel_rt_kernel::units::PARKED
            })
        });
        assert_eq!(owner.end_reason(), None);
        spawn(move || {
            park(None);
            assert!(named(owner), "a wait past the budget was admitted");
            REFUSED.store(1, Ordering::Release);
        });
        while !owner.is_ended() {
            park(None);
        }
        assert!(named(owner));
        until(|| REFUSED.load(Ordering::Acquire) == 1);
        FIRST_ENDED.store(1, Ordering::Release);
        0
    };
    let second = move || {
        let owner = current_execution().unwrap();
        for i in 0..WAITS {
            let job =
                hirsel_rt_kernel::units::directory::Job::Turns(Box::new(Box::new(move || {
                    if UNIT[i].load(Ordering::Acquire).is_null() {
                        UNIT[i].store(
                            std::ptr::from_ref(&*running().unwrap()).cast_mut(),
                            Ordering::Release,
                        );
                        STACKLESS.fetch_add(1, Ordering::AcqRel);
                        return hirsel_rt_kernel::tasks::root_run::Turn::Parked(None);
                    }
                    ANSWER[i].store(SENT[i].load(Ordering::Acquire) + 1, Ordering::Release);
                    STACKLESS.fetch_sub(1, Ordering::AcqRel);
                    hirsel_rt_kernel::tasks::root_run::Turn::Done(())
                })));
            assert!(spawn_job(job).is_ok());
        }
        until(|| FIRST_ENDED.load(Ordering::Acquire) == 1);
        assert_eq!(
            owner.end_reason(),
            None,
            "a full stack budget stopped a sibling Place"
        );
        assert!(!pool().stop.load(Ordering::Acquire));
        for i in 0..WAITS {
            SENT[i].store(3 * i as u64 + 5, Ordering::Release);
            // SAFETY: the helper remains parked until this wake.
            wake(unsafe { &*UNIT[i].load(Ordering::Acquire) });
        }
        until(|| STACKLESS.load(Ordering::Acquire) == 0);
        for i in 0..WAITS {
            assert_eq!(ANSWER[i].load(Ordering::Acquire), 3 * i as u64 + 6);
        }
        assert_eq!(owner.end_reason(), None);
        assert!(owner.request_host_stop());
        0
    };
    let first = Box::leak(Box::new(Execution::for_units(Box::leak(Box::new(first)))));
    let second = Box::leak(Box::new(Execution::for_units(Box::leak(Box::new(second)))));
    assert!(FIRST.set(first).is_ok());
    hirsel_rt_kernel::units::launch::launch_executions(plan, pollers, &[first, second], 0).unwrap();
    assert_eq!(FIRST_ENDED.load(Ordering::Acquire), 1);
    assert_eq!(
        PEER_RETURNED.load(Ordering::Acquire),
        0,
        "stopped peer resumed its guest wait"
    );
}

#[test]
fn stack_budget_exhaustion_stops_only_its_own_place() {
    check_host_case("stack-budget");
}

#[test]
fn port_waiter_receives_provider_ready_after_remount() {
    check_host_case("port-waiter");
}

#[test]
fn stop_one_place_preserves_sibling_units() {
    check_host_case("sibling-stop");
}

#[test]
fn stop_one_place_preserves_reused_sibling_unit() {
    check_host_case("reused-stop");
}

#[test]
fn off_pool_registration_workers_settle_separately() {
    check_host_case("off-pool-funding");
}

fn off_pool_refunds() -> bool {
    use hirsel_rt_kernel::funding::charge::{Charge, ChargeCell};
    use hirsel_rt_kernel::run_stop::ContainedWorker;
    use std::sync::{Barrier, mpsc};

    let (to_left, left) = mpsc::channel();
    let (to_right, right) = mpsc::channel();
    let settled = Barrier::new(2);
    let settled = &settled;
    std::thread::scope(|scope| {
        let check = |send: mpsc::Sender<Arc<ChargeCell>>,
                     receive: mpsc::Receiver<Arc<ChargeCell>>| {
            ContainedWorker::scope(move |_| {
                assert!(hirsel_rt_kernel::unit::untied() && running().is_none());
                let funding = hirsel_rt_kernel::limit::Scheduler::root(128);
                // SAFETY: each worker owns its domain for both charge and drain.
                let payer = unsafe { funding.payer() };
                payer.admit(Some(32)).unwrap();
                send.send(ChargeCell::new(Charge::new(payer, 32))).unwrap();
                drop(receive.recv().unwrap());
                settled.wait();
                let posted = funding.pending() && funding.available() == 96;
                funding.drain();
                posted && funding.available() == 128
            })
            .unwrap()
        };
        let peer = scope.spawn(move || check(to_left, right));
        let local = check(to_right, left);
        peer.join().unwrap() && local
    })
}

#[test]
fn admitted_root_ends_after_its_last_helper() {
    check_host_case("live-admission");
}

fn exercise_live_admission() {
    use hirsel_rt_kernel::run_stop::{Execution, current_execution};
    use std::sync::mpsc;

    hirsel_rt_kernel::units::HostPool::scope(1, 64 << 20, |_| {
        let first = Arc::new(Execution::contained());
        let (helper, started) = mpsc::channel();
        let (first_done, first_ended) = mpsc::channel();
        hirsel_rt_kernel::units::directory::admit_root(
            first.clone(),
            one_turn(move || {
                spawn(move || {
                    helper.send(running().unwrap().id()).unwrap();
                    while !current_execution().unwrap().is_ended() {
                        park(None);
                    }
                });
            }),
            Box::new(move || first_done.send(()).unwrap()),
        )
        .unwrap();
        started.recv().unwrap();
        assert!(
            hirsel_rt_kernel::units::HostPool::scope(1, 64 << 20, |_| panic!(
                "second pool started"
            ))
            .is_err()
        );

        let second = Arc::new(Execution::contained());
        let (sibling, retired) = mpsc::channel();
        hirsel_rt_kernel::units::directory::admit_root(
            second.clone(),
            one_turn(|| assert!(!current_execution().unwrap().is_ended())),
            Box::new(move || sibling.send(()).unwrap()),
        )
        .unwrap();
        retired.recv().unwrap();
        assert_eq!(first_ended.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert!(first.request_host_stop());
        first_ended.recv().unwrap();
        assert!(!second.is_ended());
    })
    .unwrap();
}
// A stackful connection wait normally returns to its guest-side retry loop.
// When the stack budget stops its Place, the dispatcher must take control
// before that loop can commit a second park.
fn exercise_guest_park_refusal(mut plan: UntiedPlan, pollers: Arc<hirsel_core_net::SlotPollers>) {
    use hirsel_rt_kernel::Context;
    use hirsel_rt_kernel::{run_stop::Execution, tasks};
    static ENTERED: AtomicUsize = AtomicUsize::new(0);
    static RESUMED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn body(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
        // The setup may itself obtain backing via a host wait. Release that
        // admission, then occupy the sole slot as a parked peer would.
        if running().unwrap().active_turn().stackful.replace(false) {
            pool().memory.release_stackful();
        }
        assert!(pool().memory.admit_stackful(false));
        ENTERED.store(1, Ordering::Release);
        // SAFETY: the root task is active throughout this connection wait.
        unsafe { tasks::park_unit_alone(tasks::current_task(), false, || false) };
        RESUMED.store(1, Ordering::Release);
        0
    }

    plan.stackful_units = 1;
    let owner = Execution::for_units(&|| {
        assert_guest_stack_stop(body);
        pool().memory.release_stackful();
        0
    });
    hirsel_rt_kernel::units::launch::launch_executions(plan, pollers, &[&owner], 0).unwrap();
    assert_eq!(
        ENTERED.load(Ordering::Acquire),
        1,
        "guest must reach its direct park"
    );
    assert_eq!(
        RESUMED.load(Ordering::Acquire),
        0,
        "ended task resumed its guest wait"
    );
}

#[test]
fn stackful_guest_wait_delivers_its_stack_budget_refusal() {
    check_host_case("guest-park-refusal");
}

fn assert_guest_stack_stop(body: hirsel_rt_kernel::tasks::layout::Body) {
    use hirsel_rt_kernel::run_stop::EndReason;
    use hirsel_rt_kernel::{context, tasks};
    let mut ctx = context::new(1 << 20);
    let mut empty = 0;
    // SAFETY: both zero-size operands stay live until the dispatcher returns.
    let result = unsafe {
        tasks::run_root_contained(
            &mut ctx,
            body,
            &mut empty,
            &mut empty,
            0,
            0,
            Default::default(),
        )
    };
    assert!(matches!(result, Err(EndReason::RunStop(stop)) if stop.as_bytes() == b"StackfulUnits"));
}

#[path = "units_argon2id_law.rs"]
mod argon2id_law;
