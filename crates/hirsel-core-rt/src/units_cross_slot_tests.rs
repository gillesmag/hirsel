use hirsel_core_ids::launch::GrantKind;
use hirsel_core_net::Fallback;
use hirsel_rt_host::{
    entry::{
        OsConfig, hirsel_core_entry_grant, hirsel_core_os_process_config,
        hirsel_core_os_process_free, hirsel_core_os_process_new,
    },
    host_file::Files,
    net::{hirsel_core_host_recv_ready, hirsel_core_net_split, hirsel_core_socket_drop},
};
use hirsel_rt_kernel::{
    Context, context, process,
    provider::IoError,
    tasks::{
        SchedulerProvider, checkpoint, hirsel_core_join, hirsel_core_spawn,
        layout::{TaskLayout, ValueLayout},
        run_beside, run_root,
    },
    units::{
        PARKED, here,
        host_calls::{HostCall, off_slot},
        launch::launch_planned,
        now,
        plan::{HostEnvelope, ReactorChoice, UntiedPlan},
        running,
    },
};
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
            hirsel_core_net::slot_readiness_pollers(2, here).unwrap(),
        ),
        "auto" => {
            let plan = derive(ReactorChoice::Auto).unwrap();
            let pollers = hirsel_core_net::slot_pollers(2, plan.reactor, here).unwrap();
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
