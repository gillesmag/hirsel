use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_host::{
    entry::{
        OsConfig, hirsel_core_entry_grant, hirsel_core_os_process_config,
        hirsel_core_os_process_free, hirsel_core_os_process_new,
    },
    host_file::Files,
    net::{hirsel_core_host_recv_ready, hirsel_core_net_split, hirsel_core_socket_drop},
};
use hirsel_rt_kernel::{
    Context, context, fiber, process,
    provider::IoError,
    tasks::{
        SchedulerProvider, checkpoint, current_task, hirsel_core_join, hirsel_core_spawn,
        layout::{TaskLayout, ValueLayout},
        park_unit_alone, run_beside, run_root,
    },
    unit::{current_key, wake_key},
    units::{
        PARKED, Reply, here,
        host_calls::{HostCall, off_slot},
        launch::{launch, launch_planned},
        now, one_turn,
        plan::{HostEnvelope, ReactorChoice, UntiedPlan},
        running, spawn_job,
    },
};
use hirsel_rt_reactor::Fallback;
use std::{
    io::Write,
    os::{fd::OwnedFd, unix::net::UnixStream},
    ptr,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};

const CHILD: &str = "HIRSEL_TEST_CROSS_SLOT_BACKEND";

#[test]
fn cross_slot_socket_wake_survives_internal_unit_parks() {
    let run = |backend: &str| {
        hirsel_test_platform::process::command()
            .args([
                "--exact",
                "units::cross_slot::run_cross_slot_child",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD, backend)
            .output()
            .unwrap()
    };
    for backend in ["epoll", "auto"] {
        let out = run(backend);
        assert!(
            out.status.success(),
            "backend={backend}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
    }
}

#[test]
#[ignore = "invoked by cross_slot_socket_wake_survives_internal_unit_parks in a fresh process"]
fn run_cross_slot_child() {
    let backend = std::env::var(CHILD).unwrap();
    let derive = |choice| UntiedPlan::derive(1, 2, 64 << 20, HostEnvelope::UNLIMITED, choice);
    let (plan, pollers) = match backend.as_str() {
        "epoll" => (
            derive(ReactorChoice::Readiness(Fallback::Planned)).unwrap(),
            hirsel_rt_reactor::slot_readiness_pollers(2, here).unwrap(),
        ),
        "auto" => {
            let plan = derive(ReactorChoice::Auto).unwrap();
            let pollers = hirsel_rt_reactor::slot_pollers(2, plan.reactor, here).unwrap();
            // An unlimited host funds the rings: only the kernel may refuse.
            eprintln!("auto runs on {}", pollers.choice());
            match pollers.choice().fallback() {
                None => (plan, pollers),
                Some(why @ (Fallback::Kernel | Fallback::Unsupported | Fallback::Setup(_))) => {
                    (derive(ReactorChoice::Readiness(why)).unwrap(), pollers)
                }
                Some(why) => panic!("auto fell back on an unlimited host: {why:?}"),
            }
        }
        other => panic!("unknown backend {other}"),
    };
    let status = launch_planned(plan, pollers, &exercise_unit, 5_000).unwrap();
    assert_eq!(status, 0);
}

#[repr(C)]
struct ReaderInput {
    read_half: u64,
    clock: u64,
    deadline_ns: u64,
}

static READER_ARMED: AtomicBool = AtomicBool::new(false);
static READER_ERROR_TAG: AtomicU64 = AtomicU64::new(u64::MAX);

unsafe extern "C" fn reader_body(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    // SAFETY: root task pins ReaderInput until join completes.
    let args = unsafe { &*input.cast::<ReaderInput>() };
    READER_ARMED.store(true, Ordering::Release);
    // SAFETY: valid context, read half and clock grant for this run.
    let outcome = unsafe {
        hirsel_core_host_recv_ready(context, args.read_half, 1, args.clock, args.deadline_ns, 1)
    };
    READER_ERROR_TAG.store(u64::from(outcome.error.tag), Ordering::Release);
    assert_eq!(outcome.error, IoError::OK, "recv_ready timed out or failed");
    0
}

unsafe extern "C" fn root_body(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
    let clock = unsafe { input.cast::<u64>().read() };
    let layout = TaskLayout {
        input: ValueLayout {
            bytes: size_of::<ReaderInput>(),
            align: align_of::<ReaderInput>(),
            logical: 0,
            clean: None,
        },
        result: ValueLayout {
            bytes: 0,
            align: 1,
            logical: 0,
            clean: None,
        },
    };
    // Exercise both Reply::wait (off_slot) and run_beside internal parks.
    for round in 0..6u32 {
        let (rx, mut tx) = UnixStream::pair().unwrap();
        rx.set_nonblocking(true).unwrap();
        // SAFETY: host_files belongs to this unit's run.
        let key = unsafe { (*(*context).host_files.open()).insert(OwnedFd::from(rx)) }.unwrap();
        let split = unsafe { hirsel_core_net_split(context, key, 2) };
        assert_eq!(split.error, IoError::OK);
        let read_half = split.value;
        let write_half = split.written;

        READER_ARMED.store(false, Ordering::Release);
        READER_ERROR_TAG.store(u64::MAX, Ordering::Release);
        let mut args = ReaderInput {
            read_half,
            clock,
            deadline_ns: now().saturating_add(5_000_000_000),
        };
        let spawned = unsafe {
            hirsel_core_spawn(
                context,
                0,
                64 << 10,
                (&raw mut args).cast(),
                reader_body,
                layout,
                3,
            )
        };
        assert!(!spawned.task.is_null());
        // Let the reader task run, register `read_half` on its home slot, and park.
        while !READER_ARMED.load(Ordering::Acquire) {
            unsafe { checkpoint() };
        }
        unsafe { checkpoint() };

        // Trigger socket readiness while the unit is parked inside an internal
        // wait (Reply::wait or run_beside). That wait consumes the unit's wake
        // bit without draining `ext.arrivals`, leaving `ext.pending == true`
        // when control returns to the scheduler.
        if round % 2 == 0 {
            let unit_pin = running().expect("running on unit pool");
            off_slot(HostCall::Bounded, move || {
                let start = Instant::now();
                while unit_pin.phase() != PARKED && start.elapsed() < Duration::from_millis(200) {
                    std::thread::yield_now();
                }
                tx.write_all(b"x").unwrap();
                // Allow the socket's home slot to deliver the arrival and let
                // Reply::wait wake once, see !done, and park again.
                std::thread::sleep(Duration::from_millis(20));
            });
        } else {
            let unit_pin = running().expect("running on unit pool");
            let mut peer = Some(tx);
            let mut remote = || {
                let start = Instant::now();
                while unit_pin.phase() != PARKED && start.elapsed() < Duration::from_millis(200) {
                    std::thread::yield_now();
                }
                peer.take().unwrap().write_all(b"y").unwrap();
                std::thread::sleep(Duration::from_millis(20));
            };
            let mut local = || {};
            let mut jobs: [&mut dyn FnMut(); 2] = [&mut remote, &mut local];
            assert!(unsafe { run_beside(&mut jobs) });
        }

        let after_internal_wait = Instant::now();
        let mut out = 0u8;
        let joined = unsafe { hirsel_core_join(context, spawned.task, &mut out, 4) };
        assert_eq!((joined.kind, joined.status), (0, 0));
        assert_eq!(READER_ERROR_TAG.load(Ordering::Acquire), 0);
        let elapsed = after_internal_wait.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "round {round} stalled for {elapsed:?} instead of waking on queued socket arrival"
        );
        unsafe {
            hirsel_core_socket_drop(context, read_half);
            hirsel_core_socket_drop(context, write_half);
        }
    }
    0
}

fn exercise_unit() -> u8 {
    let config = OsConfig {
        root_limit: 4 << 20,
        grant_mask: GrantKind::Clock.bit(),
        stdout_fd: 1,
        stderr_fd: 2,
        target: process::View {
            data: b"cross-slot-test".as_ptr(),
            len: 15,
        },
        ..OsConfig::default()
    };
    // SAFETY: fixture pins config, context, and files through run_root.
    unsafe {
        let owner = hirsel_core_os_process_new(&config);
        assert!(!owner.process.is_null());
        let run = hirsel_core_os_process_config(owner.process);
        let mut context = context::new(4 << 20);
        let mut files = Files::default();
        context.host_files = files.handle().into();
        context.run = run;
        let mut clock = hirsel_core_entry_grant(run, GrantKind::Clock as u8, 0);
        let failed = run_root(
            &mut context,
            root_body,
            (&raw mut clock).cast(),
            ptr::null_mut(),
            size_of::<u64>(),
            0,
            SchedulerProvider::default(),
        );
        files.close_all(&mut context);
        hirsel_core_os_process_free(owner.process);
        assert_eq!(failed, 0);
    }
    0
}

/// Regression for 9413e: a task running on a commit-on-touch fiber stack whose
/// stack pointer is right at its uncommitted growth edge must keep its fiber
/// guard armed across every internal Unit park (`Reply::wait`, `run_beside`,
/// `park_unit_alone`) and across worker migration. Clearing the guard on the
/// fiber stack before `park_unit` turns the next frame allocation into a fatal
/// SIGSEGV instead of a handled stack-growth fault.
#[test]
fn commit_edge_internal_parks_keep_fiber_guard_across_workers() {
    let out = hirsel_test_platform::process::command()
        .args([
            "--exact",
            "units::cross_slot::run_commit_edge_park_child",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "commit-edge park child failed: {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
#[ignore = "invoked by commit_edge_internal_parks_keep_fiber_guard_across_workers in a fresh process"]
fn run_commit_edge_park_child() {
    let status = launch(1, 4, 0, 0, &exercise_commit_edge_parks);
    assert_eq!(status, 0);
}

#[inline(never)]
fn wait_until_parked(armed: &AtomicBool, phase: impl Fn() -> u8) {
    let start = Instant::now();
    while !armed.load(Ordering::Acquire) && start.elapsed() < Duration::from_secs(2) {
        std::thread::yield_now();
    }
    while phase() != PARKED && start.elapsed() < Duration::from_secs(2) {
        std::thread::yield_now();
    }
}

#[inline(never)]
fn descend_and_park(
    mode: u8,
    reply: Option<&Reply>,
    armed: &AtomicBool,
    jobs: Option<&mut [&mut (dyn FnMut() + '_)]>,
) {
    let mut pad = [0u8; 128];
    std::hint::black_box(&mut pad);
    let sp = (&raw const pad).addr();
    let low = fiber::current_low_water();
    assert_ne!(
        low, 0,
        "task fiber must have an active commit low-water mark"
    );
    if sp.saturating_sub(low) > 256 {
        descend_and_park(mode, reply, armed, jobs);
        std::hint::black_box(&pad);
        return;
    }
    let bounds_before = fiber::guarded();
    assert_ne!(bounds_before.1, 0, "task fiber guard must be armed");
    let faults_before = fiber::growth_faults();
    armed.store(true, Ordering::Release);
    match mode {
        0 => reply.expect("reply").wait(),
        1 => {
            // SAFETY: remote job only reads `armed` and `unit_pin`, disjoint from this unit.
            assert!(unsafe { run_beside(jobs.expect("jobs")) });
        }
        2 => {
            // SAFETY: sole task on this unit; helper wakes us once parked.
            assert!(unsafe { park_unit_alone(current_task(), false, || false) });
        }
        _ => unreachable!(),
    }
    assert_eq!(
        fiber::guarded(),
        bounds_before,
        "mode {mode}: fiber guard must stay armed after resuming from park"
    );
    assert!(
        fiber::current_low_water() < low,
        "mode {mode}: park right at commit edge did not cross and grow the fiber stack"
    );
    assert!(
        fiber::growth_faults() > faults_before,
        "mode {mode}: expected at least one handled stack-growth fault"
    );
}

fn park_at_commit_edge(mode: u8) {
    let unit_pin = running().expect("running on unit pool");
    let armed = std::sync::Arc::new(AtomicBool::new(false));
    match mode {
        0 => {
            let reply = Reply::new();
            struct Pinned(*const Reply);
            // SAFETY: `reply` stays pinned on this fiber stack until `wait` returns.
            unsafe impl Send for Pinned {}
            let pinned = Pinned(&reply);
            let gate = armed.clone();
            assert!(
                spawn_job(one_turn(move || {
                    let pinned = pinned;
                    wait_until_parked(&gate, || unit_pin.phase());
                    // SAFETY: the root awaits this sole completion.
                    unsafe { Reply::complete(pinned.0) };
                }))
                .is_ok()
            );
            descend_and_park(0, Some(&reply), &armed, None);
        }
        1 => {
            let gate = armed.clone();
            let mut remote = || wait_until_parked(&gate, || unit_pin.phase());
            let mut local = || {};
            let mut jobs: [&mut dyn FnMut(); 2] = [&mut remote, &mut local];
            descend_and_park(1, None, &armed, Some(&mut jobs));
        }
        2 => {
            let key = current_key();
            let gate = armed.clone();
            assert!(
                spawn_job(one_turn(move || {
                    wait_until_parked(&gate, || unit_pin.phase());
                    wake_key(key);
                }))
                .is_ok()
            );
            descend_and_park(2, None, &armed, None);
        }
        _ => unreachable!(),
    }
}

unsafe extern "C" fn commit_edge_root_body(
    _context: *mut Context,
    _result: *mut u8,
    _input: *mut u8,
) -> u8 {
    // Each mode drives the same task stack right up to its new commit edge so
    // every internal park path exercises a real growth fault across the switch.
    for mode in 0..3u8 {
        park_at_commit_edge(mode);
    }
    0
}

fn exercise_commit_edge_parks() -> u8 {
    // SAFETY: context stays pinned through run_root on this pooled Unit.
    unsafe {
        let mut context = context::new(4 << 20);
        let failed = run_root(
            &mut context,
            commit_edge_root_body,
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            0,
            SchedulerProvider::default(),
        );
        assert_eq!(failed, 0);
    }
    0
}
